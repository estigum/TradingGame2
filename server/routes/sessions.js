// routes/sessions.js
const express = require("express");
const { ObjectId } = require("mongodb");
const { getDb } = require("../db");

const router = express.Router();

const DEFAULT_STARTING_CASH = 100000;
const MAX_DAY = 119; // last game_day in the price history

// helper: resolve :id to ObjectId, 400 if malformed
function toOid(id, res) {
  if (!ObjectId.isValid(id)) {
    res.status(400).json({ error: "invalid session id" });
    return null;
  }
  return new ObjectId(id);
}

// POST /sessions/start  { userId?, username?, startingCash? }
// Creates a new active session at currentDay 0.
router.post("/start", async (req, res) => {
  try {
    const db = getDb();
    const { userId, username, startingCash } = req.body || {};

    let user;
    if (userId) {
      if (!ObjectId.isValid(userId)) return res.status(400).json({ error: "invalid userId" });
      user = await db.collection("users").findOne({ _id: new ObjectId(userId) });
    } else if (username) {
      user = await db.collection("users").findOne({ username });
    }
    if (!user) return res.status(404).json({ error: "user not found" });

    const cash = Number.isFinite(startingCash) ? startingCash : DEFAULT_STARTING_CASH;

    const doc = {
      userId: user._id,
      username: user.username,
      startingCash: cash,
      cash: cash,
      currentDay: 0,
      status: "active",
      createdAt: new Date(),
      endedAt: null,
    };
    const result = await db.collection("game_sessions").insertOne(doc);
    res.status(201).json({ ...doc, _id: result.insertedId });
  } catch (err) {
    console.error(err);
    res.status(500).json({ error: err.message });
  }
});

// GET /sessions/:id
// Returns the session document.
router.get("/:id", async (req, res) => {
  try {
    const oid = toOid(req.params.id, res);
    if (!oid) return;
    const db = getDb();
    const s = await db.collection("game_sessions").findOne({ _id: oid });
    if (!s) return res.status(404).json({ error: "session not found" });
    res.json(s);
  } catch (err) {
    console.error(err);
    res.status(500).json({ error: err.message });
  }
});

// GET /sessions/:id/market
// Returns every equity's bar for the session's current day.
router.get("/:id/market", async (req, res) => {
  try {
    const oid = toOid(req.params.id, res);
    if (!oid) return;
    const db = getDb();
    const s = await db.collection("game_sessions").findOne({ _id: oid });
    if (!s) return res.status(404).json({ error: "session not found" });

    const bars = await db
      .collection("prices")
      .find(
        { instrumentType: "equity", game_day: s.currentDay },
        { projection: { _id: 0, instrumentId: 1, game_day: 1, timestamp: 1, price: 1, bid: 1, ask: 1, volume: 1, meta: 1 } }
      )
      .toArray();

    res.json({ sessionId: s._id, currentDay: s.currentDay, bars });
  } catch (err) {
    console.error(err);
    res.status(500).json({ error: err.message });
  }
});

// GET /sessions/:id/history/:instrumentId
// Returns the visible history (game_day <= currentDay) for one instrument.
router.get("/:id/history/:instrumentId", async (req, res) => {
  try {
    const oid = toOid(req.params.id, res);
    if (!oid) return;
    const db = getDb();
    const s = await db.collection("game_sessions").findOne({ _id: oid });
    if (!s) return res.status(404).json({ error: "session not found" });

    const bars = await db
      .collection("prices")
      .find(
        { instrumentType: "equity", instrumentId: req.params.instrumentId, game_day: { $lte: s.currentDay } },
        { projection: { _id: 0, instrumentId: 1, game_day: 1, timestamp: 1, price: 1, bid: 1, ask: 1, volume: 1 } }
      )
      .sort({ game_day: 1 })
      .toArray();

    res.json({ sessionId: s._id, instrumentId: req.params.instrumentId, currentDay: s.currentDay, bars });
  } catch (err) {
    console.error(err);
    res.status(500).json({ error: err.message });
  }
});

// POST /sessions/:id/advance
// Advances currentDay by 1 (stops at MAX_DAY). Returns the new day + market snapshot.
router.post("/:id/advance", async (req, res) => {
  try {
    const oid = toOid(req.params.id, res);
    if (!oid) return;
    const db = getDb();
    const s = await db.collection("game_sessions").findOne({ _id: oid });
    if (!s) return res.status(404).json({ error: "session not found" });
    if (s.status !== "active") return res.status(409).json({ error: "session is not active" });
    if (s.currentDay >= MAX_DAY) {
      return res.status(409).json({ error: "reached last game day", currentDay: s.currentDay });
    }

    const nextDay = s.currentDay + 1;
    // TODO(step 3): fire events scheduled for nextDay and apply overrides here.

    await db.collection("game_sessions").updateOne(
      { _id: oid },
      { $set: { currentDay: nextDay } }
    );

    const bars = await db
      .collection("prices")
      .find(
        { instrumentType: "equity", game_day: nextDay },
        { projection: { _id: 0, instrumentId: 1, game_day: 1, timestamp: 1, price: 1, bid: 1, ask: 1, volume: 1, meta: 1 } }
      )
      .toArray();

    res.json({ sessionId: oid, currentDay: nextDay, bars });
  } catch (err) {
    console.error(err);
    res.status(500).json({ error: err.message });
  }
});

module.exports = { router, MAX_DAY };
