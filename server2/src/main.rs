//! Trading Game — Rust backend.
//!
//! Serves the static frontend and a single WebSocket endpoint at `/ws`.
//! The server is the sole source of truth; the client only asks and commands.

mod db;
mod debug;
mod engine;
mod models;
mod protocol;
mod ws;

use std::sync::Arc;

use axum::{
    routing::get,
    Router,
};
use tower_http::services::ServeDir;
use tower_http::trace::TraceLayer;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

use crate::db::Db;
use crate::ws::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
            "tradinggame_server=info,tower_http=info".into()
        }))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let mongo_uri = std::env::var("MONGO_URI")
        .unwrap_or_else(|_| "mongodb://localhost:27017".to_string());
    let port = std::env::var("PORT").unwrap_or_else(|_| "8080".to_string());

    tracing::info!("connecting to MongoDB at {}", mongo_uri);
    let db = Db::connect(&mongo_uri).await?;
    tracing::info!("connected; database = {}", db::DB_NAME);

    let state = Arc::new(AppState { db });

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/debug/data", get(debug::data))
        .route("/ws", get(ws::ws_handler))
        .fallback_service(ServeDir::new("static"))
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let addr = format!("0.0.0.0:{port}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("listening on http://{}", addr);
    axum::serve(listener, app).await?;
    Ok(())
}

