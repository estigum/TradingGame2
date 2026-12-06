const fs = require("fs");

// ---- seeded RNG ----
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

// standard normal via Box-Muller
function gauss() {
  let u = 0, v = 0;
  while (u === 0) u = rand();
  while (v === 0) v = rand();
  return Math.sqrt(-2 * Math.log(u)) * Math.cos(2 * Math.PI * v);
}

// ---- config ----
const DAYS = 120;                       // trading days of history
const END = new Date("2026-11-22T00:00:00Z");
const START = new Date(END);
START.setUTCDate(START.getUTCDate() - DAYS);

const SHARES = { small: 20e6, mid: 120e6, large: 900e6 };

// per-sector daily factor vol and correlation to market
const SECTOR = {
  technology:            { vol: 0.020, mktCorr: 1.05 },
  consumer_discretionary:{ vol: 0.016, mktCorr: 0.95 },
  consumer_staples:      { vol: 0.009, mktCorr: 0.60 },
  industrials:           { vol: 0.014, mktCorr: 0.90 },
  energy:                { vol: 0.018, mktCorr: 0.75 },
  financials:            { vol: 0.015, mktCorr: 1.00 },
  healthcare:            { vol: 0.013, mktCorr: 0.65 },
  utilities:             { vol: 0.008, mktCorr: 0.45 },
};
const MARKET_VOL = 0.010;   // common market factor daily vol
const JUMP_PROB = 0.01;     // 1% daily chance of a gap
const JUMP_MEAN = 0.0;
const JUMP_STD = 0.04;      // ~4% typical gap

// ---- load companies ----
const companies = JSON.parse(fs.readFileSync("./companies.json", "utf8"));

const out = [];

for (const c of companies) {
  const shares = SHARES[c.size_tier] || 100e6;
  let price = roundTo((c.market_cap / shares) * between(0.9, 1.1), 0.01);
  if (price < 0.5) price = roundTo(between(0.5, 5), 0.01);

  const sec = SECTOR[c.sector] || { vol: 0.015, mktCorr: 0.9 };
  const beta = c.beta;

  const d = new Date(START);
  for (let i = 0; i < DAYS; i++) {
    // build today's return from market + sector + idiosyncratic
    const marketShock = gauss() * MARKET_VOL;
    const sectorShock = gauss() * sec.vol;
    const idio = gauss() * sec.vol * 0.6;

    let ret =
      beta * marketShock +                    // market-driven part
      sec.mktCorr * sectorShock +             // sector co-movement
      idio;                                   // stock-specific noise

    // occasional jump
    if (rand() < JUMP_PROB) {
      ret += JUMP_MEAN + gauss() * JUMP_STD;
    }

    price = price * (1 + ret);
    if (price < 0.5) price = 0.5;             // floor to avoid zero/neg

    // spread scales with volatility/size
    const spreadBps = c.size_tier === "small" ? between(5, 15)
                    : c.size_tier === "mid"   ? between(3, 8)
                    : between(1, 4);
    const half = price * (spreadBps / 10000) / 2;
    const bid = roundTo(price - half, 0.01);
    const ask = roundTo(price + half, 0.01);
    const volume = Math.round(c.avg_volume * between(0.6, 1.4));

    out.push({
      instrumentType: "equity",
      instrumentId: c.ticker,
      game_day: i,                          // <-- add this (0..119)
      timestamp: { "$date": new Date(d).toISOString() },
      price: roundTo(price, 0.01),
      bid,
      ask,
      volume,
      meta: { sector: c.sector, size_tier: c.size_tier },
    });

    d.setUTCDate(d.getUTCDate() + 1);
  }
}

console.log(JSON.stringify(out, null, 2));
