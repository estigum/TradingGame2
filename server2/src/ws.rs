//! WebSocket connection handler.
//!
//! Each socket keeps lightweight per-connection state (who is logged in), then
//! dispatches each incoming `ClientMessage` to the engine and replies with a
//! `ServerMessage`. All game truth lives in Mongo; the connection only holds
//! the current user + active session id.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures::{SinkExt, StreamExt};
use mongodb::bson::oid::ObjectId;
use serde_json::json;
use tokio::sync::Mutex;

use crate::db::Db;
use crate::engine;
use crate::models::*;
use crate::protocol::*;

#[derive(Clone)]
pub struct AppState {
    pub db: Db,
}

/// Per-connection session context.
#[derive(Default)]
struct Conn {
    user_id: Option<ObjectId>,
    username: Option<String>,
    session_id: Option<ObjectId>,
}

pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<AppState>) {
    let (mut sender, mut receiver) = socket.split();
    let conn = Arc::new(Mutex::new(Conn::default()));

    // Greet.
    let _ = send(
        &mut sender,
        ServerMessage::Welcome {
            message: "Connected to Trading Game server".into(),
        },
    )
    .await;

    while let Some(Ok(msg)) = receiver.next().await {
        if let Message::Text(text) = msg {
            let reply: ServerMessage = match serde_json::from_str::<ClientMessage>(&text) {
                Ok(cm) => dispatch(&state, &conn, cm).await,
                Err(e) => ServerMessage::Error {
                    message: format!("bad message: {e}"),
                },
            };
            if send(&mut sender, reply).await.is_err() {
                break;
            }
        } else if let Message::Close(_) = msg {
            break;
        }
    }
}

async fn send(
    sender: &mut futures::stream::SplitSink<WebSocket, Message>,
    msg: ServerMessage,
) -> Result<(), axum::Error> {
    let text = serde_json::to_string(&msg).unwrap_or_else(|_| {
        r#"{"type":"Error","data":{"message":"serialization failed"}}"#.to_string()
    });
    sender.send(Message::Text(text)).await
}

// -------------------------------------------------------------------------
// Dispatch
// -------------------------------------------------------------------------

async fn dispatch(state: &AppState, conn: &Arc<Mutex<Conn>>, cm: ClientMessage) -> ServerMessage {
    match cm.msg_type.as_str() {
        "login" => handle_login(state, conn, cm.payload).await,
        "start_session" => handle_start_session(state, conn, cm.payload).await,
        "load_session" => handle_load_session(state, conn, cm.payload).await,
        "snapshot" => handle_snapshot(state, conn, cm.payload).await,
        "history" => handle_history(state, conn, cm.payload).await,
        "place_order" => handle_place_order(state, conn, cm.payload).await,
        "cancel_order" => handle_cancel_order(state, conn, cm.payload).await,
        "orders_and_trades" => handle_orders_and_trades(state, conn, cm.payload).await,
        "advance_day" => handle_advance(state, conn, cm.payload).await,
        "set_auto_pause" => handle_set_auto_pause(state, conn, cm.payload).await,
        "pnl_history" => handle_pnl(state, conn, cm.payload).await,
        "leaderboard" => handle_leaderboard(state).await,
        "reset_user" => handle_reset_user(state, conn).await,
        other => ServerMessage::Error {
            message: format!("unknown message type: {other}"),
        },
    }
}

fn parse_oid(s: &str) -> Result<ObjectId, ServerMessage> {
    ObjectId::parse_str(s).map_err(|_| ServerMessage::Error {
        message: format!("invalid id: {s}"),
    })
}

// -------------------------------------------------------------------------
// Handlers
// -------------------------------------------------------------------------

async fn handle_login(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let p: LoginPayload = match serde_json::from_value(payload) {
        Ok(p) => p,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    // For this learning game we auto-provision users with a placeholder hash.
    // (Replace with real auth before exposing beyond a trusted network.)
    let hashed = format!("placeholder:{}", p.password.len());
    let user = match state.db.ensure_user(&p.username, &hashed).await {
        Ok(u) => u,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };

    let last_day = state.db.last_available_day().await.unwrap_or(0);
    let sessions = match state.db.sessions_for_user(user.id).await {
        Ok(v) => v,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };

    {
        let mut c = conn.lock().await;
        c.user_id = Some(user.id);
        c.username = Some(user.username.clone());
        c.session_id = None;
    }

    let display = match (&user.first_name, &user.last_name) {
        (Some(f), Some(l)) => format!("{f} {l}"),
        (Some(f), None) => f.clone(),
        _ => user.username.clone(),
    };

    ServerMessage::LoginOk {
        user_id: user.id.to_hex(),
        username: user.username.clone(),
        display_name: display,
        sessions: sessions
            .iter()
            .map(|s| engine::session_state(s, last_day))
            .collect(),
    }
}

async fn handle_start_session(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let (user_id, username) = match current_user(conn).await {
        Some(v) => v,
        None => return ServerMessage::Error { message: "not logged in".into() },
    };
    let p: StartSessionPayload = serde_json::from_value(payload).unwrap_or(StartSessionPayload {
        starting_cash: None,
        days_per_session: None,
        start_day: None,
        mode: None,
        auto_advance_secs: None,
        vs_computer: None,
    });

    let last_day = match state.db.last_available_day().await {
        Ok(d) => d,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };

    let start_day = p.start_day.unwrap_or(0);
    if start_day < 0 || start_day > last_day {
        return ServerMessage::Error {
            message: format!("start_day must be between 0 and {last_day}"),
        };
    }
    let days = p.days_per_session.unwrap_or(DEFAULT_DAYS_PER_SESSION).max(1);
    let cash = p.starting_cash.unwrap_or(DEFAULT_STARTING_CASH).max(1.0);

    // Before starting a fresh session, finalize (and record on the leaderboard)
    // any sessions this user left active — e.g. an auto run that was abandoned
    // before reaching its last day. Without this, an interrupted session would
    // never appear on the leaderboard. We finalize at its current day so the
    // result reflects wherever it was when the player moved on.
    if let Ok(active) = state.db.sessions_for_user(user_id).await {
        for old in active.into_iter().filter(|s| s.status == "active") {
            if let Err(e) = engine::finalize_abandoned(&state.db, &old).await {
                tracing::warn!("failed to finalize abandoned session {}: {e}", old.id.to_hex());
            }
        }
    }

    // Mode: "manual" (default) or "auto". Auto needs a positive interval.
    let mode = match p.mode.as_deref() {
        Some("auto") => "auto".to_string(),
        _ => "manual".to_string(),
    };
    let auto_advance_secs = if mode == "auto" {
        let secs = p.auto_advance_secs.unwrap_or(120).max(5);
        Some(secs)
    } else {
        None
    };

    let now = chrono::Utc::now();
    let vs_computer = p.vs_computer.unwrap_or(false);
    let mut session = GameSession {
        id: ObjectId::new(),
        user_id,
        username,
        starting_cash: cash,
        cash,
        start_day,
        days_per_session: days,
        current_day: start_day,
        status: "active".into(),
        mode,
        auto_advance_secs,
        paused: false,
        last_advance_at: Some(now),
        created_at: now,
        ended_at: None,
        vs_computer,
        ai_cash: if vs_computer { cash } else { 0.0 },
        ai_starting_cash: if vs_computer { cash } else { 0.0 },
    };
    if let Err(e) = state.db.insert_session(&session).await {
        return ServerMessage::Error { message: e.to_string() };
    }
    // Seed the computer opponent's ledger for this session.
    if vs_computer {
        if let Err(e) = crate::ai::init(&state.db, &mut session).await {
            tracing::warn!("failed to init AI for session {}: {e}", session.id.to_hex());
        }
    }
    {
        let mut c = conn.lock().await;
        c.session_id = Some(session.id);
    }

    match build_snapshot(&state.db, &session).await {
        Ok((ss, market, pf)) => ServerMessage::SessionStarted {
            session: ss,
            market,
            portfolio: pf,
            opponent: opponent_state(&state.db, &session).await,
        },
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_load_session(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let p: SessionIdPayload = match serde_json::from_value(payload) {
        Ok(p) => p,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    let oid = match parse_oid(&p.session_id) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let session = match state.db.get_session(oid).await {
        Ok(Some(s)) => s,
        Ok(None) => return ServerMessage::Error { message: "session not found".into() },
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    {
        let mut c = conn.lock().await;
        c.session_id = Some(oid);
    }
    match build_snapshot(&state.db, &session).await {
        Ok((ss, market, pf)) => ServerMessage::Snapshot {
            session: ss,
            market,
            portfolio: pf,
            opponent: opponent_state(&state.db, &session).await,
        },
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_snapshot(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let session = match load_session_from(state, conn, payload).await {
        Ok(s) => s,
        Err(e) => return e,
    };
    match build_snapshot(&state.db, &session).await {
        Ok((ss, market, pf)) => ServerMessage::Snapshot {
            session: ss,
            market,
            portfolio: pf,
            opponent: opponent_state(&state.db, &session).await,
        },
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_history(
    state: &AppState,
    _conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let p: HistoryPayload = match serde_json::from_value(payload) {
        Ok(p) => p,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    let oid = match parse_oid(&p.session_id) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let session = match state.db.get_session(oid).await {
        Ok(Some(s)) => s,
        Ok(None) => return ServerMessage::Error { message: "session not found".into() },
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    match engine::history(&state.db, &session, &p.instrument_id).await {
        Ok(bars) => ServerMessage::History {
            instrument_id: p.instrument_id,
            current_day: session.current_day,
            bars,
        },
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_place_order(
    state: &AppState,
    _conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let p: PlaceOrderPayload = match serde_json::from_value(payload) {
        Ok(p) => p,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    let oid = match parse_oid(&p.session_id) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let session = match state.db.get_session(oid).await {
        Ok(Some(s)) => s,
        Ok(None) => return ServerMessage::Error { message: "session not found".into() },
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };

    let outcome = engine::place_order(
        &state.db,
        session,
        &p.instrument_id,
        &p.side,
        &p.order_type,
        p.quantity,
        p.limit_price,
    )
    .await;

    let outcome = match outcome {
        Ok(o) => o,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };

    // Reload session for fresh state, then build the reply.
    let session = match state.db.get_session(oid).await {
        Ok(Some(s)) => s,
        _ => return ServerMessage::Error { message: "session reload failed".into() },
    };
    let last_day = state.db.last_available_day().await.unwrap_or(0);
    let ss = engine::session_state(&session, last_day);
    let pf = engine::portfolio_state(&state.db, &session).await.unwrap_or(PortfolioState {
        cash: session.cash,
        position_value: 0.0,
        equity: session.cash,
        pnl: session.cash - session.starting_cash,
        pnl_pct: 0.0,
        short_market_value: 0.0,
        buying_power: session.cash,
        maintenance_req: 0.0,
        margin_call: false,
    });
    let market = engine::market_rows(&state.db, &session).await.unwrap_or_default();

    use engine::OrderOutcome::*;
    let (status, message, order, trade) = match outcome {
        Filled { order, trade } => {
            let msg = format!(
                "Filled {} {} {} @ {:.2}",
                trade.quantity, trade.instrument_id, trade.side, trade.price
            );
            (
                "filled".to_string(),
                msg,
                Some(serde_json::to_value(&order).unwrap_or(json!(null))),
                Some(serde_json::to_value(&trade).unwrap_or(json!(null))),
            )
        }
        Open { order } => (
            "open".to_string(),
            format!(
                "Limit order working: {} {} {} @ {:.2}",
                order.quantity,
                order.instrument_id,
                order.side,
                order.limit_price.unwrap_or(0.0)
            ),
            Some(serde_json::to_value(&order).unwrap_or(json!(null))),
            None,
        ),
        Rejected { reason } => ("rejected".to_string(), reason, None, None),
    };

    ServerMessage::OrderResult {
        status,
        message,
        order,
        trade,
        session: ss,
        portfolio: pf,
        market,
        opponent: opponent_state(&state.db, &session).await,
    }
}

async fn handle_cancel_order(
    state: &AppState,
    _conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let p: CancelOrderPayload = match serde_json::from_value(payload) {
        Ok(p) => p,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    let oid = match parse_oid(&p.order_id) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let order = match state.db.get_order(oid).await {
        Ok(Some(o)) => o,
        Ok(None) => return ServerMessage::Error { message: "order not found".into() },
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    if order.status != "open" {
        return ServerMessage::Error {
            message: "only open orders can be cancelled".into(),
        };
    }
    if let Err(e) = state.db.set_order_status(oid, "cancelled").await {
        return ServerMessage::Error { message: e.to_string() };
    }
    // Return the refreshed orders/trades lists.
    match build_orders_and_trades(state, order.session_id).await {
        Ok(msg) => msg,
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_orders_and_trades(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let session = match load_session_from(state, conn, payload).await {
        Ok(s) => s,
        Err(e) => return e,
    };
    match build_orders_and_trades(state, session.id).await {
        Ok(msg) => msg,
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_advance(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let session = match load_session_from(state, conn, payload).await {
        Ok(s) => s,
        Err(e) => return e,
    };
    match engine::advance_day(&state.db, session).await {
        Ok((new_session, result, liquidation)) => {
            let last_day = state.db.last_available_day().await.unwrap_or(0);
            let ss = engine::session_state(&new_session, last_day);
            let market = engine::market_rows(&state.db, &new_session)
                .await
                .unwrap_or_default();
            let pf = engine::portfolio_state(&state.db, &new_session)
                .await
                .unwrap_or(PortfolioState {
                    cash: new_session.cash,
                    position_value: 0.0,
                    equity: new_session.cash,
                    pnl: new_session.cash - new_session.starting_cash,
                    pnl_pct: 0.0,
                    short_market_value: 0.0,
                    buying_power: new_session.cash,
                    maintenance_req: 0.0,
                    margin_call: false,
                });
            ServerMessage::DayAdvanced {
                session: ss,
                market,
                portfolio: pf,
                opponent: opponent_state(&state.db, &new_session).await,
                completed: result.is_some(),
                result,
                liquidation,
            }
        }
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_set_auto_pause(
    state: &AppState,
    _conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let p: SetAutoPausePayload = match serde_json::from_value(payload) {
        Ok(p) => p,
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    let oid = match parse_oid(&p.session_id) {
        Ok(o) => o,
        Err(e) => return e,
    };
    let session = match state.db.get_session(oid).await {
        Ok(Some(s)) => s,
        Ok(None) => return ServerMessage::Error { message: "session not found".into() },
        Err(e) => return ServerMessage::Error { message: e.to_string() },
    };
    if session.mode != "auto" {
        return ServerMessage::Error {
            message: "auto-advance only applies to auto-mode sessions".into(),
        };
    }
    if let Err(e) = state
        .db
        .set_auto_paused(oid, p.paused, p.auto_advance_secs)
        .await
    {
        return ServerMessage::Error { message: e.to_string() };
    }
    // Reply with a refreshed snapshot so the UI reflects the new pause state.
    let session = match state.db.get_session(oid).await {
        Ok(Some(s)) => s,
        _ => return ServerMessage::Error { message: "session reload failed".into() },
    };
    match build_snapshot(&state.db, &session).await {
        Ok((ss, market, pf)) => ServerMessage::Snapshot {
            session: ss,
            market,
            portfolio: pf,
            opponent: opponent_state(&state.db, &session).await,
        },
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

async fn handle_pnl(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> ServerMessage {
    let session = match load_session_from(state, conn, payload).await {
        Ok(s) => s,
        Err(e) => return e,
    };
    match engine::pnl_points(&state.db, &session).await {
        Ok(points) => ServerMessage::PnlHistory { points },
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

/// Return the all-time leaderboard (top completed sessions by total P&L).
async fn handle_leaderboard(state: &AppState) -> ServerMessage {
    match state.db.leaderboard_top(100).await {
        Ok(entries) => {
            let rows: Vec<LeaderboardRow> = entries
                .into_iter()
                .enumerate()
                .map(|(i, e)| LeaderboardRow {
                    rank: (i as i64) + 1,
                    username: e.username,
                    starting_cash: e.starting_cash,
                    final_balance: e.final_balance,
                    pnl: e.pnl,
                    pnl_pct: e.pnl_pct,
                    days_played: e.days_played,
                    max_drawdown: e.max_drawdown,
                    mode: e.mode,
                    completed_at: e.completed_at.to_rfc3339(),
                })
                .collect();
            ServerMessage::Leaderboard { entries: rows }
        }
        Err(e) => ServerMessage::Error { message: e.to_string() },
    }
}

/// Wipe all game data for the logged-in user and clear the connection's
/// active session. The user document is preserved so they can log back in.
async fn handle_reset_user(state: &AppState, conn: &Arc<Mutex<Conn>>) -> ServerMessage {
    let user_id = match current_user(conn).await {
        Some((id, _)) => id,
        None => return ServerMessage::Error { message: "not logged in".into() },
    };
    if let Err(e) = state.db.delete_user_game_data(user_id).await {
        return ServerMessage::Error { message: e.to_string() };
    }
    {
        let mut c = conn.lock().await;
        c.session_id = None;
    }
    ServerMessage::ResetDone {
        message: "All your sessions and trade history have been cleared.".into(),
    }
}

// -------------------------------------------------------------------------
// Helpers
// -------------------------------------------------------------------------

async fn current_user(conn: &Arc<Mutex<Conn>>) -> Option<(ObjectId, String)> {
    let c = conn.lock().await;
    match (c.user_id, &c.username) {
        (Some(id), Some(name)) => Some((id, name.clone())),
        _ => None,
    }
}

/// Load a session by payload.session_id, or fall back to the connection's
/// current session if the payload omits it.
async fn load_session_from(
    state: &AppState,
    conn: &Arc<Mutex<Conn>>,
    payload: serde_json::Value,
) -> Result<GameSession, ServerMessage> {
    let sid = payload
        .get("session_id")
        .and_then(|v| v.as_str())
        .map(String::from);
    let sid = match sid {
        Some(s) => Some(s),
        None => conn.lock().await.session_id.map(|o| o.to_hex()),
    };
    let oid = match sid {
        Some(s) => parse_oid(&s)?,
        None => return Err(ServerMessage::Error { message: "no active session".into() }),
    };
    match state.db.get_session(oid).await {
        Ok(Some(s)) => Ok(s),
        Ok(None) => Err(ServerMessage::Error { message: "session not found".into() }),
        Err(e) => Err(ServerMessage::Error { message: e.to_string() }),
    }
}

async fn build_snapshot(
    db: &Db,
    session: &GameSession,
) -> anyhow::Result<(SessionState, Vec<MarketRow>, PortfolioState)> {
    let last_day = db.last_available_day().await?;
    let ss = engine::session_state(session, last_day);
    let market = engine::market_rows(db, session).await?;
    let pf = engine::portfolio_state(db, session).await?;
    Ok((ss, market, pf))
}

/// Build the opponent display state for a session, or None if there is no
/// computer opponent. Errors are swallowed (logged) so the opponent never
/// breaks a snapshot reply.
async fn opponent_state(db: &Db, session: &GameSession) -> Option<OpponentState> {
    if !session.vs_computer {
        return None;
    }
    match crate::ai::state(db, session).await {
        Ok(o) => Some(o),
        Err(e) => {
            tracing::warn!("could not build opponent state: {e}");
            None
        }
    }
}

async fn build_orders_and_trades(
    state: &AppState,
    session_id: ObjectId,
) -> anyhow::Result<ServerMessage> {
    let orders = state.db.orders_for(session_id).await?;
    let trades = state.db.trades_for(session_id).await?;
    Ok(ServerMessage::OrdersAndTrades {
        orders: orders
            .iter()
            .map(|o| serde_json::to_value(o).unwrap_or(json!(null)))
            .collect(),
        trades: trades
            .iter()
            .map(|t| serde_json::to_value(t).unwrap_or(json!(null)))
            .collect(),
    })
}
