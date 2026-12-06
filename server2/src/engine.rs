//! The game engine — the referee and bookkeeper.
//!
//! Owns all state transitions: building the visible market snapshot, executing
//! orders, marking the book, advancing the day, and completing sessions.
//! Nothing outside this module should mutate game state.

use std::collections::HashMap;

use anyhow::{anyhow, Result};
use chrono::Utc;
use mongodb::bson::oid::ObjectId;

use crate::db::Db;
use crate::models::*;
use crate::protocol::{
    HistoryBar, MarketRow, PnlPoint, PortfolioState, SessionResultData, SessionState,
};

/// Build a `SessionState` view from a raw session doc + the last available day.
pub fn session_state(s: &GameSession, last_available_day: i64) -> SessionState {
    let planned_end = (s.start_day + s.days_per_session).min(last_available_day + 1) - 1;
    SessionState {
        session_id: s.id.to_hex(),
        username: s.username.clone(),
        starting_cash: s.starting_cash,
        cash: s.cash,
        start_day: s.start_day,
        days_per_session: s.days_per_session,
        current_day: s.current_day,
        days_remaining: (planned_end - s.current_day).max(0),
        status: s.status.clone(),
        last_available_day,
    }
}

/// Compute the portfolio mark-to-market against the current day's bars.
pub async fn portfolio_state(db: &Db, s: &GameSession) -> Result<PortfolioState> {
    let positions = db.positions_for(s.id).await?;
    let bars = db.bars_for_day(s.current_day).await?;
    let price_by: HashMap<&str, f64> =
        bars.iter().map(|b| (b.instrument_id.as_str(), b.price)).collect();

    let mut position_value = 0.0;
    for p in &positions {
        if let Some(price) = price_by.get(p.instrument_id.as_str()) {
            position_value += p.quantity * price;
        } else {
            // No bar for this day (shouldn't happen) — fall back to cost basis.
            position_value += p.quantity * p.avg_cost;
        }
    }

    let equity = s.cash + position_value;
    let pnl = equity - s.starting_cash;
    let pnl_pct = if s.starting_cash != 0.0 {
        pnl / s.starting_cash
    } else {
        0.0
    };

    Ok(PortfolioState {
        cash: s.cash,
        position_value,
        equity,
        pnl,
        pnl_pct,
    })
}

/// Build the visible market snapshot: every equity at `current_day`, joined
/// with company metadata and the player's position in each name.
pub async fn market_rows(db: &Db, s: &GameSession) -> Result<Vec<MarketRow>> {
    let bars = db.bars_for_day(s.current_day).await?;
    let companies = db.all_companies().await?;
    let positions = db.positions_for(s.id).await?;
    let trades = db.trades_for(s.id).await?;

    // Momentum: compare the instrument's earliest available price (up to the
    // current day) with its price today. Bars come sorted by game_day ascending.
    let all_bars = db.bars_up_to_day(s.current_day).await?;
    // instrument -> (first price ever seen, its day, last price seen so far)
    let mut momentum: HashMap<String, (f64, i64, f64)> = HashMap::new();
    for b in &all_bars {
        let entry = momentum
            .entry(b.instrument_id.clone())
            .or_insert((b.price, b.game_day, b.price));
        // Bars are ascending; the last one we see is the most recent.
        if b.game_day >= entry.1 {
            entry.2 = b.price;
        }
    }

    let comp_by: HashMap<String, Company> =
        companies.into_iter().map(|c| (c.ticker.clone(), c)).collect();
    let pos_by: HashMap<String, Position> =
        positions.into_iter().map(|p| (p.instrument_id.clone(), p)).collect();

    // Realized P&L accumulated per instrument across all trades this session.
    let mut realized_by: HashMap<String, f64> = HashMap::new();
    for t in &trades {
        *realized_by.entry(t.instrument_id.clone()).or_insert(0.0) += t.realized_pnl;
    }

    let mut rows: Vec<MarketRow> = bars
        .into_iter()
        .map(|b| {
            let comp = comp_by.get(&b.instrument_id);
            let pos = pos_by.get(&b.instrument_id);
            let qty = pos.map(|p| p.quantity).unwrap_or(0.0);
            let avg_cost = pos.map(|p| p.avg_cost).unwrap_or(0.0);
            let market_value = qty * b.price;
            let unrealized_pnl = if qty != 0.0 {
                qty * (b.price - avg_cost)
            } else {
                0.0
            };
            let realized_pnl = realized_by.get(&b.instrument_id).copied().unwrap_or(0.0);

            // Momentum over the whole visible history.
            let (change_abs, change_pct) = match momentum.get(&b.instrument_id) {
                Some(&(first_price, _first_day, _last)) if first_price.abs() > 1e-9 => (
                    b.price - first_price,
                    (b.price - first_price) / first_price * 100.0,
                ),
                _ => (0.0, 0.0),
            };

            MarketRow {
                instrument_id: b.instrument_id.clone(),
                name: comp.map(|c| c.name.clone()).unwrap_or_default(),
                sector: comp
                    .map(|c| c.sector.clone())
                    .unwrap_or_else(|| "unknown".to_string()),
                size_tier: comp.and_then(|c| c.size_tier.clone()),
                price: b.price,
                bid: b.bid,
                ask: b.ask,
                volume: b.volume,
                position_qty: qty,
                avg_cost,
                market_value,
                unrealized_pnl,
                realized_pnl,
                change_abs,
                change_pct,
            }
        })
        .collect();

    rows.sort_by(|a, b| a.instrument_id.cmp(&b.instrument_id));
    Ok(rows)
}

/// Compute the P&L snapshot for the current day and persist it.
pub async fn mark_book(db: &Db, s: &GameSession) -> Result<PortfolioState> {
    let pf = portfolio_state(db, s).await?;
    let snap = PnlSnapshot {
        id: None,
        session_id: s.id,
        user_id: s.user_id,
        game_day: s.current_day,
        cash: pf.cash,
        position_value: pf.position_value,
        equity: pf.equity,
        pnl: pf.pnl,
        pnl_pct: pf.pnl_pct,
        created_at: Utc::now(),
    };
    db.upsert_pnl(&snap).await?;
    Ok(pf)
}

/// Fill a single trade against the current day, applying cash + position updates.
/// This is the shared fill routine used by both immediate market fills and
/// limit fills triggered on day advance.
async fn apply_fill(
    db: &Db,
    s: &mut GameSession,
    order_id: Option<ObjectId>,
    instrument_id: &str,
    side: &str,
    quantity: f64,
    price: f64,
    bar_timestamp: Option<chrono::DateTime<Utc>>,
) -> Result<Trade> {
    let notional = quantity * price;

    if side == "buy" {
        if s.cash + 1e-6 < notional {
            return Err(anyhow!("insufficient cash for this buy"));
        }
        s.cash -= notional;
    } else {
        s.cash += notional;
    }

    // Update position with weighted average cost.
    let existing = db.get_position(s.id, instrument_id).await?;
    let (old_qty, old_cost) = existing
        .as_ref()
        .map(|p| (p.quantity, p.avg_cost))
        .unwrap_or((0.0, 0.0));

    let (new_qty, new_cost) = if side == "buy" {
        let q = old_qty + quantity;
        let cost = if q.abs() < 1e-9 {
            0.0
        } else {
            (old_qty * old_cost + quantity * price) / q
        };
        (q, cost)
    } else {
        let q = old_qty - quantity;
        // Avg cost is unchanged on sells; realized P&L is booked against it.
        let cost = if q.abs() < 1e-9 { 0.0 } else { old_cost };
        (q, cost)
    };

    // Realized P&L only occurs on a sell, against the position's average cost.
    let realized_pnl = if side == "sell" {
        quantity * (price - old_cost)
    } else {
        0.0
    };

    db.set_cash(s.id, s.cash).await?;
    db.upsert_position(s.id, instrument_id, new_qty, new_cost).await?;

    let trade = Trade {
        id: ObjectId::new(),
        session_id: s.id,
        user_id: s.user_id,
        order_id,
        instrument_type: "equity".to_string(),
        instrument_id: instrument_id.to_string(),
        side: side.to_string(),
        quantity,
        price,
        notional,
        fees: 0.0,
        realized_pnl,
        game_day: s.current_day,
        timestamp: bar_timestamp,
        created_at: Utc::now(),
    };
    db.insert_trade(&trade).await?;
    Ok(trade)
}

/// The outcome of an order request.
pub enum OrderOutcome {
    Filled { order: Order, trade: Trade },
    Open { order: Order },
    Rejected { reason: String },
}

/// Place an order. Validates, fills market orders immediately, stores limit
/// orders as open until they can fill.
pub async fn place_order(
    db: &Db,
    mut s: GameSession,
    instrument_id: &str,
    side: &str,
    order_type: &str,
    quantity: f64,
    limit_price: Option<f64>,
) -> Result<OrderOutcome> {
    if s.status != "active" {
        return Ok(OrderOutcome::Rejected {
            reason: "session is not active".into(),
        });
    }
    if side != "buy" && side != "sell" {
        return Ok(OrderOutcome::Rejected {
            reason: "side must be buy or sell".into(),
        });
    }
    if !(quantity > 0.0) || quantity.fract() != 0.0 {
        return Ok(OrderOutcome::Rejected {
            reason: "quantity must be a positive whole number".into(),
        });
    }

    let bar = match db.bar(instrument_id, s.current_day).await? {
        Some(b) => b,
        None => {
            return Ok(OrderOutcome::Rejected {
                reason: format!("unknown instrument {instrument_id} on this day"),
            })
        }
    };

    if db.company_for(instrument_id).await?.is_none() {
        return Ok(OrderOutcome::Rejected {
            reason: format!("unknown instrument {instrument_id}"),
        });
    }

    let now = Utc::now();
    // Snapshot the fields the order-building helper needs so it does not
    // borrow `s` (which we later mutate through `&mut s`).
    let session_id = s.id;
    let user_id = s.user_id;
    let game_day = s.current_day;

    // Pre-validation against cash / holdings.
    if side == "sell" {
        let held = db
            .get_position(s.id, instrument_id)
            .await?
            .map(|p| p.quantity)
            .unwrap_or(0.0);
        if held + 1e-9 < quantity {
            return Ok(OrderOutcome::Rejected {
                reason: format!("you only hold {} shares", held),
            });
        }
    }

    let make_order = |status: &str, filled: f64, avg: Option<f64>| Order {
        id: ObjectId::new(),
        session_id,
        user_id,
        instrument_type: "equity".to_string(),
        instrument_id: instrument_id.to_string(),
        side: side.to_string(),
        order_type: order_type.to_string(),
        quantity,
        limit_price,
        status: status.to_string(),
        filled_quantity: filled,
        avg_fill_price: avg,
        game_day,
        created_at: now,
        updated_at: now,
    };

    if order_type == "market" {
        let fill_price = if side == "buy" { bar.ask } else { bar.bid };
        if side == "buy" && s.cash + 1e-6 < quantity * fill_price {
            return Ok(OrderOutcome::Rejected {
                reason: format!(
                    "insufficient cash: need {:.2}, have {:.2}",
                    quantity * fill_price,
                    s.cash
                ),
            });
        }
        // Create the order doc first so the trade can reference its id.
        let order = make_order("filled", quantity, Some(fill_price));
        match apply_fill(
            db,
            &mut s,
            Some(order.id),
            instrument_id,
            side,
            quantity,
            fill_price,
            bar.timestamp,
        )
        .await
        {
            Ok(trade) => {
                db.insert_order(&order).await?;
                Ok(OrderOutcome::Filled { order, trade })
            }
            Err(e) => Ok(OrderOutcome::Rejected {
                reason: e.to_string(),
            }),
        }
    } else if order_type == "limit" {
        let lp = match limit_price {
            Some(p) if p > 0.0 => p,
            _ => {
                return Ok(OrderOutcome::Rejected {
                    reason: "limit order requires a positive limit price".into(),
                })
            }
        };

        // Can it fill immediately against the current day?
        let fills_now = (side == "buy" && lp >= bar.ask) || (side == "sell" && lp <= bar.bid);

        if fills_now {
            let fill_price = if side == "buy" { bar.ask } else { bar.bid };
            if side == "buy" && s.cash + 1e-6 < quantity * fill_price {
                return Ok(OrderOutcome::Rejected {
                    reason: format!(
                        "insufficient cash: need {:.2}, have {:.2}",
                        quantity * fill_price,
                        s.cash
                    ),
                });
            }
            let stored = make_order("filled", quantity, Some(fill_price));
            match apply_fill(
                db,
                &mut s,
                Some(stored.id),
                instrument_id,
                side,
                quantity,
                fill_price,
                bar.timestamp,
            )
            .await
            {
                Ok(trade) => {
                    db.insert_order(&stored).await?;
                    Ok(OrderOutcome::Filled {
                        order: stored,
                        trade,
                    })
                }
                Err(e) => Ok(OrderOutcome::Rejected {
                    reason: e.to_string(),
                }),
            }
        } else {
            let order = make_order("open", 0.0, None);
            db.insert_order(&order).await?;
            Ok(OrderOutcome::Open { order })
        }
    } else {
        Ok(OrderOutcome::Rejected {
            reason: "order_type must be market or limit".into(),
        })
    }
}

/// Try to fill any open limit orders against the new day's bars.
/// Returns the number of fills.
pub async fn process_open_orders(db: &Db, mut s: GameSession) -> Result<usize> {
    let orders = db.orders_for(s.id).await?;
    let open: Vec<Order> = orders.into_iter().filter(|o| o.status == "open").collect();
    if open.is_empty() {
        return Ok(0);
    }
    let mut fills = 0;
    for o in open {
        let bar = match db.bar(&o.instrument_id, s.current_day).await? {
            Some(b) => b,
            None => continue,
        };
        let lp = o.limit_price.unwrap_or(0.0);
        let crosses =
            (o.side == "buy" && lp >= bar.ask) || (o.side == "sell" && lp <= bar.bid);
        if !crosses {
            continue;
        }
        let fill_price = if o.side == "buy" { bar.ask } else { bar.bid };
        // re-validate holdings/cash at fill time
        if o.side == "buy" && s.cash + 1e-6 < o.quantity * fill_price {
            continue;
        }
        if o.side == "sell" {
            let held = db
                .get_position(s.id, &o.instrument_id)
                .await?
                .map(|p| p.quantity)
                .unwrap_or(0.0);
            if held + 1e-9 < o.quantity {
                // position gone; cancel
                db.set_order_status(o.id, "cancelled").await?;
                continue;
            }
        }
        if apply_fill(
            db,
            &mut s,
            Some(o.id),
            &o.instrument_id,
            &o.side,
            o.quantity,
            fill_price,
            bar.timestamp,
        )
        .await
        .is_ok()
        {
            db.mark_order_filled(o.id, o.quantity, fill_price).await?;
            fills += 1;
        }
    }
    Ok(fills)
}

/// Advance the session by one day. Applies open-order fills on the new day,
/// marks the book, and completes the session if the planned end is reached.
/// Returns (updated session, completed?, optional result).
pub async fn advance_day(
    db: &Db,
    s: GameSession,
) -> Result<(GameSession, Option<SessionResultData>)> {
    if s.status != "active" {
        return Err(anyhow!("session is not active"));
    }
    let last_available = db.last_available_day().await?;
    let planned_end = (s.start_day + s.days_per_session).min(last_available + 1) - 1;

    if s.current_day >= last_available {
        return Err(anyhow!("reached the last available game day"));
    }

    let next_day = s.current_day + 1;
    db.update_session_day(s.id, next_day).await?;

    // Reload session so cash/current_day are fresh.
    let mut s = db
        .get_session(s.id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;

    // Fill any open limit orders that cross on the new day.
    process_open_orders(db, s.clone()).await?;

    // Reload after fills (cash may have changed).
    s = db
        .get_session(s.id)
        .await?
        .ok_or_else(|| anyhow!("session vanished"))?;

    mark_book(db, &s).await?;

    let completed = next_day >= planned_end;
    let mut result = None;
    if completed {
        db.complete_session(s.id).await?;
        // reload status
        s = db.get_session(s.id).await?.unwrap_or(s);
        result = Some(finalize_result(db, &s).await?);
    }

    Ok((s, result))
}

/// Produce the end-of-session result and persist it to game_results.
pub async fn finalize_result(db: &Db, s: &GameSession) -> Result<SessionResultData> {
    let points = db.pnl_for(s.id).await?;
    let final_equity = points.last().map(|p| p.equity).unwrap_or(s.cash);
    let pnl = final_equity - s.starting_cash;
    let pnl_pct = if s.starting_cash != 0.0 {
        pnl / s.starting_cash
    } else {
        0.0
    };
    let max_drawdown = max_drawdown(&points);
    let days_played = s.current_day - s.start_day + 1;

    let result = GameResult {
        id: None,
        user_id: s.user_id,
        username: s.username.clone(),
        session_id: Some(s.id),
        login_time: Utc::now(),
        final_balance: final_equity,
        pnl,
        days_played,
        created_at: Utc::now(),
    };
    db.insert_result(&result).await?;

    Ok(SessionResultData {
        session_id: s.id.to_hex(),
        starting_cash: s.starting_cash,
        final_equity,
        pnl,
        pnl_pct,
        days_played,
        max_drawdown,
    })
}

/// Max drawdown as a fraction of peak equity across the equity curve.
fn max_drawdown(points: &[PnlSnapshot]) -> f64 {
    let mut peak = f64::MIN;
    let mut max_dd = 0.0;
    for p in points {
        if p.equity > peak {
            peak = p.equity;
        }
        if peak > 0.0 {
            let dd = (peak - p.equity) / peak;
            if dd > max_dd {
                max_dd = dd;
            }
        }
    }
    max_dd
}

/// Build the visible history bars for one instrument.
pub async fn history(db: &Db, s: &GameSession, instrument_id: &str) -> Result<Vec<HistoryBar>> {
    let bars = db.history_up_to(instrument_id, s.current_day).await?;
    Ok(bars
        .into_iter()
        .map(|b| HistoryBar {
            game_day: b.game_day,
            price: b.price,
            bid: b.bid,
            ask: b.ask,
            volume: b.volume,
        })
        .collect())
}

/// Build the P&L equity curve for the session.
pub async fn pnl_points(db: &Db, s: &GameSession) -> Result<Vec<PnlPoint>> {
    let snaps = db.pnl_for(s.id).await?;
    Ok(snaps
        .into_iter()
        .map(|p| PnlPoint {
            game_day: p.game_day,
            equity: p.equity,
            pnl: p.pnl,
        })
        .collect())
}
