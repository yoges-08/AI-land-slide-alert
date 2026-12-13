//! AI Weather & Hazard Assistant HTTP Handler (`backend/app/api/assistant.py`).

use axum::{extract::State, http::HeaderMap, Json};
use serde_json::Value;
use std::sync::Arc;

use crate::api::routes::OptionalPeer;
use crate::core::rate_limit::RateLimiter;
use crate::error::AppError;
use crate::models::schema::AssistantChatRequest;
use crate::services::assistant_service::{generate_assistant_response, AssistantDeps};
use crate::state::AppState;

pub async fn chat_with_assistant(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    OptionalPeer(peer): OptionalPeer,
    Json(payload): Json<AssistantChatRequest>,
) -> Result<Json<Value>, AppError> {
    let client_ip = RateLimiter::client_ip(&headers, peer);
    state
        .rate_limiter
        .check_and_record("assistant", &client_ip, 20, 60)?;

    let clean_message = payload.validate()?;
    let current_loc = payload
        .current_location
        .map(|m| Value::Object(m.into_iter().collect()));

    let deps = AssistantDeps {
        settings: &state.settings,
        db: Some(&state.db),
        ml_engine: state.ml_engine.as_ref(),
        weather_service: Arc::clone(&state.weather_service),
        satellite_service: Arc::clone(&state.satellite_service),
        locations: &state.locations,
    };

    let response = generate_assistant_response(
        &deps,
        &clean_message,
        current_loc.as_ref(),
        &payload.history,
    )
    .await;

    Ok(Json(response))
}
