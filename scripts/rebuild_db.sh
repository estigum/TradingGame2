#!/usr/bin/env bash
# rebuild_db.sh
# Drops TradingGame, recreates collections + indexes, loads JSON files,
# seeds dummy user, game_result, game_session, sample order, trade, and pnl.
# Usage: ./rebuild_db.sh
set -euo pipefail

MONGO_URI="mongodb://localhost:27017"
DB="TradingGame"
DATA_DIR="${HOME}/scripts"
SEED_TICKER="SSXX"

# sanity: files must exist
for f in sectors.json companies.json price_history.json; do
  if [[ ! -f "${DATA_DIR}/${f}" ]]; then
    echo "ERROR: missing ${DATA_DIR}/${f}" >&2
    exit 1
  fi
done

echo "==> Dropping database ${DB}"
mongosh "${MONGO_URI}" --quiet --eval "db.getSiblingDB('${DB}').dropDatabase()"

echo "==> Creating collections"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');
  db.createCollection('users');
  db.createCollection('game_results');
  db.createCollection('game_sessions');
  db.createCollection('leaderboard');
  db.createCollection('positions');
  db.createCollection('orders');
  db.createCollection('trades');
  db.createCollection('pnl');
  db.createCollection('companies');
  db.createCollection('sectors');
  db.createCollection('prices');
  print('collections: ' + db.getCollectionNames().sort().join(', '));
"

echo "==> Creating indexes"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');

  // users
  db.users.createIndex({ username: 1 }, { unique: true });

  // game_results
  db.game_results.createIndex({ userId: 1, loginTime: -1 });
  db.game_results.createIndex({ loginTime: -1 });

  // game_sessions
  db.game_sessions.createIndex({ userId: 1, createdAt: -1 });
  db.game_sessions.createIndex({ status: 1, currentDay: 1 });

  // leaderboard (all-time list of completed sessions, ranked by P&L)
  db.leaderboard.createIndex({ pnl: -1, pnlPct: -1, finalBalance: -1 });
  db.leaderboard.createIndex({ userId: 1 });
  db.leaderboard.createIndex({ completedAt: -1 });

  // positions (one doc per session+instrument)
  db.positions.createIndex({ sessionId: 1, instrumentId: 1 }, { unique: true });

  // orders (pending/working orders)
  db.orders.createIndex({ sessionId: 1, gameDay: 1 });
  db.orders.createIndex({ sessionId: 1, instrumentId: 1, gameDay: 1 });
  db.orders.createIndex({ sessionId: 1, status: 1 });

  // trades (filled buy/sell history the user sees)
  db.trades.createIndex({ sessionId: 1, gameDay: -1 });
  db.trades.createIndex({ sessionId: 1, instrumentId: 1, gameDay: -1 });

  // pnl (per-day mark-to-market snapshot per session)
  db.pnl.createIndex({ sessionId: 1, gameDay: -1 }, { unique: true });
  db.pnl.createIndex({ userId: 1, gameDay: -1 });

  // companies
  db.companies.createIndex({ ticker: 1 }, { unique: true });
  db.companies.createIndex({ sector: 1 });

  // sectors
  db.sectors.createIndex({ sectorId: 1 }, { unique: true });
  db.sectors.createIndex({ name: 1 });

  // prices
  db.prices.createIndex({ instrumentType: 1, instrumentId: 1, timestamp: 1 });
  db.prices.createIndex({ instrumentId: 1, game_day: 1 });
  db.prices.createIndex({ instrumentType: 1, game_day: 1 });

  print('indexes created');
"

echo "==> Loading sectors"
mongoimport --uri "${MONGO_URI}" --db "${DB}" --collection sectors \
  --file "${DATA_DIR}/sectors.json" --jsonArray

echo "==> Loading companies"
mongoimport --uri "${MONGO_URI}" --db "${DB}" --collection companies \
  --file "${DATA_DIR}/companies.json" --jsonArray

echo "==> Loading price history"
mongoimport --uri "${MONGO_URI}" --db "${DB}" --collection prices \
  --file "${DATA_DIR}/price_history.json" --jsonArray

echo "==> Seeding dummy user, session, order, trade, and pnl"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');
  const TICKER = '${SEED_TICKER}';

  function round2(n) { return Math.round(n * 100) / 100; }

  // ---- dummy user ----
  const u = db.users.insertOne({
    username: 'dummy_user',
    password: 'hashed_password_placeholder',
    firstName: 'Dummy',
    lastName: 'User',
    country: 'US',
    createdAt: new Date()
  });
  const userId = u.insertedId;

  // ---- sample finished-game record ----
  db.game_results.insertOne({
    userId: userId,
    username: 'dummy_user',
    loginTime: new Date(),
    finalBalance: 10500.00,
    pnl: 500.00
  });

  // ---- active game session ----
  // startDay = 0; daysPerSession = 40 -> plays days 0..39, then auto-completes.
  const startingCash = 100000.00;
  const startDay = 0;
  const daysPerSession = 40;

  const s = db.game_sessions.insertOne({
    userId: userId,
    username: 'dummy_user',
    startingCash: startingCash,
    cash: startingCash,
    startDay: startDay,
    daysPerSession: daysPerSession,
    currentDay: startDay,
    status: 'active',
    createdAt: new Date(),
    endedAt: null
  });
  const sessionId = s.insertedId;

  // ---- seed instrument bar (day 0) ----
  const bar = db.prices.findOne({ instrumentId: TICKER, game_day: startDay });
  if (!bar) throw new Error(TICKER + ' day-' + startDay + ' bar not found; ensure ' + TICKER + ' is in companies.json / price_history.json');

  // ---- sample order (a working limit buy below market) ----
  const qty = 100;
  const fillPrice = bar.ask;
  const limitPrice = round2(bar.bid * 0.98);

  db.orders.insertOne({
    sessionId: sessionId,
    userId: userId,
    instrumentType: 'equity',
    instrumentId: TICKER,
    side: 'buy',
    type: 'limit',
    quantity: qty,
    limitPrice: limitPrice,
    status: 'open',
    filledQuantity: 0,
    avgFillPrice: null,
    gameDay: startDay,
    createdAt: new Date(),
    updatedAt: new Date()
  });

  // ---- sample trade (a filled buy at day 0) ----
  const notional = qty * fillPrice;

  db.trades.insertOne({
    sessionId: sessionId,
    userId: userId,
    orderId: null,
    instrumentType: 'equity',
    instrumentId: TICKER,
    side: 'buy',
    quantity: qty,
    price: fillPrice,
    notional: notional,
    fees: 0,
    gameDay: startDay,
    timestamp: bar.timestamp,
    createdAt: new Date()
  });

  // ---- sample pnl snapshot at day 0 ----
  const day0Price = bar.price;
  const positionValue = qty * day0Price;
  const equity = (startingCash - notional) + positionValue;
  const pnl = equity - startingCash;

  db.pnl.insertOne({
    sessionId: sessionId,
    userId: userId,
    gameDay: startDay,
    cash: startingCash - notional,
    positionValue: positionValue,
    equity: equity,
    pnl: pnl,
    pnlPct: startingCash ? pnl / startingCash : 0,
    createdAt: new Date()
  });

  print('dummy user:   ' + userId);
  print('session:      ' + sessionId + ' (start day ' + startDay + ', ' + daysPerSession + ' days)');
  print('order:        limit buy 100 ' + TICKER + ' @ ' + limitPrice + ' (open)');
  print('trade:        buy 100 ' + TICKER + ' @ ' + fillPrice);
  print('pnl snapshot: equity ' + equity + ', pnl ' + pnl);

  // ---- seed some all-time leaderboard entries (sample completed sessions) ----
  const seedLeaders = [
    { username: 'dummy_user', start: 100000, end: 117500 },
    { username: 'dummy_user', start: 100000, end: 96800 },
    { username: 'alice',      start: 100000, end: 134200 },
    { username: 'bob',        start: 100000, end: 88250 },
    { username: 'carol',      start: 100000, end: 121000 },
    { username: 'dave',       start: 100000, end: 100400 },
  ];
  seedLeaders.forEach((d, i) => {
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
      maxDrawdown: [0.08, 0.21, 0.05, 0.35, 0.12, 0.03][i],
      mode: (i % 2 === 0) ? 'manual' : 'auto',
      completedAt: new Date(Date.now() - i * 86400000)
    });
  });
  print('leaderboard:  seeded ' + seedLeaders.length + ' sample entries');
"

echo "==> Verifying counts"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');
  ['users','game_results','game_sessions','positions','orders','trades','pnl','companies','sectors','prices'].forEach(c => {
    print(c + ': ' + db.getCollection(c).countDocuments());
  });
"

echo "==> Done"
