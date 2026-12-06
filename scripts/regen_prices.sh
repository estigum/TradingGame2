#!/usr/bin/env bash
# regen_prices.sh
# Clears only the prices collection, regenerates price_history.json with
# dates ending today, and reloads it. Leaves all other collections untouched.
# Usage: ./regen_prices.sh
set -euo pipefail

MONGO_URI="mongodb://localhost:27017"
DB="TradingGame"
DATA_DIR="${HOME}/scripts"
GEN_JS="${DATA_DIR}/generate_price_history.js"
OUT_JSON="${DATA_DIR}/price_history.json"

# sanity checks
[[ -f "${GEN_JS}" ]]  || { echo "ERROR: missing ${GEN_JS}" >&2; exit 1; }
[[ -f "${DATA_DIR}/companies.json" ]] || { echo "ERROR: missing companies.json" >&2; exit 1; }

echo "==> Clearing prices collection"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');
  db.prices.deleteMany({});
  print('prices after clear: ' + db.prices.countDocuments());
"

echo "==> Regenerating history with dates ending today"
# generate_price_history.js reads ./companies.json from CWD, so cd into DATA_DIR
( cd "${DATA_DIR}" && node generate_price_history.js > "${OUT_JSON}" )
echo "    wrote $(grep -c '"instrumentId"' "${OUT_JSON}") documents to ${OUT_JSON}"

echo "==> Reloading prices"
mongoimport --uri "${MONGO_URI}" --db "${DB}" --collection prices \
  --file "${OUT_JSON}" --jsonArray

echo "==> Verifying"
mongosh "${MONGO_URI}" --quiet --eval "
  const db = db.getSiblingDB('${DB}');
  print('prices: ' + db.prices.countDocuments());
  const first = db.prices.find().sort({timestamp:1}).limit(1).toArray()[0];
  const last  = db.prices.find().sort({timestamp:-1}).limit(1).toArray()[0];
  print('first bar: ' + (first ? first.timestamp : 'none'));
  print('last bar:  ' + (last  ? last.timestamp : 'none'));
"

echo "==> Done"
