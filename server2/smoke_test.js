#!/usr/bin/env node
/*
 * Smoke test for the Trading Game WebSocket protocol.
 *
 * Usage:
 *   npm i ws        # once, in this folder
 *   node smoke_test.js [ws://localhost:8080/ws]
 *
 * Walks through: connect -> login -> start session -> place a buy ->
 * list orders/trades -> advance a day -> fetch P&L. Prints each reply so
 * you can eyeball that the server is behaving.
 */
const WebSocket = require("ws");

const URL = process.argv[2] || "ws://localhost:8080/ws";
const ws = new WebSocket(URL);

let sessionId = null;
let selectedTicker = null;

const send = (type, payload = {}) =>
  ws.send(JSON.stringify({ type, payload }));

ws.on("open", () => {
  console.log("connected to", URL);
  send("login", { username: "dummy_user", password: "test" });
});

ws.on("message", (raw) => {
  const msg = JSON.parse(raw.toString());
  const d = msg.data || {};
  console.log(`\n<== ${msg.type}`);

  switch (msg.type) {
    case "Welcome":
      break;

    case "LoginOk":
      console.log("   user:", d.username, "prior sessions:", d.sessions.length);
      send("start_session", {});
      break;

    case "SessionStarted":
      sessionId = d.session.session_id;
      selectedTicker = d.market[0] && d.market[0].instrument_id;
      console.log(
        "   session:", sessionId,
        "| day:", d.session.current_day,
        "| cash:", d.portfolio.cash,
        "| market rows:", d.market.length
      );
      console.log("   sample row:", JSON.stringify(d.market[0]));
      // Place a small market buy on the first ticker.
      console.log(`   -> buying 10 ${selectedTicker}`);
      send("place_order", {
        session_id: sessionId,
        instrument_id: selectedTicker,
        side: "buy",
        order_type: "market",
        quantity: 10,
      });
      break;

    case "Snapshot":
      sessionId = d.session.session_id;
      break;

    case "OrderResult":
      console.log("   status:", d.status, "|", d.message);
      console.log("   cash now:", d.portfolio.cash);
      send("orders_and_trades", { session_id: sessionId });
      break;

    case "OrdersAndTrades":
      console.log("   open orders:", d.orders.length, "| trades:", d.trades.length);
      console.log(`   -> advancing day`);
      send("advance_day", { session_id: sessionId });
      break;

    case "DayAdvanced":
      console.log(
        "   now day:", d.session.current_day,
        "| completed:", d.completed,
        "| equity:", d.portfolio.equity,
        "| pnl:", d.portfolio.pnl
      );
      if (d.result) {
        console.log("   RESULT:", JSON.stringify(d.result));
      }
      send("pnl_history", { session_id: sessionId });
      break;

    case "PnlHistory":
      console.log("   pnl points:", d.points.length,
        "| last:", JSON.stringify(d.points[d.points.length - 1]));
      console.log("\nSmoke test complete. Closing.");
      ws.close();
      break;

    case "Error":
      console.error("   SERVER ERROR:", d.message);
      ws.close();
      break;
  }
});

ws.on("error", (e) => {
  console.error("socket error:", e.message);
  process.exit(1);
});

ws.on("close", () => process.exit(0));
