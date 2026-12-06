// generate_companies.js
// Generates a synthetic company universe as JSON.
// Usage: node generate_companies.js > companies.json

// ---- seeded RNG (mulberry32) for reproducibility ----
function mulberry32(seed) {
  return function () {
    seed |= 0; seed = (seed + 0x6D2B79F5) | 0;
    let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rand = mulberry32(20261122);
const pick = (arr) => arr[Math.floor(rand() * arr.length)];
const between = (lo, hi) => lo + rand() * (hi - lo);
const roundTo = (n, step) => Math.round(n / step) * step;

// ---- name pools per sector ----
const SECTORS = {
  technology: {
    prefixes: ["Cortexa", "Lumen", "Nimbus", "Vertex", "Axiom", "Quanta", "Helix", "Orbital", "Cipher", "Nexa", "Photon", "Stratos"],
    suffixes: ["Systems", "Analytics", "Labs", "Technologies", "Semiconductor", "Networks", "Cloud", "Dynamics"],
    beta: [1.1, 1.6], volume: [1e6, 8e6], cap: [2e9, 3e11],
    profile: "High-growth technology firm; sensitive to rate expectations and product cycles.",
  },
  consumer_discretionary: {
    prefixes: ["Northwind", "Halcyon", "Verdant", "Summit", "Beacon", "Copperline", "Brightside", "Harbor"],
    suffixes: ["Retail", "Foods", "Beverages", "Apparel", "Motors", "Leisure", "Brands", "Outfitters"],
    beta: [0.9, 1.4], volume: [8e5, 5e6], cap: [5e8, 8e10],
    profile: "Consumer-facing business; earnings swing with discretionary spending.",
  },
  consumer_staples: {
    prefixes: ["Evergreen", "Stonefield", "Pureline", "Harvest", "Meadow", "Clearspring", "Provision"],
    suffixes: ["Foods", "Grocers", "Products", "Brands", "Dairy", "Household"],
    beta: [0.5, 0.85], volume: [5e5, 3e6], cap: [2e9, 1.5e11],
    profile: "Defensive staples maker; low beta, steady demand across cycles.",
  },
  industrials: {
    prefixes: ["Ironside", "Atlas", "Forgeline", "Granite", "Keystone", "Steelworks", "Bastion"],
    suffixes: ["Manufacturing", "Materials", "Industrial", "Fabrication", "Heavy", "Machinery"],
    beta: [0.95, 1.3], volume: [4e5, 3e6], cap: [1e9, 6e10],
    profile: "Cyclical industrial; tied to capex and commodity input costs.",
  },
  energy: {
    prefixes: ["Petrova", "Cinder", "Basin", "Terra", "Blackridge", "Ember", "Strata"],
    suffixes: ["Energy", "Resources", "Petroleum", "Drilling", "Midstream", "Exploration"],
    beta: [1.0, 1.5], volume: [1e6, 7e6], cap: [8e8, 1.2e11],
    profile: "Energy producer; strongly correlated to crude prices and geopolitics.",
  },
  financials: {
    prefixes: ["Meridian", "Stonebridge", "Alder", "Crestline", "Vantage", "Ironwood", "Pinnacle"],
    suffixes: ["Capital", "Bank", "Financial", "Holdings", "Partners", "Insurance"],
    beta: [1.0, 1.4], volume: [1e6, 6e6], cap: [1e9, 1.5e11],
    profile: "Financial institution; sensitive to rates, credit conditions, and regulation.",
  },
  healthcare: {
    prefixes: ["Biovera", "Cura", "Helix", "Aegis", "Vitalis", "MediCore", "Genova"],
    suffixes: ["Pharma", "Biosciences", "Health", "Therapeutics", "Diagnostics", "Medical"],
    beta: [0.7, 1.2], volume: [5e5, 4e6], cap: [5e8, 2e11],
    profile: "Healthcare / biotech; binary risk around trials and approvals.",
  },
  utilities: {
    prefixes: ["Gridline", "Voltara", "Bluepeak", "Current", "Meridian", "Sunvale"],
    suffixes: ["Utilities", "Power", "Electric", "Energy Group", "Grid"],
    beta: [0.35, 0.7], volume: [3e5, 2e6], cap: [2e9, 8e10],
    profile: "Regulated utility; bond-proxy, low beta, rate-sensitive.",
  },
};

// ---- ticker generation: first letters of name parts ----
const used = new Set();
function makeTicker(name) {
  const words = name.replace(/[^A-Za-z ]/g, "").split(" ").filter(Boolean);
  let base = words.map(w => w[0]).join("").toUpperCase();
  if (base.length < 3) base = (base + "X".repeat(4)).slice(0, 4);
  base = base.slice(0, 4);
  let t = base, i = 0;
  while (used.has(t)) {
    t = (base.slice(0, 3) + String.fromCharCode(65 + (i % 26))).slice(0, 4);
    i++;
  }
  used.add(t);
  return t;
}

function makeName(sectorKey) {
  const s = SECTORS[sectorKey];
  let name, tries = 0;
  do {
    name = `${pick(s.prefixes)} ${pick(s.suffixes)}`;
    tries++;
  } while (used.has(name) && tries < 50);
  used.add(name);
  return name;
}

// ---- distribution of companies across sectors ----
const DISTRIBUTION = {
  technology: 18,
  consumer_discretionary: 14,
  consumer_staples: 10,
  industrials: 14,
  energy: 10,
  financials: 14,
  healthcare: 12,
  utilities: 8,
};

const companies = [];
for (const [sector, count] of Object.entries(DISTRIBUTION)) {
  const cfg = SECTORS[sector];
  for (let i = 0; i < count; i++) {
    const name = makeName(sector);
    const ticker = makeTicker(name);
    // size tier: small/mid/large, weighted
    const r = rand();
    const tier = r < 0.35 ? "small" : r < 0.75 ? "mid" : "large";
    const tierCap = { small: 0.02, mid: 0.2, large: 1.0 }[tier];
    const cap = roundTo(between(cfg.cap[0], cfg.cap[1]) * tierCap + cfg.cap[0], 1e7);
    const volume = roundTo(between(cfg.volume[0], cfg.volume[1]) * tierCap + cfg.volume[0], 1e4);
    const beta = Number(between(cfg.beta[0], cfg.beta[1]).toFixed(2));
    companies.push({
      ticker,
      name,
      sector,
      size_tier: tier,
      profile: cfg.profile,
      beta,
      avg_volume: volume,
      market_cap: cap,
    });
  }
}

// sort by market cap desc for a tidy file
companies.sort((a, b) => b.market_cap - a.market_cap);

// print pretty JSON
console.log(JSON.stringify(companies, null, 2));
