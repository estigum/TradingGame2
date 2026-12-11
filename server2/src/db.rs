//! MongoDB access layer. Wraps a `mongodb::Database` and exposes the
//! specific queries the game needs.

use anyhow::Result;
use futures::stream::TryStreamExt;
use mongodb::bson::{doc, oid::ObjectId};
use mongodb::{options::ClientOptions, Client, Database};

use crate::models::*;

pub const DB_NAME: &str = "TradingGame";

#[derive(Clone)]
pub struct Db {
    pub db: Database,
}

impl Db {
    pub async fn connect(uri: &str) -> Result<Self> {
        let client_options = ClientOptions::parse(uri).await?;
        let client = Client::with_options(client_options)?;
        let db = client.database(DB_NAME);
        Ok(Self { db })
    }

    // ----- users -----------------------------------------------------------

    pub async fn find_user(&self, username: &str) -> Result<Option<User>> {
        Ok(self
            .db
            .collection::<User>("users")
            .find_one(doc! { "username": username }, None)
            .await?)
    }

    /// Create a user with a hashed password placeholder if none exists.
    pub async fn ensure_user(
        &self,
        username: &str,
        hashed_password: &str,
    ) -> Result<User> {
        if let Some(u) = self.find_user(username).await? {
            return Ok(u);
        }
        let user = User {
            id: ObjectId::new(),
            username: username.to_string(),
            password: hashed_password.to_string(),
            first_name: Some(username.to_string()),
            last_name: None,
            country: None,
            created_at: Some(chrono::Utc::now()),
        };
        self.db
            .collection::<User>("users")
            .insert_one(&user, None)
            .await?;
        Ok(user)
    }

    // ----- companies -------------------------------------------------------

    pub async fn all_companies(&self) -> Result<Vec<Company>> {
        let cursor = self
            .db
            .collection::<Company>("companies")
            .find(doc! {}, None)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    pub async fn company_for(&self, ticker: &str) -> Result<Option<Company>> {
        Ok(self
            .db
            .collection::<Company>("companies")
            .find_one(doc! { "ticker": ticker }, None)
            .await?)
    }

    // ----- prices ----------------------------------------------------------
    //
    // NOTE: real data may store `game_day` as Int32, Int64, or Double, and
    // `instrumentType` may be absent or vary in case. To stay robust we match
    // `game_day` against integer *and* double representations, and we do NOT
    // hard-require a specific instrumentType value.

    /// Match a numeric `game_day` regardless of how Mongo stored it.
    fn game_day_match(day: i64) -> mongodb::bson::Bson {
        use mongodb::bson::Bson;
        Bson::Document(doc! {
            "$in": [
                day,          // i64 -> Int64
                day as i32,   // Int32
                day as f64,   // Double
            ]
        })
    }

    /// Filter matching a day under either `game_day` or `gameDay`, any numeric type.
    fn day_filter(day: i64) -> mongodb::bson::Document {
        let m = Self::game_day_match(day);
        doc! {
            "$or": [
                { "game_day": m.clone() },
                { "gameDay": m.clone() },
            ]
        }
    }

    pub async fn bar(&self, instrument_id: &str, day: i64) -> Result<Option<PriceBar>> {
        let mut filter = Self::day_filter(day);
        filter.insert("instrumentId", instrument_id);
        Ok(self
            .db
            .collection::<PriceBar>("prices")
            .find_one(filter, None)
            .await?)
    }

    pub async fn bars_for_day(&self, day: i64) -> Result<Vec<PriceBar>> {
        let cursor = self
            .db
            .collection::<PriceBar>("prices")
            .find(Self::day_filter(day), None)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    pub async fn history_up_to(
        &self,
        instrument_id: &str,
        current_day: i64,
    ) -> Result<Vec<PriceBar>> {
        use mongodb::options::FindOptions;
        let opts = FindOptions::builder().sort(doc! { "game_day": 1 }).build();
        // Fetch this instrument's bars and filter the day ceiling in Rust so we
        // are immune to int/double storage differences on the comparison.
        let cursor = self
            .db
            .collection::<PriceBar>("prices")
            .find(doc! { "instrumentId": instrument_id }, opts)
            .await?;
        let bars: Vec<PriceBar> = cursor.try_collect().await?;
        Ok(bars
            .into_iter()
            .filter(|b| b.game_day <= current_day)
            .collect())
    }

    /// Fetch every price bar across all instruments with `game_day <= day`.
    /// Used to compute per-instrument momentum (first vs latest price).
    pub async fn bars_up_to_day(&self, day: i64) -> Result<Vec<PriceBar>> {
        use mongodb::options::FindOptions;
        let opts = FindOptions::builder().sort(doc! { "game_day": 1 }).build();
        // Fetch all bars and filter the day ceiling in Rust so we are immune to
        // int/double storage differences on the comparison.
        let cursor = self
            .db
            .collection::<PriceBar>("prices")
            .find(doc! {}, opts)
            .await?;
        let bars: Vec<PriceBar> = cursor.try_collect().await?;
        Ok(bars.into_iter().filter(|b| b.game_day <= day).collect())
    }

    /// The highest game_day present in the price data.
    pub async fn last_available_day(&self) -> Result<i64> {
        use mongodb::options::FindOneOptions;
        let opts = FindOneOptions::builder()
            .sort(doc! { "game_day": -1 })
            .build();
        let bar = self
            .db
            .collection::<PriceBar>("prices")
            .find_one(doc! {}, opts)
            .await?;
        Ok(bar.map(|b| b.game_day).unwrap_or(0))
    }

    // ----- game_sessions ---------------------------------------------------

    pub async fn insert_session(&self, s: &GameSession) -> Result<()> {
        self.db
            .collection::<GameSession>("game_sessions")
            .insert_one(s, None)
            .await?;
        Ok(())
    }

    pub async fn get_session(&self, id: ObjectId) -> Result<Option<GameSession>> {
        Ok(self
            .db
            .collection::<GameSession>("game_sessions")
            .find_one(doc! { "_id": id }, None)
            .await?)
    }

    pub async fn sessions_for_user(&self, user_id: ObjectId) -> Result<Vec<GameSession>> {
        use mongodb::options::FindOptions;
        let opts = FindOptions::builder()
            .sort(doc! { "createdAt": -1 })
            .build();
        let cursor = self
            .db
            .collection::<GameSession>("game_sessions")
            .find(doc! { "userId": user_id }, opts)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    pub async fn update_session_day(&self, id: ObjectId, day: i64) -> Result<()> {
        self.db
            .collection::<GameSession>("game_sessions")
            .update_one(
                doc! { "_id": id },
                doc! {
                    "$set": {
                        "currentDay": day,
                        "lastAdvanceAt": mongodb::bson::DateTime::now(),
                    }
                },
                None,
            )
            .await?;
        Ok(())
    }

    /// All active sessions that are in auto-advance mode.
    pub async fn active_auto_sessions(&self) -> Result<Vec<GameSession>> {
        let cursor = self
            .db
            .collection::<GameSession>("game_sessions")
            .find(doc! { "status": "active", "mode": "auto" }, None)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    /// Pause or resume auto-advance for a session. Optionally update the
    /// interval in the same write. When resuming, reset `lastAdvanceAt` so the
    /// countdown restarts cleanly rather than firing immediately.
    pub async fn set_auto_paused(
        &self,
        id: ObjectId,
        paused: bool,
        auto_advance_secs: Option<i64>,
    ) -> Result<()> {
        let mut set = doc! { "paused": paused };
        if let Some(secs) = auto_advance_secs {
            set.insert("autoAdvanceSecs", secs.max(5));
        }
        if !paused {
            set.insert("lastAdvanceAt", mongodb::bson::DateTime::now());
        }
        self.db
            .collection::<GameSession>("game_sessions")
            .update_one(doc! { "_id": id }, doc! { "$set": set }, None)
            .await?;
        Ok(())
    }

    pub async fn complete_session(&self, id: ObjectId) -> Result<()> {
        self.db
            .collection::<GameSession>("game_sessions")
            .update_one(
                doc! { "_id": id },
                doc! { "$set": { "status": "completed", "endedAt": mongodb::bson::DateTime::now() } },
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn set_cash(&self, id: ObjectId, cash: f64) -> Result<()> {
        self.db
            .collection::<GameSession>("game_sessions")
            .update_one(doc! { "_id": id }, doc! { "$set": { "cash": cash } }, None)
            .await?;
        Ok(())
    }

    // ----- positions -------------------------------------------------------

    pub async fn positions_for(
        &self,
        session_id: ObjectId,
    ) -> Result<Vec<Position>> {
        let cursor = self
            .db
            .collection::<Position>("positions")
            .find(doc! { "sessionId": session_id }, None)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    pub async fn get_position(
        &self,
        session_id: ObjectId,
        instrument_id: &str,
    ) -> Result<Option<Position>> {
        Ok(self
            .db
            .collection::<Position>("positions")
            .find_one(
                doc! { "sessionId": session_id, "instrumentId": instrument_id },
                None,
            )
            .await?)
    }

    pub async fn upsert_position(
        &self,
        session_id: ObjectId,
        instrument_id: &str,
        quantity: f64,
        avg_cost: f64,
    ) -> Result<()> {
        if quantity.abs() < 1e-9 {
            self.db
                .collection::<Position>("positions")
                .delete_one(
                    doc! { "sessionId": session_id, "instrumentId": instrument_id },
                    None,
                )
                .await?;
            return Ok(());
        }
        self.db
            .collection::<Position>("positions")
            .update_one(
                doc! { "sessionId": session_id, "instrumentId": instrument_id },
                doc! {
                    "$set": {
                        "quantity": quantity,
                        "avgCost": avg_cost,
                        "updatedAt": mongodb::bson::DateTime::now(),
                    }
                },
                mongodb::options::UpdateOptions::builder().upsert(true).build(),
            )
            .await?;
        Ok(())
    }

    // ----- orders ----------------------------------------------------------

    pub async fn insert_order(&self, o: &Order) -> Result<()> {
        self.db
            .collection::<Order>("orders")
            .insert_one(o, None)
            .await?;
        Ok(())
    }

    pub async fn get_order(&self, id: ObjectId) -> Result<Option<Order>> {
        Ok(self
            .db
            .collection::<Order>("orders")
            .find_one(doc! { "_id": id }, None)
            .await?)
    }

    pub async fn orders_for(&self, session_id: ObjectId) -> Result<Vec<Order>> {
        use mongodb::options::FindOptions;
        let opts = FindOptions::builder()
            .sort(doc! { "createdAt": -1 })
            .build();
        let cursor = self
            .db
            .collection::<Order>("orders")
            .find(doc! { "sessionId": session_id }, opts)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    pub async fn set_order_status(&self, id: ObjectId, status: &str) -> Result<()> {
        self.db
            .collection::<Order>("orders")
            .update_one(
                doc! { "_id": id },
                doc! {
                    "$set": {
                        "status": status,
                        "updatedAt": mongodb::bson::DateTime::now(),
                    }
                },
                None,
            )
            .await?;
        Ok(())
    }

    pub async fn mark_order_filled(
        &self,
        id: ObjectId,
        filled_qty: f64,
        avg_price: f64,
    ) -> Result<()> {
        self.db
            .collection::<Order>("orders")
            .update_one(
                doc! { "_id": id },
                doc! {
                    "$set": {
                        "status": "filled",
                        "filledQuantity": filled_qty,
                        "avgFillPrice": avg_price,
                        "updatedAt": mongodb::bson::DateTime::now(),
                    }
                },
                None,
            )
            .await?;
        Ok(())
    }

    // ----- trades ----------------------------------------------------------

    pub async fn insert_trade(&self, t: &Trade) -> Result<()> {
        self.db
            .collection::<Trade>("trades")
            .insert_one(t, None)
            .await?;
        Ok(())
    }

    pub async fn trades_for(&self, session_id: ObjectId) -> Result<Vec<Trade>> {
        use mongodb::options::FindOptions;
        let opts = FindOptions::builder()
            .sort(doc! { "createdAt": -1 })
            .build();
        let cursor = self
            .db
            .collection::<Trade>("trades")
            .find(doc! { "sessionId": session_id }, opts)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    // ----- pnl -------------------------------------------------------------

    pub async fn upsert_pnl(&self, snap: &PnlSnapshot) -> Result<()> {
        self.db
            .collection::<PnlSnapshot>("pnl")
            .update_one(
                doc! { "sessionId": snap.session_id, "gameDay": snap.game_day },
                doc! {
                    "$set": {
                        "userId": snap.user_id,
                        "cash": snap.cash,
                        "positionValue": snap.position_value,
                        "equity": snap.equity,
                        "pnl": snap.pnl,
                        "pnlPct": snap.pnl_pct,
                        "createdAt": mongodb::bson::DateTime::now(),
                    }
                },
                mongodb::options::UpdateOptions::builder().upsert(true).build(),
            )
            .await?;
        Ok(())
    }

    pub async fn pnl_for(&self, session_id: ObjectId) -> Result<Vec<PnlSnapshot>> {
        let cursor = self
            .db
            .collection::<PnlSnapshot>("pnl")
            .find(doc! { "sessionId": session_id }, None)
            .await?;
        let mut snaps: Vec<PnlSnapshot> = cursor.try_collect().await?;
        // Sort in Rust by numeric game day so mixed BSON int/double storage (or
        // missing values) can never mis-order the curve. `last()` must be the
        // final day for finalize/leaderboard to report the right equity.
        snaps.sort_by_key(|p| p.game_day);
        Ok(snaps)
    }

    // ----- ai_positions / ai_pnl (computer opponent) -----------------------

    /// The AI opponent's positions for a session.
    pub async fn ai_positions_for(&self, session_id: ObjectId) -> Result<Vec<AiPosition>> {
        let cursor = self
            .db
            .collection::<AiPosition>("ai_positions")
            .find(doc! { "sessionId": session_id }, None)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    pub async fn get_ai_position(
        &self,
        session_id: ObjectId,
        instrument_id: &str,
    ) -> Result<Option<AiPosition>> {
        Ok(self
            .db
            .collection::<AiPosition>("ai_positions")
            .find_one(
                doc! { "sessionId": session_id, "instrumentId": instrument_id },
                None,
            )
            .await?)
    }

    pub async fn upsert_ai_position(
        &self,
        session_id: ObjectId,
        instrument_id: &str,
        quantity: f64,
        avg_cost: f64,
    ) -> Result<()> {
        if quantity.abs() < 1e-9 {
            self.db
                .collection::<AiPosition>("ai_positions")
                .delete_one(
                    doc! { "sessionId": session_id, "instrumentId": instrument_id },
                    None,
                )
                .await?;
            return Ok(());
        }
        self.db
            .collection::<AiPosition>("ai_positions")
            .update_one(
                doc! { "sessionId": session_id, "instrumentId": instrument_id },
                doc! {
                    "$set": {
                        "quantity": quantity,
                        "avgCost": avg_cost,
                        "updatedAt": mongodb::bson::DateTime::now(),
                    }
                },
                mongodb::options::UpdateOptions::builder().upsert(true).build(),
            )
            .await?;
        Ok(())
    }

    /// Persist the AI's cash onto the session doc (parallel ledger).
    pub async fn set_ai_cash(&self, id: ObjectId, ai_cash: f64) -> Result<()> {
        self.db
            .collection::<GameSession>("game_sessions")
            .update_one(doc! { "_id": id }, doc! { "$set": { "aiCash": ai_cash } }, None)
            .await?;
        Ok(())
    }

    /// Upsert one day of the AI equity curve.
    pub async fn upsert_ai_pnl(&self, snap: &AiPnlSnapshot) -> Result<()> {
        self.db
            .collection::<AiPnlSnapshot>("ai_pnl")
            .update_one(
                doc! { "sessionId": snap.session_id, "gameDay": snap.game_day },
                doc! {
                    "$set": {
                        "equity": snap.equity,
                        "pnl": snap.pnl,
                        "createdAt": mongodb::bson::DateTime::now(),
                    }
                },
                mongodb::options::UpdateOptions::builder().upsert(true).build(),
            )
            .await?;
        Ok(())
    }

    /// Delete a session's AI positions + equity curve (used by Start Over).
    pub async fn delete_ai_data(&self, session_ids: &[ObjectId]) -> Result<()> {
        if session_ids.is_empty() {
            return Ok(());
        }
        let filter = doc! { "sessionId": { "$in": session_ids.to_vec() } };
        self.db
            .collection::<AiPosition>("ai_positions")
            .delete_many(filter.clone(), None)
            .await?;
        self.db
            .collection::<AiPnlSnapshot>("ai_pnl")
            .delete_many(filter, None)
            .await?;
        Ok(())
    }

    // ----- game_results ----------------------------------------------------
    pub async fn insert_result(&self, r: &GameResult) -> Result<()> {
        self.db
            .collection::<GameResult>("game_results")
            .insert_one(r, None)
            .await?;
        Ok(())
    }

    // ----- leaderboard -----------------------------------------------------

    pub async fn insert_leaderboard_entry(&self, e: &LeaderboardEntry) -> Result<()> {
        self.db
            .collection::<LeaderboardEntry>("leaderboard")
            .insert_one(e, None)
            .await?;
        Ok(())
    }

    /// Whether a leaderboard entry already exists for the given session.
    /// Used to keep finalization idempotent (one row per completed session).
    pub async fn has_leaderboard_entry(&self, session_id: ObjectId) -> Result<bool> {
        let count = self
            .db
            .collection::<LeaderboardEntry>("leaderboard")
            .count_documents(doc! { "sessionId": session_id }, None)
            .await?;
        Ok(count > 0)
    }

    /// Insert or replace the leaderboard row for a session (keyed by
    /// `sessionId`). Lets us repair/refresh an existing entry in place — e.g.
    /// after recomputing a completed session's true final equity — instead of
    /// creating duplicate rows.
    pub async fn upsert_leaderboard_entry(&self, e: &LeaderboardEntry) -> Result<()> {
        let session_id = match e.session_id {
            Some(sid) => sid,
            None => {
                // No session id → nothing to key on; just insert.
                self.insert_leaderboard_entry(e).await?;
                return Ok(());
            }
        };
        self.db
            .collection::<LeaderboardEntry>("leaderboard")
            .update_one(
                doc! { "sessionId": session_id },
                doc! {
                    "$set": {
                        "userId": e.user_id,
                        "username": e.username.clone(),
                        "sessionId": e.session_id,
                        "startingCash": e.starting_cash,
                        "finalBalance": e.final_balance,
                        "pnl": e.pnl,
                        "pnlPct": e.pnl_pct,
                        "daysPlayed": e.days_played,
                        "maxDrawdown": e.max_drawdown,
                        "mode": e.mode.clone(),
                        "completedAt": mongodb::bson::DateTime::from_chrono(e.completed_at),
                    }
                },
                mongodb::options::UpdateOptions::builder().upsert(true).build(),
            )
            .await?;
        Ok(())
    }

    /// Top entries ordered by total P&L (dollars) descending, then by return
    /// percentage as a tiebreaker.
    pub async fn leaderboard_top(&self, limit: i64) -> Result<Vec<LeaderboardEntry>> {
        use mongodb::options::FindOptions;
        let opts = FindOptions::builder()
            .sort(doc! { "pnl": -1, "pnlPct": -1, "finalBalance": -1 })
            .limit(limit.max(1))
            .build();
        let cursor = self
            .db
            .collection::<LeaderboardEntry>("leaderboard")
            .find(doc! {}, opts)
            .await?;
        Ok(cursor.try_collect().await?)
    }

    // ----- user reset ------------------------------------------------------

    /// Delete every game record belonging to a user: all their sessions plus the
    /// positions / orders / trades / pnl that hang off those sessions, and their
    /// game results. The `users` document itself is preserved so the player can
    /// log back in with a clean slate. Global market data (prices, companies,
    /// sectors) is never touched.
    pub async fn delete_user_game_data(&self, user_id: ObjectId) -> Result<()> {
        // 1. Gather this user's session ids.
        let cursor = self
            .db
            .collection::<GameSession>("game_sessions")
            .find(doc! { "userId": user_id }, None)
            .await?;
        let sessions: Vec<GameSession> = cursor.try_collect().await?;
        let session_ids: Vec<ObjectId> = sessions.into_iter().map(|s| s.id).collect();

        // 2. Delete session-scoped child records.
        if !session_ids.is_empty() {
            let id_filter = doc! { "sessionId": { "$in": session_ids.clone() } };
            self.db
                .collection::<Position>("positions")
                .delete_many(id_filter.clone(), None)
                .await?;
            self.db
                .collection::<Order>("orders")
                .delete_many(id_filter.clone(), None)
                .await?;
            self.db
                .collection::<Trade>("trades")
                .delete_many(id_filter.clone(), None)
                .await?;
            self.db
                .collection::<PnlSnapshot>("pnl")
                .delete_many(id_filter, None)
                .await?;
            // Also clear any computer-opponent ledgers tied to these sessions.
            self.delete_ai_data(&session_ids).await?;
        }
        // 3. Delete the sessions and the results.
        self.db
            .collection::<GameSession>("game_sessions")
            .delete_many(doc! { "userId": user_id }, None)
            .await?;
        self.db
            .collection::<GameResult>("game_results")
            .delete_many(doc! { "userId": user_id }, None)
            .await?;
        // Also drop this user's leaderboard entries (a "Start Over" should not
        // leave stale all-time records behind).
        self.db
            .collection::<LeaderboardEntry>("leaderboard")
            .delete_many(doc! { "userId": user_id }, None)
            .await?;

        Ok(())
    }
}
