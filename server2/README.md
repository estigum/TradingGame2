# Trading Game — Rust Backend

Single-player, turn-based market simulation. Rust + Axum server holding all
game state in MongoDB, talking to a black-themed web frontend over one WebSocket.

The server is the referee: it owns the clock, the cash, the book, and the rules.
The browser only ever asks "what is true right now?" and "please do this".

## Architecture

```
Browser (static/index.html + app.js + style.css)
        │  one WebSocket at /ws  (JSON {type, payload} → {type, data})
        ▼
Rust server (Axum)
  ├─ ws.rs        per-connection state machine + message dispatch
  ├─ engine.rs    referee: fills, positions, marking, advancing, completion
  ├─ db.rs        MongoDB access
  ├─ models.rs    documents: users, session, prices, companies, orders, trades, positions, pnl, results
  └─ protocol.rs  WS request/response types
        │
        ▼
MongoDB  "TradingGame" database   (populated by ../scripts/)
```

## Prerequisites

- Rust toolchain (`cargo`), e.g. via https://rustup.rs
- A running MongoDB reachable at `mongodb://localhost:27017` with the
  `TradingGame` database loaded (run `../scripts/rebuild_db.sh`).

## Run

```bash
cd server2
cargo run
```

Then open <http://localhost:8080>.

### Smoke test (command line)

With the server running, verify the full protocol flow without a browser:

```bash
cd server2
npm install      # installs the `ws` client once
node smoke_test.js
```

It walks connect → login → start session → market buy → list orders/trades →
advance a day → P&L, printing every server reply.

Environment variables:

| Var         | Default                     | Meaning               |
|-------------|-----------------------------|-----------------------|
| `MONGO_URI` | `mongodb://localhost:27017` | MongoDB connection    |
| `PORT`      | `8080`                      | HTTP/WebSocket port   |
| `RUST_LOG`  | `tradinggame_server=info`   | tracing filter        |

## Game rules (as implemented)

- Each session starts with **$5,000,000** cash (configurable via
  `starting_cash` in the `start_session` payload).
- A session runs **40 game-days** by default (`days_per_session`), capped at the
  last day present in the `prices` collection.
- Market orders fill immediately at the current day's **ask** (buy) / **bid** (sell).
- Limit orders rest as `open` and fill on a later day if the market crosses them;
  they can be cancelled.
- The server never reveals days beyond `currentDay` — the client can't see the future.
- Advancing one day: fills crossing limit orders, writes a `pnl` snapshot, and
  auto-completes the session at the planned end (writing a `game_results` row).

## WebSocket protocol

Client → server messages: `login`, `start_session`, `load_session`, `snapshot`,
`history`, `place_order`, `cancel_order`, `orders_and_trades`, `advance_day`,
`pnl_history`.

Server → client messages: `Welcome`, `LoginOk`, `SessionStarted`, `Snapshot`,
`History`, `OrderResult`, `OrdersAndTrades`, `DayAdvanced`, `PnlHistory`,
`SessionResult`, `Error`.

## Notes on auth

This build auto-provisions users with a placeholder password hash — it is meant
for local/learning use. Add real authentication before exposing it on a network.
