/* ============================================================
   The Trading Game — browser client
   Talks to the Rust server over one WebSocket. The client only
   asks "what is true right now?" and "please do this".
   ============================================================ */

const state = {
  ws: null,
  user: null,
  session: null,          // SessionState
  market: [],             // MarketRow[]
  portfolio: null,        // PortfolioState
  opponent: null,         // OpponentState (computer player) or null
  selected: null,         // instrument_id
  history: [],            // HistoryBar[] for selected
  side: "buy",
  orderType: "market",
  connected: false,
  newMode: "manual",      // pending New Session mode
  pollTimer: null,        // interval id for auto-mode polling
  countdownTimer: null,   // interval id for the per-second countdown
  autoDeadline: null,     // ms timestamp of next auto-advance (client estimate)
  sortKey: "instrument_id", // column the market grid is sorted by
  sortDir: 1,             // 1 = ascending, -1 = descending
};

const $ = (id) => document.getElementById(id);
const fmtMoney = (n) =>
  (n < 0 ? "-$" : "$") +
  Math.abs(n).toLocaleString("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2 });
const fmtPct = (n) => (n * 100).toFixed(2) + "%";
const fmtNum = (n) => n.toLocaleString("en-US", { maximumFractionDigits: 2 });
const cls = (n) => (n > 0 ? "up" : n < 0 ? "down" : "flat");

// Maintenance margin for shorts — keep in sync with the server's
// MAINTENANCE_MARGIN (0.30) in src/models.rs.
const MARGIN_REQ_PCT = 0.30;

// Parse a quantity the user typed, allowing shorthand suffixes:
//   10k / 10K -> 10000, 1.5m -> 1500000, 2b -> 2000000000.
// Plain numbers (including decimals) pass through. Returns NaN if invalid.
function parseQty(raw) {
  const s = String(raw).trim().toLowerCase().replace(/[,_\s]/g, "");
  if (!s) return NaN;
  const m = s.match(/^([0-9]*\.?[0-9]+)([kmb])?$/);
  if (!m) return Number(s); // let Number() decide; NaN if garbage
  const n = parseFloat(m[1]);
  const mult = m[2] === "k" ? 1e3 : m[2] === "m" ? 1e6 : m[2] === "b" ? 1e9 : 1;
  return n * mult;
}

/* ---------------- WebSocket plumbing ---------------- */

function connect() {
  const proto = location.protocol === "https:" ? "wss" : "ws";
  const ws = new WebSocket(`${proto}://${location.host}/ws`);
  state.ws = ws;

  ws.onopen = () => { state.connected = true; };
  ws.onclose = () => {
    state.connected = false;
    // simple reconnect loop
    setTimeout(connect, 1500);
  };
  ws.onerror = () => { };
  ws.onmessage = (ev) => {
    let msg;
    try { msg = JSON.parse(ev.data); } catch { return; }
    handleMessage(msg);
  };
}

function send(type, payload = {}) {
  if (!state.ws || state.ws.readyState !== WebSocket.OPEN) return;
  state.ws.send(JSON.stringify({ type, payload }));
}

/* ---------------- Message router ---------------- */

function handleMessage(msg) {
  const d = msg.data || {};
  switch (msg.type) {
    case "Welcome":
      // If already logged in (e.g. reconnect), re-auth silently.
      if (state.user) login(state.user.username, "");
      break;

    case "LoginOk":
      state.user = { id: d.user_id, username: d.username, display: d.display_name };
      enterApp(d);
      break;

    case "SessionStarted":
    case "Snapshot":
      applySnapshot(d);
      break;

    case "History":
      state.history = d.bars || [];
      drawPriceChart();
      break;

    case "OrderResult":
      applySnapshot({ session: d.session, market: d.market, portfolio: d.portfolio, opponent: d.opponent });
      showOrderFeedback(d.status, d.message);
      send("orders_and_trades");
      break;

    case "OrdersAndTrades":
      renderOrdersAndTrades(d);
      break;

    case "DayAdvanced":
      applySnapshot({ session: d.session, market: d.market, portfolio: d.portfolio, opponent: d.opponent });
      send("orders_and_trades");
      if (state.selected) requestHistory(state.selected);
      if (d.liquidation) showLiquidation(d.liquidation);
      if (d.completed && d.result) showResult(d.result);
      break;

    case "PnlHistory":
      drawEquityChart(d.points || []);
      break;

    case "Leaderboard":
      renderLeaderboard(d.entries || []);
      break;

    case "ResetDone":
      // All game data wiped — reset local state and start a fresh session.
      state.session = null;
      state.market = [];
      state.portfolio = null;
      state.opponent = null;
      state.selected = null;
      state.history = [];
      $("result-modal").classList.add("hidden");
      alert(d.message || "Your data has been cleared.");
      send("start_session", {});
      break;

    case "Error":
      console.warn("server error:", d.message);
      showOrderFeedback("rejected", d.message);
      break;
  }
}

/* ---------------- Login / session flow ---------------- */

function login(username, password) {
  $("login-error").textContent = "";
  send("login", { username, password });
}

function enterApp(loginData) {
  $("login-screen").classList.add("hidden");
  $("app").classList.remove("hidden");
  $("hdr-name").textContent = loginData.display_name;

  // Resume an active session if there is one, else start a new one.
  const active = (loginData.sessions || []).find((s) => s.status === "active");
  if (active) {
    send("load_session", { session_id: active.session_id });
  } else {
    send("start_session", {});
  }
}

function applySnapshot(d) {
  const prevDay = state.session ? state.session.current_day : null;
  state.session = d.session;
  state.market = d.market || [];
  state.portfolio = d.portfolio;
  state.opponent = d.opponent || null;
  renderHeader();
  renderOpponent();
  renderMargin();
  renderMarket();
  renderAdvance();
  syncAutoPolling();
  updateAutoDeadline();
  if (state.selected) {
    updateDetailFromMarket();
  }
  // If the day changed (e.g. auto-advance noticed via polling), refresh the
  // auxiliary data too.
  const newDay = state.session ? state.session.current_day : null;
  if (prevDay != null && newDay != null && newDay !== prevDay) {
    if (state.selected) requestHistory(state.selected);
    send("orders_and_trades");
  }
}

// Recompute the local deadline used for the smooth countdown from the server's
// last-known "seconds until next advance".
function updateAutoDeadline() {
  const s = state.session;
  if (s && s.mode === "auto" && !s.paused && s.next_advance_in_secs != null) {
    state.autoDeadline = Date.now() + s.next_advance_in_secs * 1000;
  } else {
    state.autoDeadline = null;
  }
}

function openNewSessionModal() {
  const modal = $("new-session-modal");
  modal.classList.remove("hidden");
  setMode("manual");
}
function closeNewSessionModal() {
  $("new-session-modal").classList.add("hidden");
}
function setMode(mode) {
  state.newMode = mode;
  document.querySelectorAll("#mode-seg .seg-btn").forEach((b) =>
    b.classList.toggle("active", b.dataset.mode === mode));
  $("auto-interval-group").classList.toggle("hidden", mode !== "auto");
}
function startSessionFromModal() {
  const mode = state.newMode || "manual";
  const payload = { mode };
  if (mode === "auto") {
    const secs = Math.max(5, Math.round(Number($("auto-interval").value) || 120));
    payload.auto_advance_secs = secs;
  }
  // The "play against computer" checkbox applies to any mode.
  payload.vs_computer = !!($("vs-computer") && $("vs-computer").checked);
  state.lastStartPayload = payload;
  closeNewSessionModal();
  send("start_session", payload);
}

// In auto mode, poll the server periodically so we reflect the server's
// timer-driven day changes, and run a per-second countdown for a smooth UI.
function syncAutoPolling() {
  const s = state.session;
  const isAuto = s && s.mode === "auto" && s.status === "active";
  if (isAuto && !state.pollTimer) {
    state.pollTimer = setInterval(() => send("snapshot"), 3000);
  } else if (!isAuto && state.pollTimer) {
    clearInterval(state.pollTimer);
    state.pollTimer = null;
  }
  // Per-second countdown ticker (only meaningful in auto mode).
  if (isAuto && !state.countdownTimer) {
    state.countdownTimer = setInterval(tickCountdown, 1000);
  } else if (!isAuto && state.countdownTimer) {
    clearInterval(state.countdownTimer);
    state.countdownTimer = null;
  }
}

function tickCountdown() {
  const s = state.session;
  if (!s || s.mode !== "auto" || s.paused || state.autoDeadline == null) return;
  const left = Math.max(0, Math.round((state.autoDeadline - Date.now()) / 1000));
  const btn = $("btn-advance");
  if (btn && s.status === "active" && s.days_remaining > 0) {
    btn.textContent = `Auto · next day in ${left}s`;
  }
  // Keep the bottom info line's live countdown ticking too.
  const info = $("advance-info");
  if (info && s.status === "active" && s.days_remaining > 0) {
    info.textContent = advanceInfoText(s);
  }
}

function setAutoPause(paused) {
  if (!state.session) return;
  send("set_auto_pause", { session_id: state.session.session_id, paused });
}

function renderMargin() {
  const p = state.portfolio;
  const banner = $("margin-banner");
  if (!banner) return;
  if (!p) {
    banner.classList.add("hidden");
    return;
  }
  const mc = $("margin-banner-text");
  const icon = banner.querySelector(".mb-icon");
  const short = p.short_market_value || 0;
  const req = p.maintenance_req || 0;
  const equity = p.equity || 0;

  // No short exposure → nothing to monitor; hide the strip.
  if (short <= 1e-9 && req <= 1e-9) {
    banner.classList.add("hidden");
    return;
  }

  banner.classList.remove("hidden");
  const headroom = equity - req;

  if (p.margin_call) {
    banner.classList.remove("ok");
    banner.classList.add("call");
    if (icon) icon.textContent = "⚠";
    // Estimate how many shares (across the short book) will be bought back.
    // Overshoot is avoided by the server, which covers only enough to restore
    // compliance; we can't know the exact split client-side, so we describe it.
    mc.innerHTML =
      `<b>MARGIN CALL.</b> Equity ${fmtMoney(equity)} is below the maintenance requirement ` +
      `${fmtMoney(req)} (short exposure ${fmtMoney(short)}). Short by <b>${fmtMoney(-headroom)}</b>. ` +
      `On the next day advance the broker will <b>buy back enough of your short positions</b> ` +
      `to restore compliance — reducing your exposure automatically.`;
  } else {
    banner.classList.remove("call");
    banner.classList.add("ok");
    if (icon) icon.textContent = "🛡";
    mc.innerHTML =
      `Short exposure ${fmtMoney(short)} · maintenance requirement ${fmtMoney(req)} · ` +
      `equity ${fmtMoney(equity)} · <b>headroom ${fmtMoney(headroom)}</b> above the call ` +
      `(a margin call triggers if equity falls ${fmtMoney(headroom)}).`;
  }
}

function renderOpponent() {
  const strip = $("opponent-strip");
  if (!strip) return;
  const o = state.opponent;
  if (!o) {
    strip.classList.add("hidden");
    return;
  }
  strip.classList.remove("hidden");
  $("opp-name").textContent = o.name || "Momentum Bot";
  $("opp-equity").textContent = fmtMoney(o.equity);
  const pnlEl = $("opp-pnl");
  pnlEl.textContent = `${fmtMoney(o.pnl)} (${fmtPct(o.pnl_pct)})`;
  pnlEl.className = "om-value " + cls(o.pnl);
  $("opp-positions").textContent = o.open_positions;

  // Head-to-head on return %, since both start with the same cash.
  const hs = $("opp-headsup");
  if (state.portfolio) {
    const diff = (state.portfolio.pnl_pct || 0) - (o.pnl_pct || 0);
    const ahead = diff >= 0;
    hs.textContent = ahead
      ? `You lead ${fmtPct(Math.abs(diff))}`
      : `Bot leads ${fmtPct(Math.abs(diff))}`;
    hs.className = "om-value " + (ahead ? "up" : "down");
  } else {
    hs.textContent = "—";
  }
}

function renderHeader() {
  const s = state.session, p = state.portfolio;
  if (!s || !p) return;
  const relDay = s.current_day - s.start_day + 1;
  // Total days = min(planned length, available data length from the start day).
  const avail = s.last_available_day - s.start_day + 1;
  const totalDays = Math.min(s.days_per_session, avail);
  $("hdr-session").textContent =
    `Day ${relDay} of ${totalDays}` +
    ` · ${s.days_remaining} left`;
  $("hdr-cash").textContent = fmtMoney(p.cash);
  $("hdr-equity").textContent = fmtMoney(p.equity);
  const pnlEl = $("hdr-pnl");
  pnlEl.textContent = `${fmtMoney(p.pnl)} (${fmtPct(p.pnl_pct)})`;
  pnlEl.className = "m-value " + cls(p.pnl);
  const st = $("hdr-status");
  st.textContent = s.status === "active" ? "Active" : "Completed";
  st.className = "m-value " + (s.status === "active" ? "up" : "flat");
}

function renderMarket() {
  const filter = ($("market-filter").value || "").toLowerCase();
  const body = $("market-body");
  body.innerHTML = "";
  updateSortIndicators();

  if (!state.market.length) {
    const tr = document.createElement("tr");

    tr.innerHTML = `<td colspan="11" class="empty-cell">
      No price data for this day. Check <code>/debug/data</code> on the server.
    </td>`;
    body.appendChild(tr);
    return;
  }

  // Filter first, then sort a copy so we never reorder the source array.
  const rows = state.market
    .filter((r) =>
      !filter || r.instrument_id.toLowerCase().includes(filter) ||
      r.name.toLowerCase().includes(filter))
    // Derive per-row margin requirement (30% of short market value) so it can
    // both drive the Margin column and be sortable.
    .map((r) => ({
      ...r,
      maint_req: r.position_qty < 0 ? MARGIN_REQ_PCT * Math.abs(r.position_qty) * r.price : 0,
    }));
  const sorted = sortMarketRows(rows);

  for (const r of sorted) {
    const tr = document.createElement("tr");
    if (r.instrument_id === state.selected) tr.classList.add("selected");
    const pnlCls = cls(r.unrealized_pnl);
    const realCls = cls(r.realized_pnl);
    const hasRealized = Math.abs(r.realized_pnl) > 1e-9;
    const chgCls = cls(r.change_pct);
    const chgSign = r.change_pct > 0 ? "+" : "";
    const isShort = r.position_qty < -1e-9;
    // Position cell: show a SHORT badge for negative quantity.
    const posCell = r.position_qty
      ? (isShort
        ? `<td class="num short-qty">${fmtNum(r.position_qty)}<span class="short-tag">SHORT</span></td>`
        : `<td class="num">${fmtNum(r.position_qty)}</td>`)
      : `<td class="num">—</td>`;
    const marginCell = r.maint_req > 1e-9
      ? `<td class="num margin-cell">${fmtMoney(r.maint_req)}</td>`
      : `<td class="num">—</td>`;
    tr.innerHTML = `
      <td class="ticker">${r.instrument_id}</td>
      <td class="name">${r.name}</td>
      <td class="sector">${r.sector}</td>
      <td class="num">${fmtNum(r.price)}</td>
      <td class="num">${fmtNum(r.bid)}</td>
      <td class="num">${fmtNum(r.ask)}</td>
      ${posCell}
      <td class="num ${r.position_qty ? pnlCls : ""}">${r.position_qty ? fmtMoney(r.unrealized_pnl) : "—"
      }</td>
      <td class="num ${hasRealized ? realCls : ""}">${hasRealized ? fmtMoney(r.realized_pnl) : "—"
      }</td>
      ${marginCell}
      <td class="num ${chgCls}" title="${chgSign}${fmtNum(r.change_abs)} since start">${chgSign}${r.change_pct.toFixed(2)}%</td>`;
    tr.onclick = () => selectStock(r.instrument_id);
    body.appendChild(tr);
  }
}

// Sort a copy of the given market rows by the active sort key/direction.
function sortMarketRows(rows) {
  const key = state.sortKey;
  const dir = state.sortDir;
  const val = (r) => r[key];
  const out = rows.slice().sort((a, b) => {
    const av = val(a);
    const bv = val(b);
    // Numbers sort numerically; everything else as a case-insensitive string.
    if (typeof av === "number" && typeof bv === "number") {
      return (av - bv) * dir;
    }
    return String(av).localeCompare(String(bv), undefined, { sensitivity: "base" }) * dir;
  });
  return out;
}

// Click a header: toggle direction if already active, else sort ascending.
function setSort(key) {
  if (state.sortKey === key) {
    state.sortDir = -state.sortDir;
  } else {
    state.sortKey = key;
    state.sortDir = 1;
  }
  renderMarket();
}

// Paint the active column's ▲/▼ indicator and clear the rest.
function updateSortIndicators() {
  document.querySelectorAll("#market-table thead th.sortable").forEach((th) => {
    const ind = th.querySelector(".sort-ind");
    const active = th.dataset.sort === state.sortKey;
    th.classList.toggle("sorted", active);
    if (ind) ind.textContent = active ? (state.sortDir === 1 ? " ▲" : " ▼") : "";
  });
}

function selectStock(id) {
  state.selected = id;
  renderMarket();
  updateDetailFromMarket();
  requestHistory(id);
  switchTab("trade");
}

function requestHistory(id) {
  if (!state.session) return;
  send("history", { session_id: state.session.session_id, instrument_id: id });
}

function updateDetailFromMarket() {
  const r = state.market.find((m) => m.instrument_id === state.selected);
  if (!r) return;
  $("detail-ticker").textContent = r.instrument_id;
  $("detail-name").textContent = r.name;
  $("detail-price").textContent = fmtNum(r.price);
  $("detail-profile").textContent =
    `${r.sector} · ${r.size_tier || "—"} tier`;
  $("q-bid").textContent = fmtNum(r.bid);
  $("q-ask").textContent = fmtNum(r.ask);
  $("q-pos").textContent = fmtNum(r.position_qty);
  updateEstimate();
}

/* ---------------- Order form ---------------- */

function setSide(side) {
  state.side = side;
  document.querySelectorAll("#side-seg .seg-btn").forEach((b) =>
    b.classList.toggle("active", b.dataset.side === side));
  updateEstimate();
}

function setOrderType(type) {
  state.orderType = type;
  document.querySelectorAll("#type-seg .seg-btn").forEach((b) =>
    b.classList.toggle("active", b.dataset.type === type));
  $("limit-field").classList.toggle("hidden", type !== "limit");
  if (type === "limit" && !$("order-limit").value) {
    const r = state.market.find((m) => m.instrument_id === state.selected);
    if (r) $("order-limit").value = (state.side === "buy" ? r.bid : r.ask).toFixed(2);
  }
  updateEstimate();
}

function updateEstimate() {
  const r = state.market.find((m) => m.instrument_id === state.selected);
  if (!r) return;
  const qty = parseQty($("order-qty").value) || 0;
  const price = state.orderType === "limit"
    ? (Number($("order-limit").value) || (state.side === "buy" ? r.ask : r.bid))
    : (state.side === "buy" ? r.ask : r.bid);
  const total = qty * price;

  const cash = state.portfolio ? state.portfolio.cash : 0;
  let est, warn = "";

  if (state.side === "buy") {
    est = `Est. cost ${fmtMoney(total)} → leaves ${fmtMoney(cash - total)}`;
    if (total > cash) warn = "⚠ Exceeds available cash";
  } else {
    est = `Est. proceeds ${fmtMoney(total)} → cash becomes ${fmtMoney(cash + total)}`;
    const resulting = r.position_qty - qty;
    if (resulting < -1e-9) {
      // Selling more than held opens/extends a short. Mirror the server's
      // margin pre-check: the resulting short book must stay under 30% of the
      // post-trade short market value.
      const shortNote = `Opens/extends a short of ${fmtNum(-resulting)} shares`;
      const pf = state.portfolio || { equity: 0, short_market_value: 0 };
      const fillPx = price; // bid for market, limit price for limit
      const heldShort = Math.max(0, -r.position_qty); // existing short magnitude
      // New gross short MV = existing shorts (incl. this name, minus any long
      // we're covering) + the extra we short now.
      const existingShortMV = pf.short_market_value || 0;
      const alreadyShortThisName = heldShort * fillPx;
      // Existing shorts that aren't this name stay; this name's short part grows.
      const otherShortMV = Math.max(0, existingShortMV - alreadyShortThisName);
      const newShortThisName = (-resulting) * fillPx;
      const newShortMV = otherShortMV + newShortThisName;
      const req = MARGIN_REQ_PCT * newShortMV;
      const equity = pf.equity || 0;
      est += ` · ${shortNote}`;
      if (equity + 1e-6 < req) {
        warn = `⚠ Margin call: equity ${fmtMoney(equity)} would be below the ` +
          `${fmtPct(MARGIN_REQ_PCT)} requirement ${fmtMoney(req)} — order will be REJECTED`;
      } else {
        const headroom = equity - req;
        warn = `Short margin req ${fmtMoney(req)} · headroom ${fmtMoney(headroom)}`;
      }
    }
  }
  $("order-estimate").textContent = est;
  $("order-warn").textContent = warn;
  $("order-submit").textContent =
    `Place ${state.side === "buy" ? "Buy" : "Sell"} Order`;
  const submit = $("order-submit");
  submit.style.background = state.side === "buy"
    ? "linear-gradient(135deg, #00b370, #00e58a)"
    : "linear-gradient(135deg, #c0392b, #ff4d6d)";
}

/* Expand shorthand like "10k"/"1.5m" into a plain integer on tab-out. */
function normalizeQty() {
  const el = $("order-qty");
  const raw = el.value.trim();
  if (!raw) return;
  const n = parseQty(raw);
  if (Number.isFinite(n) && n > 0) {
    el.value = String(Math.round(n));
    updateEstimate();
  }
}

function submitOrder(e) {
  e.preventDefault();
  if (!state.selected || !state.session) return;
  const qty = parseQty($("order-qty").value);
  if (!Number.isFinite(qty) || qty <= 0) {
    showOrderFeedback("rejected", "Enter a valid quantity");
    return;
  }
  const payload = {
    session_id: state.session.session_id,
    instrument_id: state.selected,
    side: state.side,
    order_type: state.orderType,
    quantity: Math.round(qty),
  };
  if (state.orderType === "limit") payload.limit_price = Number($("order-limit").value);
  send("place_order", payload);
  // Clear the quantity so the next order starts fresh.
  $("order-qty").value = "";
  updateEstimate();
}

function showOrderFeedback(status, message) {
  const el = $("order-feedback");
  el.textContent = message;
  el.className = "feedback " +
    (status === "filled" ? "ok" : status === "open" ? "info" : "err");
  setTimeout(() => { el.textContent = ""; el.className = "feedback"; }, 5000);
}

/* ---------------- Orders & trades ---------------- */

function renderOrdersAndTrades(d) {
  const orders = d.orders || [];
  const trades = d.trades || [];

  const openEl = $("open-orders");
  const open = orders.filter((o) => o.status === "open");
  openEl.innerHTML = "";
  if (!open.length) {
    openEl.innerHTML = `<div class="empty">No working orders</div>`;
  } else {
    for (const o of open) {
      const card = document.createElement("div");
      card.className = "row-card";
      card.innerHTML = `
        <div class="rc-main">
          <span class="rc-side ${o.side}">${o.side.toUpperCase()} ${o.instrumentId}</span>
          <span class="rc-meta">limit @ ${fmtNum(o.limitPrice)} · qty ${fmtNum(o.quantity)}</span>
        </div>
        <button>Cancel</button>`;
      card.querySelector("button").onclick = () =>
        send("cancel_order", { session_id: state.session.session_id, order_id: o._id.$oid || o._id });
      openEl.appendChild(card);
    }
  }

  const tradesEl = $("trades-list");
  tradesEl.innerHTML = "";
  if (!trades.length) {
    tradesEl.innerHTML = `<div class="empty">No trades yet</div>`;
  } else {
    for (const t of trades) {
      const card = document.createElement("div");
      card.className = "row-card";
      card.innerHTML = `
        <div class="rc-main">
          <span class="rc-side ${t.side}">${t.side.toUpperCase()} ${t.instrumentId}</span>
          <span class="rc-meta">Day ${t.gameDay} · qty ${fmtNum(t.quantity)} @ ${fmtNum(t.price)}</span>
        </div>
        <div class="rc-val">${fmtMoney(t.notional)}</div>`;
      tradesEl.appendChild(card);
    }
  }
}

/* ---------------- Advance ---------------- */

// Build the bottom-bar status line. In auto mode it includes a live countdown
// to the next trading day so the player knows how much time is left.
function advanceInfoText(s) {
  const remaining = s.days_remaining;
  const relDay = s.current_day - s.start_day + 1;
  const avail = s.last_available_day - s.start_day + 1;
  const totalDays = Math.min(s.days_per_session, avail);
  let txt =
    `Day ${relDay} of ${totalDays}` +
    ` · ${remaining} day${remaining === 1 ? "" : "s"} remaining`;

  if (s.mode === "auto" && s.status === "active" && remaining > 0) {
    if (s.paused) {
      txt += " · AUTO paused";
    } else {
      let left;
      if (state.autoDeadline != null) {
        left = Math.max(0, Math.round((state.autoDeadline - Date.now()) / 1000));
      } else if (s.next_advance_in_secs != null) {
        left = s.next_advance_in_secs;
      }
      if (left != null) {
        const mm = Math.floor(left / 60);
        const ss = left % 60;
        const pretty = mm > 0 ? `${mm}m ${String(ss).padStart(2, "0")}s` : `${ss}s`;
        txt += ` · next day in ${pretty}`;
      }
    }
  } else if (s.mode === "auto") {
    txt += " · AUTO";
  }
  return txt;
}

function renderAdvance() {
  const s = state.session;
  if (!s) return;
  const remaining = s.days_remaining;
  const btn = $("btn-advance");
  const pauseBtn = $("btn-pause-auto");

  $("advance-info").textContent = advanceInfoText(s);

  // Pause/Resume button only in auto mode while active.
  const showPause = s.mode === "auto" && s.status === "active";
  pauseBtn.classList.toggle("hidden", !showPause);
  if (showPause) pauseBtn.textContent = s.paused ? "Resume" : "Pause";

  if (s.status !== "active") {
    btn.textContent = "Session Complete";
    btn.disabled = true;
    btn.classList.remove("complete");
  } else if (remaining <= 0) {
    btn.textContent = "Complete Session";
    btn.disabled = false;
    btn.classList.add("complete");
  } else if (s.mode === "auto") {
    btn.classList.remove("complete");
    if (s.paused) {
      btn.textContent = "Auto · paused";
      btn.disabled = true;
    } else {
      const left = state.autoDeadline != null
        ? Math.max(0, Math.round((state.autoDeadline - Date.now()) / 1000))
        : (s.next_advance_in_secs != null ? s.next_advance_in_secs : 0);
      btn.textContent = `Auto · next day in ${left}s`;
      btn.disabled = true;
    }
  } else {
    btn.textContent = "Advance to Next Day";
    btn.disabled = false;
    btn.classList.remove("complete");
  }
}

function advanceDay() {
  if (!state.session || state.session.status !== "active") return;
  send("advance_day", { session_id: state.session.session_id });
}

function resetUser() {
  const ok = confirm(
    "Start over?\n\nThis permanently deletes ALL your sessions and trade history " +
    "for this user. This cannot be undone."
  );
  if (!ok) return;
  send("reset_user", {});
}

/* ---------------- Result modal ---------------- */

function showLiquidation(lq) {
  const lines = lq.covers
    .map((c) => `  • Bought back ${fmtNum(c.quantity)} ${c.instrument_id} @ ${fmtNum(c.price)}`)
    .join("\n");
  alert(
    "⚠ MARGIN CALL — POSITIONS LIQUIDATED\n\n" +
    "Your account fell below the maintenance requirement, so shorts were " +
    "automatically covered:\n\n" +
    lines + "\n\n" +
    `Realized P&L from liquidation: ${fmtMoney(lq.realized_pnl)}\n` +
    `Equity: ${fmtMoney(lq.equity_before)} → ${fmtMoney(lq.equity_after)}`
  );
}

function showResult(r) {
  $("result-modal").classList.remove("hidden");
  const beatBot = r.opponent && r.player_won;
  $("result-title").textContent = r.opponent
    ? (beatBot ? "Session Complete — You Beat the Bot!" : "Session Complete — Bot Wins")
    : (r.pnl >= 0 ? "Session Complete — Profit!" : "Session Complete");
  const pnlCls = cls(r.pnl);
  let html = `
    <div class="result-row"><span class="rr-label">Starting Cash</span><span>${fmtMoney(r.starting_cash)}</span></div>
    <div class="result-row"><span class="rr-label">Final Equity</span><span>${fmtMoney(r.final_equity)}</span></div>
    <div class="result-row big"><span class="rr-label">Total P&L</span><span class="${pnlCls}">${fmtMoney(r.pnl)} (${fmtPct(r.pnl_pct)})</span></div>
    <div class="result-row"><span class="rr-label">Max Drawdown</span><span>${fmtPct(-Math.abs(r.max_drawdown))}</span></div>
    <div class="result-row"><span class="rr-label">Days Played</span><span>${r.days_played}</span></div>`;

  if (r.opponent) {
    const o = r.opponent;
    const oCls = cls(o.pnl);
    const youCls = beatBot ? "up" : "down";
    html += `
      <div class="vs-block">
        <div class="vs-title">You vs ${o.name || "Momentum Bot"}</div>
        <div class="vs-grid">
          <div class="vs-col ${youCls}">
            <div class="vs-who">You</div>
            <div class="vs-pnl">${fmtMoney(r.pnl)}</div>
            <div class="vs-pct">${fmtPct(r.pnl_pct)}</div>
          </div>
          <div class="vs-mid">${beatBot ? "🏆" : "🤖"}</div>
          <div class="vs-col ${oCls}">
            <div class="vs-who">${o.name || "Bot"}</div>
            <div class="vs-pnl">${fmtMoney(o.pnl)}</div>
            <div class="vs-pct">${fmtPct(o.pnl_pct)}</div>
          </div>
        </div>
        <div class="vs-verdict ${youCls}">${beatBot ? "You out-traded the computer." : "The computer out-traded you."}</div>
      </div>`;
  }
  $("result-body").innerHTML = html;
}

/* ---------------- Charts ---------------- */

function drawPriceChart() {
  const canvas = $("price-chart");
  const ctx = setupCanvas(canvas);
  if (!ctx) return;
  const bars = state.history;
  if (!bars.length) { return; }
  const W = canvas.clientWidth, H = canvas.clientHeight;
  const pad = 8;
  const prices = bars.map((b) => b.price);
  let min = Math.min(...prices), max = Math.max(...prices);
  if (min === max) { min -= 1; max += 1; }
  const x = (i) => pad + (i / Math.max(1, bars.length - 1)) * (W - pad * 2);
  const y = (p) => pad + (1 - (p - min) / (max - min)) * (H - pad * 2);

  const up = prices[prices.length - 1] >= prices[0];
  const color = up ? "#00e58a" : "#ff4d6d";

  // area fill
  const grad = ctx.createLinearGradient(0, 0, 0, H);
  grad.addColorStop(0, up ? "rgba(0,229,138,0.28)" : "rgba(255,77,109,0.28)");
  grad.addColorStop(1, "rgba(0,0,0,0)");
  ctx.beginPath();
  ctx.moveTo(x(0), y(prices[0]));
  bars.forEach((b, i) => ctx.lineTo(x(i), y(b.price)));
  ctx.lineTo(x(bars.length - 1), H - pad);
  ctx.lineTo(x(0), H - pad);
  ctx.closePath();
  ctx.fillStyle = grad;
  ctx.fill();

  // line
  ctx.beginPath();
  bars.forEach((b, i) => (i ? ctx.lineTo(x(i), y(b.price)) : ctx.moveTo(x(i), y(b.price))));
  ctx.strokeStyle = color;
  ctx.lineWidth = 2;
  ctx.stroke();

  // last point dot
  const lx = x(bars.length - 1), ly = y(prices[prices.length - 1]);
  ctx.beginPath();
  ctx.arc(lx, ly, 3.5, 0, Math.PI * 2);
  ctx.fillStyle = color;
  ctx.fill();
}

function drawEquityChart(points) {
  const canvas = $("equity-chart");
  const ctx = setupCanvas(canvas);
  if (!ctx) return;
  if (!points.length) return;
  const W = canvas.clientWidth, H = canvas.clientHeight;
  const pad = 10;
  const eq = points.map((p) => p.equity);
  let min = Math.min(...eq), max = Math.max(...eq);
  if (min === max) { min -= 1; max += 1; }
  const x = (i) => pad + (i / Math.max(1, points.length - 1)) * (W - pad * 2);
  const y = (v) => pad + (1 - (v - min) / (max - min)) * (H - pad * 2);

  // baseline (starting cash) if visible
  const start = state.session ? state.session.starting_cash : min;
  if (start >= min && start <= max) {
    ctx.beginPath();
    ctx.moveTo(pad, y(start));
    ctx.lineTo(W - pad, y(start));
    ctx.strokeStyle = "#33333f";
    ctx.setLineDash([4, 4]);
    ctx.stroke();
    ctx.setLineDash([]);
  }

  const up = eq[eq.length - 1] >= eq[0];
  const color = up ? "#00e58a" : "#ff4d6d";
  ctx.beginPath();
  points.forEach((p, i) => (i ? ctx.lineTo(x(i), y(p.equity)) : ctx.moveTo(x(i), y(p.equity))));
  ctx.strokeStyle = color;
  ctx.lineWidth = 2;
  ctx.stroke();
}

function setupCanvas(canvas) {
  const dpr = window.devicePixelRatio || 1;
  const w = canvas.clientWidth || canvas.width;
  const h = canvas.clientHeight || canvas.height;
  canvas.width = w * dpr;
  canvas.height = h * dpr;
  const ctx = canvas.getContext("2d");
  ctx.scale(dpr, dpr);
  ctx.clearRect(0, 0, w, h);
  return ctx;
}

/* ---------------- P&L tab ---------------- */

function renderPnlCards() {
  const p = state.portfolio;
  if (!p) return;
  const cards = [
    ["Cash", fmtMoney(p.cash), ""],
    ["Position Value", fmtMoney(p.position_value), ""],
    ["Total Equity", fmtMoney(p.equity), ""],
    ["Total P&L", `${fmtMoney(p.pnl)} (${fmtPct(p.pnl_pct)})`, cls(p.pnl)],
    ["Short Exposure", fmtMoney(p.short_market_value), p.short_market_value > 0 ? "down" : ""],
    ["Maint. Requirement", fmtMoney(p.maintenance_req), p.margin_call ? "down" : ""],
    ["Buying Power", fmtMoney(p.buying_power), cls(p.buying_power)],
  ];
  $("pnl-cards").innerHTML = cards
    .map(([label, val, c]) =>
      `<div class="pnl-card"><div class="pc-label">${label}</div><div class="pc-value ${c}">${val}</div></div>`
    )
    .join("");
}

/* ---------------- Leaderboard ---------------- */

function fmtDate(iso) {
  try {
    const d = new Date(iso);
    return d.toLocaleDateString("en-US", { month: "short", day: "numeric", year: "numeric" });
  } catch {
    return "—";
  }
}

function renderLeaderboard(entries) {
  const el = $("leaderboard");
  el.innerHTML = "";
  if (!entries.length) {
    el.innerHTML = `<div class="lb-empty">No completed sessions yet. Finish a full game to appear here.</div>`;
    return;
  }
  // Highlight the current user's rows.
  const me = state.user ? state.user.username : null;
  for (const e of entries) {
    const row = document.createElement("div");
    row.className = "lb-row";
    if (me && e.username === me) row.classList.add("me");
    const medal = e.rank === 1 ? "🥇" : e.rank === 2 ? "🥈" : e.rank === 3 ? "🥉" : "";
    const pnlCls = cls(e.pnl);
    const sign = e.pnl > 0 ? "+" : "";
    row.innerHTML = `
      <div class="lb-rank ${e.rank <= 3 ? "top" : ""}">${medal || "#" + e.rank}</div>
      <div class="lb-user">
        <span class="lb-name">${e.username}</span>
        <span class="lb-meta">${e.days_played} days · ${e.mode}${e.max_drawdown > 0 ? " · dd " + fmtPct(-e.max_drawdown) : ""}</span>
      </div>
      <div class="lb-money">
        <span class="lb-pnl ${pnlCls}">${sign}${fmtMoney(e.pnl)}</span>
        <span class="lb-sub">${sign}${fmtPct(e.pnl_pct)} · ended ${fmtMoney(e.final_balance)}</span>
      </div>`;
    el.appendChild(row);
  }
}

/* ---------------- Tabs ---------------- */

function switchTab(name) {
  document.querySelectorAll(".tab").forEach((t) =>
    t.classList.toggle("active", t.dataset.tab === name));
  document.querySelectorAll(".tab-panel").forEach((p) =>
    p.classList.toggle("active", p.dataset.panel === name));
  if (name === "pnl") {
    renderPnlCards();
    send("pnl_history");
  }
  if (name === "orders") send("orders_and_trades");
  if (name === "leaders") send("leaderboard");
}

/* ---------------- Wiring ---------------- */

function init() {
  connect();

  $("login-form").addEventListener("submit", (e) => {
    e.preventDefault();
    login($("username").value.trim(), $("password").value);
  });

  document.querySelectorAll("#side-seg .seg-btn").forEach((b) =>
    b.addEventListener("click", () => setSide(b.dataset.side)));
  document.querySelectorAll("#type-seg .seg-btn").forEach((b) =>
    b.addEventListener("click", () => setOrderType(b.dataset.type)));

  $("order-qty").addEventListener("input", updateEstimate);
  $("order-qty").addEventListener("blur", normalizeQty);
  $("order-limit").addEventListener("input", updateEstimate);
  $("order-form").addEventListener("submit", submitOrder);

  $("market-filter").addEventListener("input", renderMarket);
  document.querySelectorAll("#market-table thead th.sortable").forEach((th) =>
    th.addEventListener("click", () => setSort(th.dataset.sort)));
  $("btn-advance").addEventListener("click", advanceDay);
  $("btn-pause-auto").addEventListener("click", () =>
    setAutoPause(!(state.session && state.session.paused)));

  document.querySelectorAll(".tab").forEach((t) =>
    t.addEventListener("click", () => switchTab(t.dataset.tab)));

  $("btn-new-session").addEventListener("click", openNewSessionModal);
  document.querySelectorAll("#mode-seg .seg-btn").forEach((b) =>
    b.addEventListener("click", () => setMode(b.dataset.mode)));
  $("btn-start-session").addEventListener("click", startSessionFromModal);
  $("btn-cancel-session").addEventListener("click", closeNewSessionModal);
  $("btn-reset").addEventListener("click", resetUser);
  $("btn-play-again").addEventListener("click", () => {
    $("result-modal").classList.add("hidden");
    // Replay with the same settings (mode / interval / vs-computer) as last time.
    send("start_session", state.lastStartPayload || {});
  });
  $("btn-close-result").addEventListener("click", () =>
    $("result-modal").classList.add("hidden"));
  $("btn-logout").addEventListener("click", () => location.reload());

  window.addEventListener("resize", () => {
    if (state.history.length) drawPriceChart();
  });
}

init();
