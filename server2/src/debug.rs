//! Temporary diagnostics: inspect the raw shape of the price/company data so we
//! can align the queries. Hit /debug/data in a browser and read the JSON.

use axum::extract::State;
use axum::response::IntoResponse;
use axum::Json;
use mongodb::bson::{doc, Bson, Document};
use std::sync::Arc;

use crate::ws::AppState;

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
