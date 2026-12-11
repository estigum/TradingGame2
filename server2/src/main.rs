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
mod ai;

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

    // Background ticker: advance auto-mode sessions when their interval elapses.
    {
        let tick_state = state.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(5));
            loop {
                interval.tick().await;
                if let Err(e) = auto_advance_tick(&tick_state).await {
                    tracing::warn!("auto-advance tick error: {e}");
                }
            }
        });
    }

    let app = Router::new()
        .route("/health", get(|| async { "ok" }))
        .route("/debug/data", get(debug::data))
        .route("/debug/user", get(debug::user))
        .route("/debug/recompute", get(debug::recompute))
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

/// One pass of the auto-advance ticker. For each active auto session whose
/// interval has elapsed since its last advance, advance it one day.
async fn auto_advance_tick(state: &Arc<AppState>) -> anyhow::Result<()> {
    let sessions = state.db.active_auto_sessions().await?;
    let now = chrono::Utc::now();
    for s in sessions {
        if s.paused {
            continue;
        }
        let secs = s.auto_advance_secs.unwrap_or(0);
        if secs <= 0 {
            continue;
        }
        let elapsed = s
            .last_advance_at
            .map(|t| (now - t).num_seconds())
            .unwrap_or(secs);
        if elapsed < secs {
            continue;
        }
        match engine::advance_day(&state.db, s.clone()).await {
            Ok(_) => {
                tracing::info!("auto-advanced session {}", s.id.to_hex());
            }
            // Reaching the end is expected and not worth warning about; any
            // other failure is logged at warn so a stalled auto session is
            // visible in the server log rather than silently stuck.
            Err(e) => {
                let msg = e.to_string();
                if msg.contains("reached the last available game day")
                    || msg.contains("session is not active")
                {
                    tracing::debug!("auto-advance skipped session {}: {msg}", s.id.to_hex());
                } else {
                    tracing::warn!("auto-advance failed for session {}: {msg}", s.id.to_hex());
                }
            }
        }
    }
    Ok(())
}

