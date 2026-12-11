//! The computer opponent.
//!
//! A deliberately simple, fully deterministic trading bot that plays the same
//! market as the human, one trading day at a time. It keeps its own cash and
//! positions (`ai_positions`) so it never touches the player's ledger; the
//! engine calls [`take_turn`] once per day and [`mark`] to record its equity.
//!
//! Strategy: short-term momentum, long-only.
//!   * Each day, score every symbol by its return over the last `LOOKBACK` days.
//!   * Hold the top `TOP_N` ranked symbols, each sized to `POSITION_PCT` of the
//!     AI's current equity.
//!   * Sell down anything that has fallen out of the top set (or is now
//!     negative momentum) and buy up the current leaders.
//!
//! Buys fill at the ask and sells at the bid, exactly like the player, but the
//! AI skips per-order cash checks so it can always rebalance (it only spends
//! the cash it actually has, clamping quantity to available funds).

use std::collections::HashMap;

use chrono::Utc;

use crate::db::Db;
use crate::models::{AiPnlSnapshot, GameSession};
use crate::protocol::OpponentState;

/// How many trailing days define the momentum signal.
const LOOKBACK: i64 = 5;
/// How many top-ranked symbols the AI wants to hold.
const TOP_N: usize = 4;
/// Target weight per position, as a fraction of current equity.
const POSITION_PCT: f64 = 0.20;
/// Ignore moves smaller than this (in fractional return) — avoids churn.
const MIN_SIGNAL: f64 = 0.01;
/// The AI's display name.
pub const AI_NAME: &str = "Momentum Bot";

/// A single fill the AI made this turn (for optional logging/debugging).
#[derive(Debug, Clone)]
pub struct AiFill {
    pub instrument_id: String,
    pub side: String,
    pub quantity: f64,
    pub price: f64,
}

/// Compute the AI's current market value, equity, and P&L against the day's
/// prices. Returns `(cash, position_value, equity)`.
async fn value(
    db: &Db,
    s: &GameSession,
) -> anyhow::Result<(f64, f64, f64)> {
    let mut position_value = 0.0;
    let bars = db.bars_for_day(s.current_day).await?;
    let price_by: HashMap<&str, f64> =
        bars.iter().map(|b| (b.instrument_id.as_str(), b.price)).collect();
    for p in db.ai_positions_for(s.id).await? {
        let price = price_by.get(p.instrument_id.as_str()).copied().unwrap_or(p.avg_cost);
        position_value += p.quantity * price;
    }
    Ok((s.ai_cash, position_value, s.ai_cash + position_value))
}

/// Buy `qty` shares at `price`, updating AI cash + position (weighted avg cost).
async fn buy(
    db: &Db,
    s: &mut GameSession,
    instrument_id: &str,
    qty: f64,
    price: f64,
) -> anyhow::Result<()> {
    if qty <= 0.0 {
        return Ok(());
    }
    let existing = db.get_ai_position(s.id, instrument_id).await?;
    let (old_qty, old_cost) = existing
        .as_ref()
        .map(|p| (p.quantity, p.avg_cost))
        .unwrap_or((0.0, 0.0));
    let new_qty = old_qty + qty;
    let new_cost = if new_qty.abs() < 1e-9 {
        0.0
    } else if old_qty <= 1e-9 {
        price
    } else {
        (old_qty * old_cost + qty * price) / new_qty
    };
    s.ai_cash -= qty * price;
    db.set_ai_cash(s.id, s.ai_cash).await?;
    db.upsert_ai_position(s.id, instrument_id, new_qty, new_cost).await?;
    Ok(())
}

/// Sell `qty` shares at `price`, reducing the position (avg cost unchanged
/// while the position stays long; flips to `price` if it would go short).
async fn sell(
    db: &Db,
    s: &mut GameSession,
    instrument_id: &str,
    qty: f64,
    price: f64,
) -> anyhow::Result<()> {
    if qty <= 0.0 {
        return Ok(());
    }
    let existing = db.get_ai_position(s.id, instrument_id).await?;
    let (old_qty, old_cost) = existing
        .as_ref()
        .map(|p| (p.quantity, p.avg_cost))
        .unwrap_or((0.0, 0.0));
    let new_qty = old_qty - qty;
    let new_cost = if new_qty.abs() < 1e-9 {
        0.0
    } else if new_qty > 0.0 {
        old_cost
    } else {
        price
    };
    s.ai_cash += qty * price;
    db.set_ai_cash(s.id, s.ai_cash).await?;
    db.upsert_ai_position(s.id, instrument_id, new_qty, new_cost).await?;
    Ok(())
}

/// Compute a momentum score (fractional return over `LOOKBACK` days) from a
/// price series of `(day, price)` pairs. Returns `None` if there isn't enough
/// data or a usable base price. Pure, so it can be unit-tested directly.
pub fn momentum_score(mut pts: Vec<(i64, f64)>, lookback: i64) -> Option<f64> {
    pts.sort_by_key(|(d, _)| *d);
    if pts.len() < 2 {
        return None;
    }
    let latest = pts.last().map(|(_, p)| *p)?;
    let latest_day = pts.last().map(|(d, _)| *d)?;
    let target_day = latest_day - lookback;
    // Nearest price at or before the lookback point; else the earliest we have.
    let base = pts
        .iter()
        .rev()
        .find(|(d, _)| *d <= target_day)
        .or_else(|| pts.first())
        .map(|(_, p)| *p)?;
    if base.abs() < 1e-9 {
        return None;
    }
    Some((latest - base) / base)
}

/// From `(instrument, score)` pairs, pick the names to hold: positive-momentum
/// scores above `MIN_SIGNAL`, strongest first, capped at `top_n`. Pure.
pub fn select_wanted(mut scores: Vec<(String, f64)>, top_n: usize) -> Vec<(String, f64)> {
    scores.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scores
        .into_iter()
        .filter(|(_, r)| *r > MIN_SIGNAL)
        .take(top_n)
        .collect()
}

/// Advance the AI one trading day: rebalance toward the current momentum
/// leaders using only its own cash/positions. Returns the fills performed.
pub async fn take_turn(db: &Db, s: &mut GameSession) -> anyhow::Result<Vec<AiFill>> {
    if !s.vs_computer {
        return Ok(Vec::new());
    }

    let day = s.current_day;
    let bars = db.bars_for_day(day).await?;
    if bars.is_empty() {
        return Ok(Vec::new());
    }
    // ask/bid lookup for today.
    let ask_by: HashMap<String, f64> =
        bars.iter().map(|b| (b.instrument_id.clone(), b.ask)).collect();
    let bid_by: HashMap<String, f64> =
        bars.iter().map(|b| (b.instrument_id.clone(), b.bid)).collect();

    // Momentum scores: return over the last LOOKBACK days, per instrument.
    let history = db.bars_up_to_day(day).await?;
    // instrument -> Vec<(day, price)>
    let mut series: HashMap<String, Vec<(i64, f64)>> = HashMap::new();
    for b in &history {
        series
            .entry(b.instrument_id.clone())
            .or_default()
            .push((b.game_day, b.price));
    }
    let mut scores: Vec<(String, f64)> = Vec::new();
    for (iid, pts) in series {
        if let Some(ret) = momentum_score(pts, LOOKBACK) {
            scores.push((iid, ret));
        }
    }

    // The set we want to hold: top-N positive-momentum names above threshold.
    let wanted = select_wanted(scores, TOP_N);
    let wanted_ids: std::collections::HashSet<String> =
        wanted.iter().map(|(id, _)| id.clone()).collect();

    let mut fills = Vec::new();

    // 1. Sell anything we hold that is no longer wanted (sells fill at bid).
    let held = db.ai_positions_for(s.id).await?;
    for p in &held {
        if p.quantity > 1e-9 && !wanted_ids.contains(&p.instrument_id) {
            if let Some(&bid) = bid_by.get(&p.instrument_id) {
                let qty = p.quantity.floor();
                if qty >= 1.0 {
                    sell(db, s, &p.instrument_id, qty, bid).await?;
                    fills.push(AiFill {
                        instrument_id: p.instrument_id.clone(),
                        side: "sell".into(),
                        quantity: qty,
                        price: bid,
                    });
                }
            }
        }
    }

    // 2. Rebalance toward the target weight on each wanted name.
    let (_, _, equity) = value(db, s).await?;
    let target_value = equity * POSITION_PCT;
    for (iid, _) in &wanted {
        let ask = match ask_by.get(iid) {
            Some(&a) if a > 1e-9 => a,
            _ => continue,
        };
        let current_qty = db
            .get_ai_position(s.id, iid)
            .await?
            .map(|p| p.quantity)
            .unwrap_or(0.0);
        let current_value = current_qty * ask;
        let delta_value = target_value - current_value;

        if delta_value > ask {
            // Buy up to target, clamped to available cash.
            let mut qty = (delta_value / ask).floor();
            let max_affordable = (s.ai_cash / ask).floor();
            if qty > max_affordable {
                qty = max_affordable;
            }
            if qty >= 1.0 {
                buy(db, s, iid, qty, ask).await?;
                fills.push(AiFill {
                    instrument_id: iid.clone(),
                    side: "buy".into(),
                    quantity: qty,
                    price: ask,
                });
            }
        } else if delta_value < -ask {
            // Trim the position down toward target (sell at bid).
            let bid = match bid_by.get(iid) {
                Some(&b) if b > 1e-9 => b,
                _ => continue,
            };
            let qty = (-delta_value / bid).floor().min(current_qty.floor());
            if qty >= 1.0 {
                sell(db, s, iid, qty, bid).await?;
                fills.push(AiFill {
                    instrument_id: iid.clone(),
                    side: "sell".into(),
                    quantity: qty,
                    price: bid,
                });
            }
        }
    }

    Ok(fills)
}

/// Record the AI's equity for the current day and return a display state.
pub async fn mark(db: &Db, s: &GameSession) -> anyhow::Result<OpponentState> {
    let (cash, position_value, equity) = value(db, s).await?;
    let pnl = equity - s.ai_starting_cash;
    let pnl_pct = if s.ai_starting_cash != 0.0 {
        pnl / s.ai_starting_cash
    } else {
        0.0
    };
    let open_positions = db
        .ai_positions_for(s.id)
        .await?
        .into_iter()
        .filter(|p| p.quantity.abs() > 1e-9)
        .count() as i64;

    let snap = AiPnlSnapshot {
        id: None,
        session_id: s.id,
        game_day: s.current_day,
        equity,
        pnl,
        created_at: Utc::now(),
    };
    db.upsert_ai_pnl(&snap).await?;

    Ok(OpponentState {
        name: AI_NAME.to_string(),
        starting_cash: s.ai_starting_cash,
        cash,
        position_value,
        equity,
        pnl,
        pnl_pct,
        open_positions,
    })
}

/// Convenience: build the current opponent display state without recording a
/// new equity point (used for snapshots on open).
pub async fn state(db: &Db, s: &GameSession) -> anyhow::Result<OpponentState> {
    let (cash, position_value, equity) = value(db, s).await?;
    let pnl = equity - s.ai_starting_cash;
    let pnl_pct = if s.ai_starting_cash != 0.0 {
        pnl / s.ai_starting_cash
    } else {
        0.0
    };
    let open_positions = db
        .ai_positions_for(s.id)
        .await?
        .into_iter()
        .filter(|p| p.quantity.abs() > 1e-9)
        .count() as i64;
    Ok(OpponentState {
        name: AI_NAME.to_string(),
        starting_cash: s.ai_starting_cash,
        cash,
        position_value,
        equity,
        pnl,
        pnl_pct,
        open_positions,
    })
}

/// Seed the AI at session start: reset cash and record day-0 equity.
pub async fn init(db: &Db, s: &mut GameSession) -> anyhow::Result<()> {
    s.ai_cash = s.starting_cash;
    s.ai_starting_cash = s.starting_cash;
    db.set_ai_cash(s.id, s.ai_cash).await?;
    mark(db, s).await?;
    Ok(())
}

// -------------------------------------------------------------------------
// Tests — the momentum signal + selection logic, in isolation.
// -------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(a: f64, b: f64) {
        let tol = 1e-9 + 1e-9 * a.abs().max(b.abs());
        assert!(
            (a - b).abs() <= tol,
            "expected {b}, got {a} (diff {})",
            (a - b).abs()
        );
    }

    // ----- momentum_score ---------------------------------------------------

    #[test]
    fn momentum_needs_two_points() {
        assert!(momentum_score(vec![(0, 100.0)], LOOKBACK).is_none());
        assert!(momentum_score(vec![], LOOKBACK).is_none());
    }

    #[test]
    fn momentum_uses_exact_lookback_point() {
        // 6 days, lookback 5: latest day 5 price 150, base = day 0 price 100.
        let pts = vec![
            (0, 100.0),
            (1, 105.0),
            (2, 110.0),
            (3, 120.0),
            (4, 130.0),
            (5, 150.0),
        ];
        let r = momentum_score(pts, 5).unwrap();
        approx(r, 0.5); // (150-100)/100
    }

    #[test]
    fn momentum_falls_back_to_earliest_when_history_short() {
        // Only 3 points but lookback 5 → base is earliest (day 0 = 100).
        let pts = vec![(0, 100.0), (1, 110.0), (2, 120.0)];
        let r = momentum_score(pts, LOOKBACK).unwrap();
        approx(r, 0.2); // (120-100)/100
    }

    #[test]
    fn momentum_negative_move() {
        let pts = vec![(0, 100.0), (1, 80.0)];
        approx(momentum_score(pts, 5).unwrap(), -0.2);
    }

    #[test]
    fn momentum_zero_base_is_none() {
        let pts = vec![(0, 1e-12), (1, 50.0)];
        assert!(momentum_score(pts, 5).is_none());
    }

    #[test]
    fn momentum_sorts_unordered_input() {
        // Out-of-order days should still resolve to base=day0, latest=day1.
        let pts = vec![(1, 120.0), (0, 100.0)];
        approx(momentum_score(pts, 5).unwrap(), 0.2);
    }

    // ----- select_wanted ----------------------------------------------------

    fn s(id: &str, r: f64) -> (String, f64) {
        (id.to_string(), r)
    }

    #[test]
    fn select_orders_by_score_desc() {
        let scores = vec![s("A", 0.05), s("B", 0.30), s("C", 0.10)];
        let out = select_wanted(scores, 10);
        let ids: Vec<&str> = out.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["B", "C", "A"]);
    }

    #[test]
    fn select_caps_at_top_n() {
        let scores = vec![s("A", 0.1), s("B", 0.2), s("C", 0.3)];
        let out = select_wanted(scores, 2);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].0, "C");
        assert_eq!(out[1].0, "B");
    }

    #[test]
    fn select_filters_below_min_signal() {
        // MIN_SIGNAL is 0.01; scores at/below it are dropped.
        let scores = vec![s("A", 0.02), s("B", 0.01), s("C", 0.0), s("D", -0.5)];
        let out = select_wanted(scores, 10);
        let ids: Vec<&str> = out.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, vec!["A"]); // only strictly above 0.01
    }

    #[test]
    fn select_empty_when_all_weak() {
        let scores = vec![s("A", 0.001), s("B", -0.2)];
        assert!(select_wanted(scores, 10).is_empty());
    }
}

