#!/usr/bin/env bash
# seed_leaderboard.sh
# Creates the `leaderboard` collection + indexes (idempotent) and inserts a few
# sample completed-session entries so the all-time list is populated.
#
# Use this if you already have a database and do NOT want to run the full
# rebuild_db.sh (which drops everything). rebuild_db.sh already creates and
# seeds this collection itself, so you do NOT need to run this after a rebuild.
#
# To wipe existing sample data first, set RESET=1:
#   RESET=1 ./seed_leaderboard.sh
#
# Usage: ./seed_leaderboard.sh
set -euo pipefail

MONGO_URI="${MONGO_URI:-mongodb://localhost:27017}"
DB="${DB:-TradingGame}"
RESET="${RESET:-0}"

echo "==> Ensuring leaderboard collection + indexes in ${DB}"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');
  try { db.createCollection('leaderboard'); } catch (e) { /* already exists */ }
  db.leaderboard.createIndex({ pnl: -1, pnlPct: -1, finalBalance: -1 });
  db.leaderboard.createIndex({ userId: 1 });
  db.leaderboard.createIndex({ completedAt: -1 });
  print('leaderboard indexes ready');
"

if [[ "${RESET}" == "1" ]]; then
  echo "==> RESET=1: deleting existing leaderboard documents"
  mongosh "${MONGO_URI}" --quiet --eval "
    const db = db.getSiblingDB('${DB}');
    const r = db.leaderboard.deleteMany({});
    print('deleted ' + r.deletedCount + ' leaderboard docs');
  "
fi

echo "==> Seeding sample leaderboard entries"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');

  const seed = [
    { username: 'dummy_user', start: 100000, end: 117500, dd: 0.08, mode: 'manual' },
    { username: 'dummy_user', start: 100000, end: 96800,  dd: 0.21, mode: 'auto'   },
    { username: 'alice',      start: 100000, end: 134200, dd: 0.05, mode: 'manual' },
    { username: 'bob',        start: 100000, end: 88250,  dd: 0.35, mode: 'auto'   },
    { username: 'carol',      start: 100000, end: 121000, dd: 0.12, mode: 'manual' },
    { username: 'dave',       start: 100000, end: 100400, dd: 0.03, mode: 'auto'   }
  ];

  let n = 0;
  seed.forEach((d, i) => {
    const p = d.end - d.start;
    db.leaderboard.insertOne({
      userId: null,
      username: d.username,
      sessionId: null,
      startingCash: d.start,
      finalBalance: d.end,
      pnl: p,
      pnlPct: d.start ? p / d.start : 0,
      daysPlayed: 40,
      maxDrawdown: d.dd,
      mode: d.mode,
      completedAt: new Date(Date.now() - i * 86400000)
    });
    n++;
  });
  print('inserted ' + n + ' sample leaderboard entries');
  print('total leaderboard docs: ' + db.leaderboard.countDocuments());
"
echo "==> Done"
