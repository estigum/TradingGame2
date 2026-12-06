// generate_prices.js
// Usage: node generate_prices.js > prices.json

const fs = require("fs");

// ---- seeded RNG (same seed style as companies generator) ----
function mulberry32(seed) {
  return function () {
    seed |= 0; seed = (seed + 0x6D2B79F5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rand = mulberry32(20261122);
const between = (lo, hi) => lo + rand() * (hi - lo);
const roundTo = (n, step) => Math.round(n / step) * step;

// ---- load companies ----
const companies = JSON.parse(fs.readFileSync("./companies.json", "utf8"));

// Assumed shares outstanding so price is plausible for the cap.
// Small/mid/large caps get different share counts.
const SHARES = { small: 20e6, mid: 120e6, large: 900e6 };

const start = new Date("2026-11-22T00:00:00Z");
const prices = [];

for (const c of companies) {
  const shares = SHARES[c.size_tier] || 100e6;
  // price ~ marketCap / shares, with a little noise
  let price = (c.market_cap / shares) * between(0.9, 1.1);
  price = roundTo(price, 0.01);
  if (price < 0.5) price = roundTo(between(0.5, 5), 0.01); // avoid sub-penny

  const spreadBps = between(1, 8); // 1–8 bps
  const half = price * (spreadBps / 10000) / 2;
  const bid = roundTo(price - half, 0.01);
  const ask = roundTo(price + half, 0.01);

  // day-0 volume ~ avg_volume with noise
  const volume = Math.round(c.avg_volume * between(0.6, 1.4));

  prices.push({
    instrumentType: "equity",
    instrumentId: c.ticker,
    game_day: 0,
    timestamp: start,
    price,
    bid,
    ask,
    volume,
    meta: { sector: c.sector, size_tier: c.size_tier },
  });
}

console.log(JSON.stringify(prices, null, 2));
