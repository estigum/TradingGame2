//! Domain models mirroring the MongoDB collections documented in the master summary.
//!
//! Collections: users, game_sessions, prices, companies, sectors, orders,
//! trades, positions, pnl, game_results.

use chrono::{DateTime, Utc};
use mongodb::bson::oid::ObjectId;
use serde::{Deserialize, Deserializer, Serialize};

/// Default amount every player starts a session with.
pub const DEFAULT_STARTING_CASH: f64 = 5_000_000.0;

/// Default number of game-days a session runs for.
pub const DEFAULT_DAYS_PER_SESSION: i64 = 40;

/// Margin requirement for short positions, applied to gross short market value.
/// Used both as the initial requirement when opening a short and as the
/// maintenance requirement that can trigger a margin call.
pub const MAINTENANCE_MARGIN: f64 = 0.30;

/// Deserialize an integer day number that may be stored in Mongo as Int32,
/// Int64, or Double. Accepts any of them and rounds to the nearest integer.
fn de_i64_lenient<'de, D>(d: D) -> Result<i64, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error;
    let v = mongodb::bson::Bson::deserialize(d)?;
    use mongodb::bson::Bson;
    match v {
        Bson::Int32(i) => Ok(i as i64),
        Bson::Int64(i) => Ok(i),
        Bson::Double(f) => Ok(f.round() as i64),
        Bson::String(s) => s
            .parse::<i64>()
            .map_err(|_| D::Error::custom(format!("bad day string: {s}"))),
        other => Err(D::Error::custom(format!("unexpected day type: {other:?}"))),
    }
}

/// Convert any BSON value that represents a date/time into a `DateTime<Utc>`.
/// Handles a real BSON date, an RFC3339 string, or a numeric epoch (ms/sec).
fn bson_to_utc(v: mongodb::bson::Bson) -> Option<DateTime<Utc>> {
    use mongodb::bson::Bson;
    match v {
        Bson::DateTime(dt) => Some(dt.to_chrono()),
        Bson::String(s) => DateTime::parse_from_rfc3339(&s)
            .ok()
            .map(|d| d.with_timezone(&Utc)),
        Bson::Int64(ms) => Some(mongodb::bson::DateTime::from_millis(ms).to_chrono()),
        Bson::Int32(ms) => Some(mongodb::bson::DateTime::from_millis(ms as i64).to_chrono()),
        Bson::Double(ms) => Some(mongodb::bson::DateTime::from_millis(ms as i64).to_chrono()),
        Bson::Null => None,
        _ => None,
    }
}

/// Tolerant required-datetime deserializer.
fn de_datetime<'de, D>(d: D) -> Result<DateTime<Utc>, D::Error>
where
    D: Deserializer<'de>,
{
    use serde::de::Error;
    let v = mongodb::bson::Bson::deserialize(d)?;
    bson_to_utc(v).ok_or_else(|| D::Error::custom("could not parse date field"))
}

/// Tolerant optional-datetime deserializer.
fn de_datetime_opt<'de, D>(d: D) -> Result<Option<DateTime<Utc>>, D::Error>
where
    D: Deserializer<'de>,
{
    let v = mongodb::bson::Bson::deserialize(d)?;
    Ok(bson_to_utc(v))
}

// ---------------------------------------------------------------------------
// users
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    pub username: String,
    pub password: String,
    #[serde(rename = "firstName", default)]
    pub first_name: Option<String>,
    #[serde(rename = "lastName", default)]
    pub last_name: Option<String>,
    #[serde(default)]
    pub country: Option<String>,
    #[serde(rename = "createdAt", default, deserialize_with = "de_datetime_opt")]
    pub created_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// companies / sectors
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Company {
    #[serde(rename = "_id", default)]
    pub id: Option<ObjectId>,
    pub ticker: String,
    pub name: String,
    pub sector: String,
    #[serde(default)]
    pub size_tier: Option<String>,
    #[serde(default)]
    pub profile: Option<String>,
    #[serde(default)]
    pub beta: Option<f64>,
    #[serde(default)]
    pub avg_volume: Option<f64>,
    #[serde(default)]
    pub market_cap: Option<f64>,
}

/// A sector document from the `sectors` collection. Modeled for schema
/// completeness (and future sector-rotation logic); currently not read by the
/// engine, hence the `allow(dead_code)`.
#[allow(dead_code)]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sector {
    #[serde(rename = "_id", default)]
    pub id: Option<ObjectId>,
    #[serde(rename = "sectorId")]
    pub sector_id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub defensive: bool,
    #[serde(rename = "rateSensitive", default)]
    pub rate_sensitive: bool,
    #[serde(rename = "commodityLinked", default)]
    pub commodity_linked: bool,
}

// ---------------------------------------------------------------------------
// prices
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceBar {
    #[serde(rename = "_id", default)]
    pub id: Option<ObjectId>,
    #[serde(rename = "instrumentType", default)]
    pub instrument_type: String,
    #[serde(rename = "instrumentId")]
    pub instrument_id: String,
    #[serde(alias = "gameDay", deserialize_with = "de_i64_lenient")]
    pub game_day: i64,

    #[serde(default, deserialize_with = "de_datetime_opt")]
    pub timestamp: Option<DateTime<Utc>>,
    pub price: f64,
    pub bid: f64,
    pub ask: f64,
    #[serde(default)]
    pub volume: Option<f64>,
    #[serde(default)]
    pub meta: Option<PriceMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PriceMeta {
    #[serde(default)]
    pub sector: Option<String>,
    #[serde(default)]
    pub size_tier: Option<String>,
}

// ---------------------------------------------------------------------------
// game_sessions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameSession {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    #[serde(rename = "userId")]
    pub user_id: ObjectId,
    pub username: String,
    #[serde(rename = "startingCash")]
    pub starting_cash: f64,
    pub cash: f64,
    #[serde(rename = "startDay")]
    pub start_day: i64,
    #[serde(rename = "daysPerSession")]
    pub days_per_session: i64,
    #[serde(rename = "currentDay")]
    pub current_day: i64,
    pub status: String, // "active" | "completed"
    /// How the day advances: "manual" (player clicks) or "auto" (server timer).
    #[serde(default = "default_mode")]
    pub mode: String,
    /// Seconds between automatic day advances when `mode == "auto"`.
    #[serde(rename = "autoAdvanceSecs", default)]
    pub auto_advance_secs: Option<i64>,
    /// When true, the auto-advance ticker skips this session (paused).
    #[serde(default)]
    pub paused: bool,
    /// When the current day was last advanced (or session start). Used by the
    /// auto-advance ticker to decide when the next step is due.
    #[serde(rename = "lastAdvanceAt", default, deserialize_with = "de_datetime_opt")]
    pub last_advance_at: Option<DateTime<Utc>>,
    #[serde(rename = "createdAt", deserialize_with = "de_datetime")]
    pub created_at: DateTime<Utc>,
    #[serde(rename = "endedAt", default, deserialize_with = "de_datetime_opt")]
    pub ended_at: Option<DateTime<Utc>>,
    /// When true, a computer opponent ("AI") trades alongside the player in
    /// this session. The AI keeps its own cash/positions in the `ai_positions`
    /// and `ai_pnl` collections, both keyed by this session id.
    #[serde(rename = "vsComputer", default)]
    pub vs_computer: bool,
    /// The AI opponent's cash balance (parallel ledger, only meaningful when
    /// `vs_computer` is true).
    #[serde(rename = "aiCash", default)]
    pub ai_cash: f64,
    /// The AI opponent's starting cash (for computing its P&L / return).
    #[serde(rename = "aiStartingCash", default)]
    pub ai_starting_cash: f64,
}

fn default_mode() -> String {
    "manual".to_string()
}

// ---------------------------------------------------------------------------
// ai_positions — the computer opponent's holdings (one doc per session+symbol)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiPosition {
    #[serde(rename = "_id", default)]
    pub id: Option<ObjectId>,
    #[serde(rename = "sessionId")]
    pub session_id: ObjectId,
    #[serde(rename = "instrumentId")]
    pub instrument_id: String,
    pub quantity: f64,
    #[serde(rename = "avgCost")]
    pub avg_cost: f64,
    #[serde(rename = "updatedAt", deserialize_with = "de_datetime")]
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// ai_pnl — the computer opponent's per-day equity curve
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiPnlSnapshot {
    #[serde(rename = "_id", default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    #[serde(rename = "sessionId")]
    pub session_id: ObjectId,
    #[serde(rename = "gameDay")]
    pub game_day: i64,
    pub equity: f64,
    pub pnl: f64,
    #[serde(rename = "createdAt", deserialize_with = "de_datetime")]
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// orders
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Order {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    #[serde(rename = "sessionId")]
    pub session_id: ObjectId,
    #[serde(rename = "userId")]
    pub user_id: ObjectId,
    #[serde(rename = "instrumentType")]
    pub instrument_type: String,
    #[serde(rename = "instrumentId")]
    pub instrument_id: String,
    pub side: String, // "buy" | "sell"
    #[serde(rename = "type")]
    pub order_type: String, // "market" | "limit"
    pub quantity: f64,
    #[serde(rename = "limitPrice", default)]
    pub limit_price: Option<f64>,
    pub status: String, // "open" | "filled" | "cancelled"
    #[serde(rename = "filledQuantity", default)]
    pub filled_quantity: f64,
    #[serde(rename = "avgFillPrice", default)]
    pub avg_fill_price: Option<f64>,
    #[serde(rename = "gameDay")]
    pub game_day: i64,

    #[serde(rename = "createdAt", deserialize_with = "de_datetime")]
    pub created_at: DateTime<Utc>,

    #[serde(rename = "updatedAt", deserialize_with = "de_datetime")]
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// trades
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Trade {
    #[serde(rename = "_id")]
    pub id: ObjectId,
    #[serde(rename = "sessionId")]
    pub session_id: ObjectId,
    #[serde(rename = "userId")]
    pub user_id: ObjectId,
    #[serde(rename = "orderId", default)]
    pub order_id: Option<ObjectId>,
    #[serde(rename = "instrumentType")]
    pub instrument_type: String,
    #[serde(rename = "instrumentId")]
    pub instrument_id: String,
    pub side: String,
    pub quantity: f64,
    pub price: f64,
    pub notional: f64,
    #[serde(default)]
    pub fees: f64,
    #[serde(rename = "realizedPnl", default)]
    pub realized_pnl: f64,
    #[serde(rename = "gameDay")]
    pub game_day: i64,
    #[serde(default, deserialize_with = "de_datetime_opt")]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(rename = "createdAt", deserialize_with = "de_datetime")]
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// positions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Position {
    #[serde(rename = "_id", default)]
    pub id: Option<ObjectId>,
    #[serde(rename = "sessionId")]
    pub session_id: ObjectId,
    #[serde(rename = "instrumentId")]
    pub instrument_id: String,
    pub quantity: f64,
    #[serde(rename = "avgCost")]
    pub avg_cost: f64,
    #[serde(rename = "updatedAt", deserialize_with = "de_datetime")]
    pub updated_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// pnl
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PnlSnapshot {
    #[serde(rename = "_id", default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    #[serde(rename = "sessionId")]
    pub session_id: ObjectId,
    #[serde(rename = "userId")]
    pub user_id: ObjectId,
    #[serde(rename = "gameDay")]
    pub game_day: i64,
    pub cash: f64,
    #[serde(rename = "positionValue")]
    pub position_value: f64,
    pub equity: f64,
    pub pnl: f64,
    #[serde(rename = "pnlPct")]
    pub pnl_pct: f64,

    #[serde(rename = "createdAt", deserialize_with = "de_datetime")]
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// game_results
// ---------------------------------------------------------------------------
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GameResult {
    #[serde(rename = "_id", default)]
    pub id: Option<ObjectId>,
    #[serde(rename = "userId")]
    pub user_id: ObjectId,
    pub username: String,
    #[serde(rename = "sessionId", default)]
    pub session_id: Option<ObjectId>,
    #[serde(rename = "loginTime", deserialize_with = "de_datetime")]
    pub login_time: DateTime<Utc>,
    #[serde(rename = "finalBalance")]
    pub final_balance: f64,
    pub pnl: f64,
    #[serde(rename = "daysPlayed", default)]
    pub days_played: i64,
    #[serde(rename = "createdAt", deserialize_with = "de_datetime")]
    pub created_at: DateTime<Utc>,
}

// ---------------------------------------------------------------------------
// leaderboard
// ---------------------------------------------------------------------------
//
// One document per *completed* session (so a user may appear many times). Flat
// and display-ready so the all-time list is a cheap sorted read. Written by
// `engine::finalize_result` when a session finishes its last day.

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LeaderboardEntry {
    #[serde(rename = "_id", default, skip_serializing_if = "Option::is_none")]
    pub id: Option<ObjectId>,
    #[serde(rename = "userId", default)]
    pub user_id: Option<ObjectId>,
    pub username: String,
    #[serde(rename = "sessionId", default)]
    pub session_id: Option<ObjectId>,
    #[serde(rename = "startingCash")]
    pub starting_cash: f64,
    /// Money the player ended with (final equity).
    #[serde(rename = "finalBalance")]
    pub final_balance: f64,
    /// Total won (positive) or lost (negative) in dollars.
    pub pnl: f64,
    /// Return as a fraction of starting cash (e.g. 0.12 == +12%).
    #[serde(rename = "pnlPct")]
    pub pnl_pct: f64,
    #[serde(rename = "daysPlayed", default)]
    pub days_played: i64,
    #[serde(rename = "maxDrawdown", default)]
    pub max_drawdown: f64,
    /// "manual" or "auto".
    #[serde(default = "default_mode")]
    pub mode: String,
    #[serde(rename = "completedAt", deserialize_with = "de_datetime")]
    pub completed_at: DateTime<Utc>,
}
