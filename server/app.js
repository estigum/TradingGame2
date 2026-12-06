// app.js
const express = require("express");
const { connect, close } = require("./db");
const { router: sessionsRouter } = require("./routes/sessions");

const PORT = process.env.PORT || 3000;

async function main() {
  await connect();
  const app = express();
  app.use(express.json());

  app.get("/health", (_req, res) => res.json({ ok: true }));
  app.use("/sessions", sessionsRouter);

  // basic error handler
  app.use((err, _req, res, _next) => {
    console.error(err);
    res.status(500).json({ error: err.message });
  });

  const server = app.listen(PORT, () => console.log(`listening on :${PORT}`));

  const shutdown = async () => {
    server.close();
    await close();
    process.exit(0);
  };
  process.on("SIGINT", shutdown);
  process.on("SIGTERM", shutdown);
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
