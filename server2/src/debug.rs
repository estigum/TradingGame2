//! Temporary diagnostics: inspect the raw shape of the price/company data so we
//! can align the queries. Hit /debug/data in a browser and read the JSON.

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::Json;
use futures::TryStreamExt;
use mongodb::bson::{doc, Bson, Document};
use serde::Deserialize;
use std::sync::Arc;

use crate::ws::AppState;

/// Fetch all matching documents, swallowing errors into an empty vec.
async fn collect_docs(
    coll: mongodb::Collection<Document>,
    filter: Document,
) -> Vec<Document> {
    match coll.find(filter, None).await {
        Ok(cursor) => cursor.try_collect::<Vec<Document>>().await.unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

/// Diagnose one user's sessions / P&L curve / leaderboard rows.
/// GET /debug/user?username=bstigum
#[derive(Deserialize)]
pub struct UserQuery {
    pub username: Option<String>,
}

#[derive(Deserialize)]
pub struct RecomputeQuery {
    pub session: Option<String>,
    pub username: Option<String>,
}

pub async fn user(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<UserQuery>,
) -> impl IntoResponse {
    let db = &state.db.db;
    let username = match q.username {
        Some(u) => u,
        None => {
            return (StatusCode::BAD_REQUEST, Json(doc! { "error": "?username= required" }))
                .into_response()
        }
    };

    let user = match db
        .collection::<Document>("users")
        .find_one(doc! { "username": &username }, None)
        .await
    {
        Ok(Some(u)) => u,
        Ok(None) => {
            return (StatusCode::NOT_FOUND, Json(doc! { "error": "user not found" }))
                .into_response()
        }
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(doc! { "error": e.to_string() }))
                .into_response()
        }
    };
    let uid = user.get("_id").cloned().unwrap_or(Bson::Null);

    let sessions =
        collect_docs(db.collection::<Document>("game_sessions"), doc! { "userId": &uid }).await;

    let mut session_reports = Vec::new();
    for s in &sessions {
        let sid = s.get("_id").cloned().unwrap_or(Bson::Null);
        let pnl = collect_docs(db.collection::<Document>("pnl"), doc! { "sessionId": &sid }).await;
        let pnl_compact: Vec<Document> = pnl
            .iter()
            .map(|p| {
                doc! {
                    "day": p.get("gameDay").cloned().unwrap_or(Bson::Null),
                    "equity": p.get("equity").cloned().unwrap_or(Bson::Null),
                    "pnl": p.get("pnl").cloned().unwrap_or(Bson::Null),
                }
            })
            .collect();
        session_reports.push(doc! {
            "sessionId": sid,
            "status": s.get("status").cloned().unwrap_or(Bson::Null),
            "currentDay": s.get("currentDay").cloned().unwrap_or(Bson::Null),
            "startDay": s.get("startDay").cloned().unwrap_or(Bson::Null),
            "startingCash": s.get("startingCash").cloned().unwrap_or(Bson::Null),
            "cash": s.get("cash").cloned().unwrap_or(Bson::Null),
            "mode": s.get("mode").cloned().unwrap_or(Bson::Null),
            "pnlPoints": Bson::Array(pnl_compact.into_iter().map(Bson::Document).collect()),
        });
    }

    let lb =
        collect_docs(db.collection::<Document>("leaderboard"), doc! { "username": &username }).await;

    let report = doc! {
        "username": username,
        "seedUserId": uid,
        "sessions": Bson::Array(session_reports.into_iter().map(Bson::Document).collect()),
        "leaderboardRows": Bson::Array(lb.into_iter().map(Bson::Document).collect()),
    };
    Json(report).into_response()
}

/// Recompute a session's final result from live state and upsert its
/// leaderboard row.
///   GET /debug/recompute?session=<sessionId hex>
///   GET /debug/recompute?username=<name>       (most recent completed session)
pub async fn recompute(
    State(state): State<Arc<AppState>>,
    axum::extract::Query(q): axum::extract::Query<RecomputeQuery>,
) -> impl IntoResponse {
    use mongodb::bson::oid::ObjectId;

    let session = if let Some(sid) = q.session.as_deref() {
        let oid = match ObjectId::parse_str(sid) {
            Ok(o) => o,
            Err(_) => {
                return (StatusCode::BAD_REQUEST, Json(doc! { "error": "bad session id" }))
                    .into_response()
            }
        };
        match state.db.get_session(oid).await {
            Ok(Some(s)) => s,
            Ok(None) => {
                return (StatusCode::NOT_FOUND, Json(doc! { "error": "session not found" }))
                    .into_response()
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, Json(doc! { "error": e.to_string() }))
                    .into_response()
            }
        }
    } else if let Some(username) = q.username.as_deref() {
        // Most recent completed session for this user.
        match state.db.find_user(username).await {
            Ok(Some(u)) => {
                let sessions = state.db.sessions_for_user(u.id).await.unwrap_or_default();
                match sessions
                    .into_iter()
                    .filter(|s| s.status == "completed")
                    .max_by_key(|s| s.created_at)
                {
                    Some(s) => s,
                    None => {
                        return (StatusCode::NOT_FOUND, Json(doc! { "error": "no completed session" }))
                            .into_response()
                    }
                }
            }
            _ => {
                return (StatusCode::NOT_FOUND, Json(doc! { "error": "user not found" }))
                    .into_response()
            }
        }
    } else {
        return (
            StatusCode::BAD_REQUEST,
            Json(doc! { "error": "?session=<id> or ?username=<name> required" }),
        )
            .into_response();
    };

    match crate::engine::recompute_result(&state.db, &session).await {
        Ok(r) => Json(doc! {
            "sessionId": r.session_id,
            "startDay": session.start_day,
            "currentDay": session.current_day,
            "startingCash": r.starting_cash,
            "finalEquity": r.final_equity,
            "pnl": r.pnl,
            "pnlPct": r.pnl_pct,
            "daysPlayed": r.days_played,
            "maxDrawdown": r.max_drawdown,
        })
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(doc! { "error": e.to_string() }),
        )
            .into_response(),
    }
}

pub async fn data(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let db = &state.db.db;

    let prices = db.collection::<Document>("prices");
    let companies = db.collection::<Document>("companies");

    let price_count = prices.estimated_document_count(None).await.unwrap_or(0);
    let company_count = companies.estimated_document_count(None).await.unwrap_or(0);

    let sample_price = prices
        .find_one(doc! {}, None)
        .await
        .ok()
        .flatten();

    let sample_company = companies
        .find_one(doc! {}, None)
        .await
        .ok()
        .flatten();

    // Counts for day 0 under the field-name / numeric-type variants we might hit.
    let mut counts = Document::new();
    let variants: Vec<(&str, Document)> = vec![
        ("game_day_int", doc! { "game_day": 0 }),
        ("game_day_double", doc! { "game_day": 0.0 }),
        ("game_day_equity", doc! { "instrumentType": "equity", "game_day": 0 }),
        ("gameDay_int", doc! { "gameDay": 0 }),
        ("gameDay_camel_equity", doc! { "instrumentType": "equity", "gameDay": 0 }),
    ];
    for (label, filter) in variants {
        let c = prices.count_documents(filter, None).await.unwrap_or(0);
        counts.insert(label, c as i64);
    }

    // Field names present in the sample price doc.
    let sample_fields: Vec<Bson> = sample_price
        .as_ref()
        .map(|d| d.keys().map(|k| Bson::String(k.to_string())).collect())
        .unwrap_or_default();

    // BSON type of the sample's game_day and instrumentType.
    let gday_type = sample_price
        .as_ref()
        .and_then(|d| d.get("game_day").or_else(|| d.get("gameDay")))
        .map(|b| Bson::String(format!("{:?}", b.element_type())))
        .unwrap_or(Bson::String("absent".into()));
    let itype_value = sample_price
        .as_ref()
        .and_then(|d| d.get("instrumentType"))
        .map(|b| Bson::String(format!("{b:?}")))
        .unwrap_or(Bson::String("absent".into()));
    let iid_value = sample_price
        .as_ref()
        .and_then(|d| d.get("instrumentId"))
        .map(|b| Bson::String(format!("{b:?}")))
        .unwrap_or(Bson::String("absent".into()));

    let report = doc! {
        "price_count": price_count as i64,
        "company_count": company_count as i64,
        "day0_counts": Bson::Document(counts),
        "sample_price_fields": Bson::Array(sample_fields),
        "sample_price_day_bsontype": gday_type,
        "sample_price_instrumentType_value": itype_value,
        "sample_price_instrumentId_value": iid_value,
        "sample_price": sample_price.map(Bson::Document).unwrap_or(Bson::Null),
        "sample_company": sample_company.map(Bson::Document).unwrap_or(Bson::Null),
    };

    Json(report)
}
