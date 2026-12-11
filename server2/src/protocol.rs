//! WebSocket message protocol between the browser client and the Rust server.
//!
//! Every message is JSON of the form `{ "type": "...", "payload": ... }`.
//! The client sends `ClientMessage`, the server replies with `ServerMessage`.
//! The server is the single source of truth: the client only ever asks
//! "what is true right now?" or "please do this".

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A request from the client.
#[derive(Debug, Clone, Deserialize)]
pub struct ClientMessage {
    #[serde(rename = "type")]
    pub msg_type: String,
    #[serde(default)]
    pub payload: Value,
    /// Optional client-chosen id echoed back on the reply (for request/response
    /// pairing). Parsed for protocol completeness; the server does not currently
    /// echo it, hence `allow(dead_code)`.
    #[serde(default)]
    #[allow(dead_code)]
    pub request_id: Option<String>,
}

// ------------------------- request payloads -------------------------------

#[derive(Debug, Clone, Deserialize)]
pub struct LoginPayload {
    pub username: String,
    #[serde(default)]
    pub password: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StartSessionPayload {
    #[serde(default)]
    pub starting_cash: Option<f64>,
    #[serde(default)]
    pub days_per_session: Option<i64>,
    #[serde(default)]
    pub start_day: Option<i64>,
    /// "manual" (player clicks advance) or "auto" (server advances on a timer).
    #[serde(default)]
    pub mode: Option<String>,
    /// Seconds between auto-advances when mode == "auto".
    #[serde(default)]
    pub auto_advance_secs: Option<i64>,
    /// When true, spawn a computer opponent that trades alongside the player.
    #[serde(default)]
    pub vs_computer: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionIdPayload {
    pub session_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct HistoryPayload {
    pub session_id: String,
    pub instrument_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PlaceOrderPayload {
    pub session_id: String,
    pub instrument_id: String,
    pub side: String,       // "buy" | "sell"
    #[serde(default = "default_order_type")]
    pub order_type: String, // "market" | "limit"
    pub quantity: f64,
    #[serde(default)]
    pub limit_price: Option<f64>,
}

fn default_order_type() -> String {
    "market".to_string()
}

#[derive(Debug, Clone, Deserialize)]
pub struct CancelOrderPayload {
    /// Sent by the client but not needed to cancel (the order id is globally
    /// unique); kept to document the full payload shape.
    #[allow(dead_code)]
    pub session_id: String,
    pub order_id: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SetAutoPausePayload {
    pub session_id: String,
    /// true = pause auto-advance; false = resume (and restart the countdown).
    pub paused: bool,
    /// Optional new interval in seconds, applied when provided.
    #[serde(default)]
    pub auto_advance_secs: Option<i64>,
}

// ------------------------- server responses -------------------------------

/// A bar the client is allowed to see, joined with company metadata for display.
#[derive(Debug, Clone, Serialize)]
pub struct MarketRow {
    pub instrument_id: String,
    pub name: String,
    pub sector: String,
    pub size_tier: Option<String>,
    pub price: f64,
    pub bid: f64,
    pub ask: f64,
    pub volume: Option<f64>,
    pub position_qty: f64,
    pub avg_cost: f64,
    pub market_value: f64,
    pub unrealized_pnl: f64,
    /// Cumulative realized P&L from closed lots in this instrument this session.
    pub realized_pnl: f64,
    /// Absolute price change from the first visible day to today.
    pub change_abs: f64,
    /// Percentage price change from the first visible day to today (momentum).
    pub change_pct: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionState {
    pub session_id: String,
    pub username: String,
    pub starting_cash: f64,
    pub cash: f64,
    pub start_day: i64,
    pub days_per_session: i64,
    pub current_day: i64,
    pub days_remaining: i64,
    pub status: String,
    pub last_available_day: i64,
    /// "manual" or "auto".
    pub mode: String,
    /// Seconds between auto-advances (None when manual).
    pub auto_advance_secs: Option<i64>,
    /// Seconds remaining until the next auto-advance (None when manual or paused).
    pub next_advance_in_secs: Option<i64>,
    /// True when auto-advance is paused but the session is still auto mode.
    pub paused: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct PortfolioState {
    pub cash: f64,
    pub position_value: f64,
    pub equity: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    /// Market value of short positions (positive number = magnitude of shorts).
    pub short_market_value: f64,
    /// Cash the account can deploy toward opening new positions (can go negative).
    pub buying_power: f64,
    /// Dollar maintenance requirement against short positions (30% of short MV).
    pub maintenance_req: f64,
    /// True when equity is below the maintenance requirement (a margin call).
    pub margin_call: bool,
}

/// A lightweight view of the computer opponent's account, for the "vs
/// computer" header strip and end-of-game comparison.
#[derive(Debug, Clone, Serialize)]
pub struct OpponentState {
    pub name: String,
    pub starting_cash: f64,
    pub cash: f64,
    pub position_value: f64,
    pub equity: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    /// Number of open positions the AI currently holds.
    pub open_positions: i64,
}

/// All responses the server can send.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data")]
pub enum ServerMessage {
    /// Echoed greeting on connect.
    Welcome { message: String },
    /// Successful login with identity + list of prior sessions.
    LoginOk {
        user_id: String,
        username: String,
        display_name: String,
        sessions: Vec<SessionState>,
    },
    /// A brand new session was created and is now active.
    SessionStarted {
        session: SessionState,
        market: Vec<MarketRow>,
        portfolio: PortfolioState,
        #[serde(skip_serializing_if = "Option::is_none")]
        opponent: Option<OpponentState>,
    },
    /// Full snapshot: session + visible market + portfolio. Sent on open / day change.
    Snapshot {
        session: SessionState,
        market: Vec<MarketRow>,
        portfolio: PortfolioState,
        #[serde(skip_serializing_if = "Option::is_none")]
        opponent: Option<OpponentState>,
    },
    /// Visible price history for one instrument (only up to current day).
    History {
        instrument_id: String,
        current_day: i64,
        bars: Vec<HistoryBar>,
    },
    /// Result of an order request.
    OrderResult {
        status: String, // "filled" | "open" | "rejected"
        message: String,
        order: Option<serde_json::Value>,
        trade: Option<serde_json::Value>,
        session: SessionState,
        portfolio: PortfolioState,
        market: Vec<MarketRow>,
        #[serde(skip_serializing_if = "Option::is_none")]
        opponent: Option<OpponentState>,
    },
    /// Open orders + filled trades for the session.
    OrdersAndTrades {
        orders: Vec<serde_json::Value>,
        trades: Vec<serde_json::Value>,
    },
    /// The day advanced. New snapshot after the step.
    DayAdvanced {
        session: SessionState,
        market: Vec<MarketRow>,
        portfolio: PortfolioState,
        #[serde(skip_serializing_if = "Option::is_none")]
        opponent: Option<OpponentState>,
        completed: bool,
        result: Option<SessionResultData>,
        /// If a margin call forced liquidation this day, details of what was
        /// covered automatically. `None` when no liquidation happened.
        liquidation: Option<LiquidationInfo>,
    },
    /// P&L equity curve for the session.
    PnlHistory { points: Vec<PnlPoint> },
    /// All-time leaderboard of completed sessions, ranked by total P&L.
    Leaderboard { entries: Vec<LeaderboardRow> },
    /// The user's game data was wiped; the client should start fresh.
    ResetDone { message: String },
    /// A generic error reply.
    Error { message: String },
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionResultData {
    pub session_id: String,
    pub starting_cash: f64,
    pub final_equity: f64,
    pub pnl: f64,
    pub pnl_pct: f64,
    pub days_played: i64,
    pub max_drawdown: f64,
    /// When the player faced a computer opponent, its final standing so the
    /// end-of-game modal can show the head-to-head outcome.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opponent: Option<OpponentState>,
    /// True when the player beat the opponent on P&L (only when opponent Some).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player_won: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HistoryBar {
    pub game_day: i64,
    pub price: f64,
    pub bid: f64,
    pub ask: f64,
    pub volume: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PnlPoint {
    pub game_day: i64,
    pub equity: f64,
    pub pnl: f64,
}

/// One row of the all-time leaderboard.
#[derive(Debug, Clone, Serialize)]
pub struct LeaderboardRow {
    /// 1-based rank in the returned list.
    pub rank: i64,
    pub username: String,
    pub starting_cash: f64,
    /// Money the player ended with.
    pub final_balance: f64,
    /// Total won (positive) or lost (negative).
    pub pnl: f64,
    pub pnl_pct: f64,
    pub days_played: i64,
    pub max_drawdown: f64,
    pub mode: String,
    /// RFC3339 timestamp of completion.
    pub completed_at: String,
}

/// Details of an automatic margin-call liquidation.
#[derive(Debug, Clone, Serialize)]
pub struct LiquidationInfo {
    /// One entry per short position that was (partially) covered.
    pub covers: Vec<LiquidationCover>,
    /// Realized P&L booked by the liquidation (usually a loss).
    pub realized_pnl: f64,
    /// Equity before vs after liquidation.
    pub equity_before: f64,
    pub equity_after: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LiquidationCover {
    pub instrument_id: String,
    pub quantity: f64,
    pub price: f64,
}
