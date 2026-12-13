//! HTTP Router, Middleware, and API Handlers (`backend/app/api/routes.py` + `main.py`).

use axum::{
    extract::{ConnectInfo, FromRequestParts, Path, Query, State},
    http::{
        header, request::Parts, HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode,
    },
    middleware::{self, Next},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, post},
    Json, Router,
};
use chrono::Utc;
use futures_util::stream::{self, Stream};
use jsonwebtoken::{decode, Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use subtle::ConstantTimeEq;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::trace::TraceLayer;

use crate::api::assistant::chat_with_assistant;
use crate::config::{ADVISORY_HEADER_VALUE, ADVISORY_NOTICE};
use crate::core::mode::{is_demo, DEMO_LABEL};
use crate::core::rate_limit::RateLimiter;
use crate::core::security::{is_admin_key, require_admin};
use crate::error::AppError;
use crate::ml::fos::round_even;
use crate::ml::LandslideInput;
use crate::models::schema::{
    normalize_phone, AlertCreateRequest, NotificationSubscribeRequest, NotificationTestRequest,
    NotificationUnsubscribeRequest, PredictRequest, SimulateWhatIfRequest, SimulationRequest,
    StateDistrictHierarchyItem,
};
use crate::services::alert_service::{CreateAlertInput, WRITE_DISABLED_REASON};
use crate::services::evacuation_service::plan_evacuation_route;
use crate::services::locations::{find_location_by_id, resolve_db_district_id};
use crate::services::ml_service::{
    build_loc_with_weather_and_sat, get_model_info, location_to_input, predict_risk,
    simulate_interactive, simulate_scenario,
};
use crate::services::notification_service::is_demo_delivery;
use crate::services::report_service::{generate_hazard_pdf, persist_report_record};
use crate::services::satellite_service::get_available_layers;
use crate::services::weather_reconciliation;
use crate::state::AppState;

#[derive(Debug, Clone, Copy)]
pub struct OptionalPeer(pub Option<SocketAddr>);

impl<S> FromRequestParts<S> for OptionalPeer
where
    S: Send + Sync,
{
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .map(|c| c.0),
        ))
    }
}

async fn add_advisory_headers(
    State(state): State<Arc<AppState>>,
    req: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    if let Ok(val) = HeaderValue::from_str(ADVISORY_HEADER_VALUE) {
        headers.insert(HeaderName::from_static("x-landsafe-advisory"), val);
    }
    if let Ok(mode_val) = HeaderValue::from_str(state.settings.landsafe_mode.as_str()) {
        headers.insert(HeaderName::from_static("x-landsafe-mode"), mode_val);
    }
    if is_demo(&state.settings) {
        if let Ok(demo_val) = HeaderValue::from_str(DEMO_LABEL) {
            headers.insert(HeaderName::from_static("x-landsafe-data-mode"), demo_val);
        }
    }
    resp
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let exact_origins: Vec<String> = state.settings.cors_origin_list();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, _| {
            let Ok(orig_str) = origin.to_str() else {
                return false;
            };
            exact_origins.iter().any(|allowed| allowed == orig_str)
        }))
        .allow_credentials(false)
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS, Method::HEAD])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            HeaderName::from_static("x-api-key"),
        ]);

    let api_routes = Router::new()
        .route("/locations", get(get_locations))
        .route("/hierarchy", get(get_state_district_hierarchy))
        .route("/location/{loc_id}", get(get_location_detail))
        .route("/weather/district/{district_id}", get(get_district_weather))
        .route("/weather/asi/{district_id}", get(get_district_asi))
        .route("/weather/{lat}/{lon}", get(get_weather))
        .route("/predict", post(predict_custom_landslide))
        .route("/predict/flood", post(predict_custom_flood))
        .route("/risk/{loc_id}", get(get_location_risk))
        .route("/satellite/layers/info", get(get_satellite_layer_metadata))
        .route("/satellite/{loc_id}", get(get_satellite_info))
        .route("/alerts", get(list_alerts).post(create_new_alert))
        .route("/events/stream", get(stream_hazard_events))
        .route("/history/{loc_id}", get(get_history))
        .route("/simulation", post(run_simulation))
        .route("/simulate", post(run_interactive_simulation))
        .route("/notifications/subscribe", post(subscribe_notifications))
        .route(
            "/notifications/unsubscribe",
            post(unsubscribe_notifications),
        )
        .route(
            "/notifications/unsubscribe/request",
            post(request_unsubscribe_code),
        )
        .route("/notifications/log", get(get_recent_notifications))
        .route("/notifications/test", post(trigger_test_notification))
        .route("/notifications/subscribers", get(list_subscribers))
        .route("/evacuation/{district_id}", get(get_evacuation_plan))
        .route("/debug/memory", get(get_memory_diagnostics))
        .route("/model/info", get(get_ml_model_info))
        .route("/export/report/{loc_id}", get(export_risk_report))
        .route("/export/report/{loc_id}/pdf", get(export_risk_report_pdf))
        .route("/sources", get(list_data_sources))
        .route("/sources/{source_id}/health", get(get_source_health))
        .route(
            "/sources/{source_id}/trigger",
            post(trigger_source_ingestion),
        )
        .route("/assistant/chat", post(chat_with_assistant));

    Router::new()
        .route("/", get(root_handler))
        .route("/health", get(health_handler))
        .nest("/api", api_routes)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            add_advisory_headers,
        ))
        .layer(cors)
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn envelope(state: &AppState, mut payload: Value) -> Value {
    if let Some(map) = payload.as_object_mut() {
        map.insert("advisory".into(), json!(ADVISORY_NOTICE));
        map.insert("timestamp".into(), json!(Utc::now().to_rfc3339()));
        if is_demo(&state.settings) {
            map.insert("data_mode".into(), json!(DEMO_LABEL));
        }
    }
    payload
}

fn unavailable_prediction(weather: &Value, satellite: &Value) -> Value {
    json!({
        "hazard_index": Value::Null,
        "risk_category": Value::Null,
        "flood_index": Value::Null,
        "flood_risk_category": Value::Null,
        "key_risk_factors": Value::Null,
        "top_factors": {},
        "shap_values": {},
        "status": "NO_DATA",
        "reason": "No observed rainfall available; a hazard index is not computed from absent inputs.",
        "inputs": {
            "weather": weather.get("data_status").cloned().unwrap_or(Value::Null),
            "satellite": satellite.get("data_status").cloned().unwrap_or(Value::Null),
        }
    })
}

async fn root_handler(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "system": "LANDSAFE-NER",
        "description": "Advisory landslide and multi-hazard monitoring, Northeast India",
        "advisory_notice": ADVISORY_NOTICE,
        "academic_prototype_disclaimer": state.settings.prototype_disclaimer,
        "mode": state.settings.landsafe_mode.as_str(),
        "api_docs": "/docs",
        "api_prefix": "/api",
        "status": "operational",
    }))
}

async fn health_handler(State(state): State<Arc<AppState>>) -> Json<Value> {
    let db_ok = state.db.ping().await;
    let model_loaded = state.ml_engine.is_some();
    let status = if db_ok && model_loaded {
        "healthy"
    } else {
        "degraded"
    };
    Json(json!({
        "status": status,
        "service": "LANDSAFE-NER API",
        "mode": state.settings.landsafe_mode.as_str(),
        "checks": {
            "database": db_ok,
            "model_loaded": model_loaded,
        }
    }))
}

#[derive(Debug, Deserialize)]
struct LocationsQuery {
    state: Option<String>,
    district: Option<String>,
    risk: Option<String>,
}

async fn get_locations(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LocationsQuery>,
) -> Result<Json<Value>, AppError> {
    if q.risk.is_some() {
        return Err(AppError::UnprocessableEntity(
            "The 'risk' filter is not supported yet.".to_string(),
        ));
    }
    let filtered: Vec<Value> = state
        .locations
        .iter()
        .filter(|loc| {
            if let Some(ref st) = q.state {
                let ls = loc.get("state").and_then(Value::as_str).unwrap_or("");
                if !ls.eq_ignore_ascii_case(st) {
                    return false;
                }
            }
            if let Some(ref dist) = q.district {
                let ld = loc.get("district").and_then(Value::as_str).unwrap_or("");
                if !ld.eq_ignore_ascii_case(dist) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();
    Ok(Json(Value::Array(filtered)))
}

async fn get_state_district_hierarchy(
    State(state): State<Arc<AppState>>,
) -> Json<Vec<StateDistrictHierarchyItem>> {
    struct Accum {
        districts: BTreeSet<String>,
        total_locations: usize,
        hazard_monitoring_active: bool,
    }
    let mut map: BTreeMap<String, Accum> = BTreeMap::new();
    for loc in &state.locations {
        let st = loc
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("Unknown")
            .to_string();
        let dist = loc
            .get("district")
            .and_then(Value::as_str)
            .unwrap_or(&st)
            .to_string();
        let active = loc.get("coverage_tier").and_then(Value::as_str)
            == Some("FULL_HAZARD_MONITORING")
            || loc.get("has_prediction").and_then(Value::as_bool) == Some(true);
        let entry = map.entry(st).or_insert_with(|| Accum {
            districts: BTreeSet::new(),
            total_locations: 0,
            hazard_monitoring_active: false,
        });
        entry.districts.insert(dist);
        entry.total_locations += 1;
        if active {
            entry.hazard_monitoring_active = true;
        }
    }

    let items = map
        .into_iter()
        .map(|(st, acc)| StateDistrictHierarchyItem {
            state: st,
            districts: acc.districts.into_iter().collect(),
            total_locations: acc.total_locations,
            hazard_monitoring_active: acc.hazard_monitoring_active,
        })
        .collect();
    Json(items)
}

async fn get_location_detail(
    State(state): State<Arc<AppState>>,
    Path(loc_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let loc = find_location_by_id(&state.locations, loc_id)?.clone();
    let lat = loc.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
    let lon = loc.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);

    let (weather, satellite) = tokio::join!(
        state.weather_service.fetch_live_weather(lat, lon),
        state.satellite_service.get_satellite_observation(&loc),
    );

    let mut prediction = if let (Some(engine), Some(input)) = (
        state.ml_engine.as_ref(),
        build_loc_with_weather_and_sat(&loc, &weather, &satellite),
    ) {
        let out = predict_risk(engine, &input)?;
        serde_json::to_value(out).unwrap_or_else(|_| unavailable_prediction(&weather, &satellite))
    } else {
        unavailable_prediction(&weather, &satellite)
    };

    if prediction.get("status").and_then(Value::as_str) == Some("NO_DATA")
        && satellite.get("status").and_then(Value::as_str) == Some("FRESH")
    {
        if let Some(sat_veg) = satellite.get("vegetation_index").and_then(Value::as_f64) {
            let sat_bare = satellite
                .get("bare_soil_pct")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let sat_fire = satellite
                .get("fire_detected")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let slope = loc.get("slope").and_then(Value::as_f64).unwrap_or(0.0);
            let slope_score = ((slope - 5.0) / 40.0).clamp(0.0, 1.0);
            let veg_risk = (1.0 - sat_veg).max(0.0);
            let bare_risk = sat_bare / 100.0;
            let fire_boost = if sat_fire { 0.15 } else { 0.0 };
            let sat_hazard = round_even(
                ((slope_score * 0.40) + (veg_risk * 0.25) + (bare_risk * 0.20) + fire_boost)
                    .min(0.95),
                3,
            );
            let cat = if sat_hazard >= 0.60 {
                "High"
            } else if sat_hazard >= 0.35 {
                "Moderate"
            } else {
                "Low"
            };
            let weather_inp = prediction
                .get("inputs")
                .and_then(|i| i.get("weather"))
                .cloned()
                .unwrap_or_else(|| json!({}));
            if let Some(obj) = prediction.as_object_mut() {
                obj.insert("hazard_index".into(), json!(sat_hazard));
                obj.insert("risk_category".into(), json!(cat));
                obj.insert("status".into(), json!("DEGRADED"));
                obj.insert(
                    "reason".into(),
                    json!("Weather unavailable (429/offline). Risk estimated from satellite + terrain only."),
                );
                obj.insert(
                    "inputs".into(),
                    json!({
                        "weather": weather_inp,
                        "satellite": {
                            "status": "FRESH",
                            "source": satellite.get("source").and_then(Value::as_str).unwrap_or("Sentinel-2"),
                        }
                    }),
                );
                obj.insert(
                    "top_factors".into(),
                    json!({
                        "slope": round_even(slope_score, 3),
                        "low_vegetation": round_even(veg_risk, 3),
                        "bare_soil": round_even(bare_risk, 3),
                        "fire_detected": sat_fire,
                    }),
                );
            }
        }
    }

    let threshold_alert = state
        .alert_service
        .evaluate_threshold_breach(Some(&state.db), &loc, &weather, &prediction, false)
        .await;

    Ok(Json(envelope(
        &state,
        json!({
            "location": loc,
            "weather": weather,
            "satellite": satellite,
            "prediction": prediction,
            "threshold_alert": threshold_alert,
            "disclaimer": state.settings.prototype_disclaimer,
        }),
    )))
}

async fn get_district_weather(
    State(state): State<Arc<AppState>>,
    Path(district_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let rec =
        weather_reconciliation::get_reconciled_district_weather(&state.db, district_id, false)
            .await?;
    Ok(Json(envelope(&state, rec)))
}

async fn get_district_asi(
    State(state): State<Arc<AppState>>,
    Path(district_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let asi =
        weather_reconciliation::compute_district_asi(&state.db, district_id, None, false).await?;
    Ok(Json(envelope(
        &state,
        json!({
            "district_id": district_id,
            "antecedent_saturation_index": asi,
            "decay_factor": 0.85,
            "window_days": 10,
        }),
    )))
}

async fn get_weather(
    State(state): State<Arc<AppState>>,
    Path((lat, lon)): Path<(f64, f64)>,
) -> Result<Json<Value>, AppError> {
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return Err(AppError::UnprocessableEntity(
            "Latitude must be in [-90, 90] and Longitude in [-180, 180].".to_string(),
        ));
    }
    Ok(Json(
        state.weather_service.fetch_live_weather(lat, lon).await,
    ))
}

fn predict_req_to_input(p: &PredictRequest) -> LandslideInput {
    LandslideInput {
        rainfall_1h: Some(p.rainfall_1h),
        rainfall_24h: Some(p.rainfall_24h),
        rainfall_7d_cumulative: Some(p.rainfall_7d_cumulative),
        rainfall_intensity: Some(p.rainfall_intensity),
        slope: Some(p.slope),
        elevation: Some(p.elevation),
        distance_road: Some(p.distance_road),
        distance_river: Some(p.distance_river),
        historical_landslides: Some(p.historical_landslides),
        snow_cover_pct: Some(p.snow_cover_pct),
        snowmelt_rate: Some(p.snowmelt_rate),
        bare_soil_pct: Some(p.bare_soil_pct),
        vegetation_index: Some(p.vegetation_index),
        latitude: Some(p.latitude),
        longitude: Some(p.longitude),
        soil_type: Some(p.soil_type.clone()),
        land_cover: Some(p.land_cover.clone()),
        geology: Some(p.geology.clone()),
        aspect: Some(p.aspect.clone()),
        farm_change_flag: Some(p.farm_change_flag),
        is_1893_seismic_zone: None,
    }
}

async fn predict_custom_landslide(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<PredictRequest>,
) -> Result<Json<Value>, AppError> {
    payload.validate()?;
    let engine = state
        .ml_engine
        .as_ref()
        .ok_or_else(|| AppError::ServiceUnavailable("ML model is not loaded.".to_string()))?;
    let input = predict_req_to_input(&payload);
    let res = predict_risk(engine, &input)?;
    Ok(Json(json!({
        "hazard_index": res.hazard_index,
        "risk_category": res.risk_category,
        "flood_index": res.flood_index,
        "flood_risk_category": res.flood_risk_category,
        "key_risk_factors": res.key_risk_factors,
        "factor_of_safety": res.factor_of_safety,
        "model_uncertainty": res.model_uncertainty,
        "calibration": res.calibration,
        "top_factors": res.top_factors,
        "shap_values": res.shap_values,
        "disclaimer": state.settings.prototype_disclaimer,
        "timestamp": Utc::now().to_rfc3339(),
    })))
}

async fn predict_custom_flood(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<PredictRequest>,
) -> Result<Json<Value>, AppError> {
    payload.validate()?;
    let engine = state
        .ml_engine
        .as_ref()
        .ok_or_else(|| AppError::ServiceUnavailable("ML model is not loaded.".to_string()))?;
    let input = predict_req_to_input(&payload);
    let res = predict_risk(engine, &input)?;
    Ok(Json(envelope(
        &state,
        json!({
            "flood_index": res.flood_index,
            "flood_risk_category": res.flood_risk_category,
            "calibration": res.calibration,
            "index_note": res.index_note,
            "disclaimer": state.settings.prototype_disclaimer,
        }),
    )))
}

async fn get_location_risk(
    State(state): State<Arc<AppState>>,
    Path(loc_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let loc = find_location_by_id(&state.locations, loc_id)?;
    let lat = loc.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
    let lon = loc.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);

    let (weather, satellite) = tokio::join!(
        state.weather_service.fetch_live_weather(lat, lon),
        state.satellite_service.get_satellite_observation(loc),
    );
    let weather_status = weather
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let district_name = loc
        .get("district")
        .or_else(|| loc.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("District");
    let loc_name = loc
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(district_name);
    let state_name = loc.get("state").and_then(Value::as_str).unwrap_or("India");

    let input_opt = if matches!(weather_status.as_str(), "OFFLINE" | "NO_DATA") {
        None
    } else {
        build_loc_with_weather_and_sat(loc, &weather, &satellite)
    };

    if let (Some(engine), Some(input)) = (state.ml_engine.as_ref(), input_opt) {
        let res = predict_risk(engine, &input)?;
        return Ok(Json(envelope(
            &state,
            json!({
                "location_id": loc_id,
                "name": loc_name,
                "state": state_name,
                "district": district_name,
                "hazard_index": res.hazard_index,
                "risk_category": res.risk_category,
                "calibration": res.calibration,
                "index_note": res.index_note,
                "key_risk_factors": res.key_risk_factors,
                "top_factors": res.top_factors,
                "inputs": {
                    "weather": weather.get("data_status").cloned().unwrap_or(Value::Null),
                    "satellite": satellite.get("data_status").cloned().unwrap_or(Value::Null),
                },
                "disclaimer": state.settings.prototype_disclaimer,
            }),
        )));
    }

    let mut unavail = unavailable_prediction(&weather, &satellite);
    if let Some(m) = unavail.as_object_mut() {
        m.insert("location_id".into(), json!(loc_id));
        m.insert("name".into(), json!(loc_name));
        m.insert("state".into(), json!(state_name));
        m.insert("district".into(), json!(district_name));
        m.insert(
            "disclaimer".into(),
            json!(state.settings.prototype_disclaimer),
        );
    }
    Ok(Json(envelope(&state, unavail)))
}

async fn get_satellite_info(
    State(state): State<Arc<AppState>>,
    Path(loc_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let loc = find_location_by_id(&state.locations, loc_id)?;
    let sat = state.satellite_service.get_satellite_observation(loc).await;
    let loc_name = loc.get("name").and_then(Value::as_str).unwrap_or("");
    let state_name = loc.get("state").and_then(Value::as_str).unwrap_or("");
    let dist_name = loc
        .get("district")
        .and_then(Value::as_str)
        .unwrap_or(state_name);

    Ok(Json(json!({
        "location_id": loc_id,
        "location_name": loc_name,
        "district": dist_name,
        "state": state_name,
        "snow_cover_pct": sat.get("snow_cover_pct").cloned().unwrap_or(Value::Null),
        "snowmelt_rate": sat.get("snowmelt_rate").cloned().unwrap_or(Value::Null),
        "bare_soil_pct": sat.get("bare_soil_pct").cloned().unwrap_or(Value::Null),
        "vegetation_index": sat.get("vegetation_index").cloned().unwrap_or(Value::Null),
        "farm_change_flag": sat.get("farm_change_flag").cloned().unwrap_or(Value::Null),
        "flood_extent_flag": sat.get("flood_extent_flag").cloned().unwrap_or(Value::Null),
        "fire_detected": sat.get("fire_detected").cloned().unwrap_or(Value::Null),
        "bhoonidhi_scene": sat.get("bhoonidhi_scene").cloned().unwrap_or(Value::Null),
        "source": sat.get("source").cloned().unwrap_or(Value::Null),
        "last_updated": sat.get("last_updated").cloned().unwrap_or(Value::Null),
        "disclaimer": ADVISORY_NOTICE,
    })))
}

async fn get_satellite_layer_metadata() -> Json<Value> {
    Json(get_available_layers())
}

#[derive(Debug, Deserialize)]
struct AlertsQuery {
    #[serde(default = "default_alert_limit")]
    limit: i64,
}
fn default_alert_limit() -> i64 {
    10
}

async fn list_alerts(
    State(state): State<Arc<AppState>>,
    Query(q): Query<AlertsQuery>,
) -> Result<Json<Vec<Value>>, AppError> {
    if q.limit <= 0 {
        return Err(AppError::UnprocessableEntity(
            "Query parameter 'limit' must be greater than 0.".to_string(),
        ));
    }
    let safe_limit = (q.limit as usize).min(100);
    Ok(Json(
        state
            .alert_service
            .get_recent_alerts(Some(&state.db), safe_limit)
            .await,
    ))
}

#[derive(Debug, Deserialize)]
struct JwtClaims {
    #[serde(default)]
    sub: String,
    #[serde(default)]
    exp: usize,
}

fn is_alert_write_authorized(state: &AppState, headers: &HeaderMap) -> bool {
    if let Some(x_api_key) = headers.get("x-api-key").and_then(|v| v.to_str().ok()) {
        let expected = state.settings.alert_admin_key.as_bytes();
        let cand = x_api_key.as_bytes();
        if !expected.is_empty() && expected.len() == cand.len() && bool::from(expected.ct_eq(cand))
        {
            return true;
        }
    }
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        {
            let secret = &state.settings.jwt_secret_key;
            if !secret.is_empty() {
                if let Ok(dec_key) = DecodingKey::from_secret(secret.as_bytes()) {
                    let val = Validation::new(Algorithm::HS256);
                    if let Ok(data) = decode::<JwtClaims>(token.trim(), &dec_key, &val) {
                        let _ = (&data.claims.sub, data.claims.exp);
                        return true;
                    }
                }
            }
        }
    }
    false
}

async fn create_new_alert(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<AlertCreateRequest>,
) -> Result<(StatusCode, Json<Value>), AppError> {
    if !is_alert_write_authorized(&state, &headers) {
        return Err(AppError::ServiceUnavailable(
            WRITE_DISABLED_REASON.to_string(),
        ));
    }
    const SEVERITIES: [&str; 10] = [
        "INFO", "LOW", "ADVISORY", "WATCH", "MODERATE", "HIGH", "WARNING", "SEVERE", "CRITICAL",
        "EXTREME",
    ];
    if !SEVERITIES.contains(&payload.severity.trim().to_ascii_uppercase().as_str()) {
        return Err(AppError::UnprocessableEntity(
            "Unknown severity.".to_string(),
        ));
    }
    let loc_name = payload.location_name.as_deref().unwrap_or("District");
    let st_name = payload.state.as_deref().unwrap_or("India");
    let alert = state
        .alert_service
        .create_alert(
            Some(&state.db),
            CreateAlertInput {
                location_id: payload.location_id,
                location_name: loc_name,
                state: st_name,
                hazard_type: &payload.hazard_type,
                severity: &payload.severity,
                title: &payload.title,
                message: &payload.message,
                inputs: None,
            },
        )
        .await;
    Ok((StatusCode::CREATED, Json(alert)))
}

async fn stream_hazard_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let stream = stream::unfold(0_usize, move |tick| {
        let st = Arc::clone(&state);
        async move {
            if tick >= 120 {
                return None;
            }
            if tick > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(15)).await;
            }
            let alerts = st.alert_service.get_recent_alerts(Some(&st.db), 10).await;
            let data = json!({
                "timestamp": Utc::now().to_rfc3339(),
                "active_alerts": alerts.len(),
                "alerts": alerts,
                "advisory": ADVISORY_NOTICE,
            });
            let ev = Event::default()
                .event("alert_update")
                .data(data.to_string());
            Some((Ok(ev), tick + 1))
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn get_history(
    State(state): State<Arc<AppState>>,
    Path(loc_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    let loc = find_location_by_id(&state.locations, loc_id)?;
    let lat = loc.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
    let lon = loc.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);
    let weather = state.weather_service.fetch_live_weather(lat, lon).await;

    let db_dist_id = resolve_db_district_id(loc, &state.db, &state.locations).await;
    let asi_val = weather_reconciliation::compute_district_asi(&state.db, db_dist_id, None, false)
        .await
        .unwrap_or(None);

    let since = Utc::now() - chrono::Duration::days(30);
    let obs_rows = state
        .db
        .fetch_district_weather_window(db_dist_id, since, Some(false))
        .await
        .unwrap_or_default();
    let db_history: Vec<Value> = obs_rows
        .into_iter()
        .take(14)
        .map(|r| {
            json!({
                "observation_time": r.observation_time.to_rfc3339(),
                "source_id": r.source_id,
                "rainfall_1h_mm": r.rainfall_1h_mm,
                "rainfall_24h_mm": r.rainfall_24h_mm,
                "temperature_c": r.temperature_c,
                "quality_flag": r.quality_flag,
            })
        })
        .collect();

    let eq_rows = state.db.recent_earthquakes(100).await.unwrap_or_default();
    let nearby: Vec<Value> = eq_rows
        .into_iter()
        .filter(|e| {
            e.latitude >= lat - 3.0
                && e.latitude <= lat + 3.0
                && e.longitude >= lon - 3.0
                && e.longitude <= lon + 3.0
        })
        .take(10)
        .map(|e| {
            json!({
                "id": e.id,
                "hazard_type": e.hazard_type,
                "magnitude": e.magnitude,
                "depth_km": e.depth_km,
                "event_time": e.event_time.to_rfc3339(),
                "source": e.source,
            })
        })
        .collect();

    Ok(Json(envelope(
        &state,
        json!({
            "location_id": loc_id,
            "name": loc.get("name"),
            "rainfall_trend_7d": weather.get("rainfall_trend_7d").cloned().unwrap_or_else(|| json!([])),
            "db_observations": db_history,
            "antecedent_saturation_index": asi_val,
            "nearby_hazard_events": nearby,
            "data_status": weather.get("data_status").cloned().unwrap_or(Value::Null),
            "disclaimer": state.settings.prototype_disclaimer,
        }),
    )))
}

async fn run_simulation(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<SimulationRequest>,
) -> Result<Json<Value>, AppError> {
    payload.validate()?;
    let target_id = payload.location_id.unwrap_or(1);
    let loc = find_location_by_id(&state.locations, target_id)?;
    let lat = loc.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
    let lon = loc.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);

    let weather = state.weather_service.fetch_for_simulation(lat, lon).await;
    let obs = weather.get("observed").and_then(Value::as_object);
    let mut base = location_to_input(loc);
    let r1 = obs
        .and_then(|o| o.get("rainfall_1h"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let r24 = obs
        .and_then(|o| o.get("rainfall_24h"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let r7 = obs
        .and_then(|o| o.get("rainfall_7d_cumulative"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    base.rainfall_1h = Some(r1);
    base.rainfall_24h = Some(r24);
    base.rainfall_7d_cumulative = Some(r7);
    base.rainfall_intensity = Some(r1);

    let engine = state
        .ml_engine
        .as_ref()
        .ok_or_else(|| AppError::ServiceUnavailable("ML model is not loaded.".to_string()))?;
    let sim = simulate_scenario(
        engine,
        &base,
        payload.rainfall_24h_delta,
        payload.slope_override,
        payload.snowmelt_rate_override,
        payload.bare_soil_pct_override,
        payload.farm_change_flag_override,
    )?;

    Ok(Json(json!({
        "original_hazard_index": sim.original_hazard_index,
        "simulated_hazard_index": sim.simulated_hazard_index,
        "original_risk_category": sim.original_risk_category,
        "simulated_risk_category": sim.simulated_risk_category,
        "delta_index": sim.delta_index,
        "simulated_flood_index": sim.simulated_flood_index,
        "simulated_flood_category": sim.simulated_flood_category,
        "factor_changes": sim.factor_changes,
        "disclaimer": state.settings.prototype_disclaimer,
    })))
}

async fn run_interactive_simulation(
    State(state): State<Arc<AppState>>,
    Json(payload): Json<SimulateWhatIfRequest>,
) -> Result<Json<Value>, AppError> {
    payload.validate()?;
    let res = simulate_interactive(
        payload.rainfall_intensity,
        payload.soil_moisture,
        payload.slope,
        payload.earthquake_magnitude,
        payload.vegetation_cover,
        payload.duration,
    )?;
    Ok(Json(json!({
        "probability": res.probability,
        "hazard_index": res.hazard_index,
        "risk_level": res.risk_level,
        "risk_category": res.risk_category,
        "shap_values": res.shap_values,
        "contributions": res.contributions,
        "disclaimer": state.settings.prototype_disclaimer,
        "timestamp": Utc::now().to_rfc3339(),
    })))
}

async fn subscribe_notifications(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    OptionalPeer(peer): OptionalPeer,
    Json(payload): Json<NotificationSubscribeRequest>,
) -> Result<Json<Value>, AppError> {
    let client_ip = RateLimiter::client_ip(&headers, peer);
    state
        .rate_limiter
        .check_and_record("subscribe", &client_ip, 5, 3600)?;

    let e164 = normalize_phone(&payload.phone_number)?;
    let res = state
        .notification_service
        .subscribe_phone(
            &state.db,
            &e164,
            payload.district.as_deref(),
            payload.name.as_deref(),
        )
        .await?;
    let mut obj = res.as_object().cloned().unwrap_or_default();
    obj.insert("success".into(), json!(true));
    obj.insert(
        "message".into(),
        json!(format!(
            "Successfully registered {} for alerts in {}",
            e164,
            payload.district.as_deref().unwrap_or("All Districts")
        )),
    );
    Ok(Json(Value::Object(obj)))
}

async fn request_unsubscribe_code(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    OptionalPeer(peer): OptionalPeer,
    Json(payload): Json<NotificationUnsubscribeRequest>,
) -> Result<Json<Value>, AppError> {
    let client_ip = RateLimiter::client_ip(&headers, peer);
    state
        .rate_limiter
        .check_and_record("otp_ip", &client_ip, 5, 3600)?;
    let e164 = normalize_phone(&payload.phone_number)?;
    state
        .rate_limiter
        .check_and_record("otp_phone", &e164, 3, 3600)?;

    let code = format!("{:06}", rand::random_range(0..1_000_000));
    if state.otps.len() >= 1000 {
        state
            .otps
            .retain(|_, (_, created, _)| created.elapsed().as_secs() <= 600);
    }
    state
        .otps
        .insert(e164.clone(), (code.clone(), std::time::Instant::now(), 0));
    state
        .notification_service
        .send_code(&state.settings, &e164, &code)
        .await?;
    Ok(Json(json!({ "success": true, "message": "Code sent." })))
}

fn check_code(state: &AppState, phone: &str, code: &str) -> bool {
    let Some(mut entry) = state.otps.get_mut(phone) else {
        return false;
    };
    let (expected, created, attempts) = &mut *entry;
    if created.elapsed().as_secs() > 600 || *attempts >= 5 {
        drop(entry);
        state.otps.remove(phone);
        return false;
    }
    *attempts += 1;
    let ok = bool::from(expected.as_bytes().ct_eq(code.as_bytes()));
    drop(entry);
    if ok {
        state.otps.remove(phone);
    }
    ok
}

async fn unsubscribe_notifications(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    OptionalPeer(peer): OptionalPeer,
    Json(payload): Json<NotificationUnsubscribeRequest>,
) -> Result<Json<Value>, AppError> {
    let client_ip = RateLimiter::client_ip(&headers, peer);
    state
        .rate_limiter
        .check_and_record("unsubscribe", &client_ip, 10, 3600)?;

    let e164 = normalize_phone(&payload.phone_number)?;
    if !check_code(&state, &e164, payload.code.as_deref().unwrap_or("")) {
        return Err(AppError::Unauthorized(
            "Invalid or expired code.".to_string(),
        ));
    }
    let found = state
        .notification_service
        .unsubscribe_phone(&state.db, &e164)
        .await?;
    Ok(Json(json!({
        "success": found,
        "message": if found { "Unsubscribed." } else { "This number was not subscribed." },
    })))
}

#[derive(Debug, Deserialize)]
struct LogQuery {
    #[serde(default = "default_log_limit")]
    limit: usize,
}
fn default_log_limit() -> usize {
    50
}

async fn get_recent_notifications(
    State(state): State<Arc<AppState>>,
    Query(q): Query<LogQuery>,
) -> Json<Value> {
    let logs = state
        .notification_service
        .get_notification_log(q.limit.clamp(1, 50), true)
        .await;
    let total = logs.len();
    Json(json!({
        "notifications": logs,
        "total_dispatched": total,
        "demo_mode": is_demo_delivery(&state.settings),
        "disclaimer": state.settings.prototype_disclaimer,
    }))
}

async fn trigger_test_notification(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    OptionalPeer(peer): OptionalPeer,
    Json(payload): Json<NotificationTestRequest>,
) -> Result<Json<Value>, AppError> {
    let client_ip = RateLimiter::client_ip(&headers, peer);
    state
        .rate_limiter
        .check_and_record("notify_test", &client_ip, 10, 3600)?;

    let e164 = normalize_phone(&payload.phone_number)?;
    let x_api_key = headers.get("x-api-key").and_then(|v| v.to_str().ok());
    if !is_demo_delivery(&state.settings) && !is_admin_key(&state.settings, x_api_key) {
        return Err(AppError::Unauthorized(
            "Invalid or missing API key.".to_string(),
        ));
    }

    let result = state
        .notification_service
        .send_test_alert(
            &state.settings,
            &e164,
            Some(payload.district.as_deref().unwrap_or("Wayanad")),
        )
        .await;
    let st = result.get("status").and_then(Value::as_str).unwrap_or("");
    Ok(Json(json!({
        "success": matches!(st, "SENT" | "DEMO_DELIVERED"),
        "result": result,
        "demo_mode": is_demo_delivery(&state.settings),
    })))
}

async fn list_subscribers(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    require_admin(&state.settings, &headers)?;
    let subs = state
        .notification_service
        .get_subscribers(&state.db)
        .await?;
    Ok(Json(json!({
        "subscribers": subs,
        "count": subs.len(),
    })))
}

async fn get_evacuation_plan(
    State(state): State<Arc<AppState>>,
    Path(district_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let mut target: Option<&Value> = None;
    if let Ok(id_num) = district_id.parse::<i64>() {
        target = state
            .locations
            .iter()
            .find(|l| l.get("id").and_then(Value::as_i64) == Some(id_num));
    }
    if target.is_none() {
        target = state.locations.iter().find(|l| {
            l.get("name")
                .and_then(Value::as_str)
                .map(|n| n.eq_ignore_ascii_case(&district_id))
                .unwrap_or(false)
                || l.get("district")
                    .and_then(Value::as_str)
                    .map(|d| d.eq_ignore_ascii_case(&district_id))
                    .unwrap_or(false)
        });
    }
    let Some(loc) = target else {
        return Err(AppError::NotFound(format!(
            "Unknown location '{district_id}'. No evacuation plan was generated."
        )));
    };
    let mut plan = plan_evacuation_route(loc, &state.shelters);
    if let Some(m) = plan.as_object_mut() {
        m.insert(
            "disclaimer".into(),
            json!(state.settings.prototype_disclaimer),
        );
        m.insert("timestamp".into(), json!(Utc::now().to_rfc3339()));
    }
    Ok(Json(plan))
}

async fn get_memory_diagnostics(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AppError> {
    require_admin(&state.settings, &headers)?;

    let pid_val = std::process::id();
    let pid = Pid::from_u32(pid_val);
    let (rss_mb, vms_mb) = match System::new() {
        Ok(mut sys) => {
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&[pid]),
                true,
                ProcessRefreshKind::nothing().with_memory(),
            );
            match sys.process(pid) {
                Some(proc) => (
                    Some(round_even((proc.memory() as f64) / 1_048_576.0, 2)),
                    Some(round_even((proc.virtual_memory() as f64) / 1_048_576.0, 2)),
                ),
                None => (None, None),
            }
        }
        Err(_) => (None, None),
    };

    let (w_len, ls_len, s_len) = tokio::join!(
        state.weather_service.cache_len(),
        state.weather_service.last_success_len(),
        state.satellite_service.cache_len(),
    );

    Ok(Json(envelope(
        &state,
        json!({
            "process_memory": {
                "rss_mb": rss_mb,
                "vms_mb": vms_mb,
                "render_budget_mb": 512.0,
                "memory_pressure_pct": rss_mb.map(|r| round_even((r / 512.0) * 100.0, 1)),
            },
            "caches": {
                "weather_cache_entries": w_len,
                "last_success_entries": ls_len,
                "satellite_cache_entries": s_len,
                "locations_cached": state.locations.len(),
            },
            "ml_status": {
                "shap_explainer_loaded": state.ml_engine.is_some(),
            }
        }),
    )))
}

async fn get_ml_model_info(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(get_model_info(state.ml_engine.as_ref()))
}

async fn build_report_payload(state: &AppState, loc_id: i64) -> Result<Value, AppError> {
    let loc = find_location_by_id(&state.locations, loc_id)?;
    let lat = loc.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
    let lon = loc.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);

    let (weather, satellite) = tokio::join!(
        state.weather_service.fetch_live_weather(lat, lon),
        state.satellite_service.get_satellite_observation(loc),
    );
    let hazard = if let (Some(engine), Some(input)) = (
        state.ml_engine.as_ref(),
        build_loc_with_weather_and_sat(loc, &weather, &satellite),
    ) {
        let out = predict_risk(engine, &input)?;
        serde_json::to_value(out).unwrap_or_else(|_| unavailable_prediction(&weather, &satellite))
    } else {
        unavailable_prediction(&weather, &satellite)
    };

    let model_info = get_model_info(state.ml_engine.as_ref());
    let name = loc
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("District");
    let dist = loc.get("district").and_then(Value::as_str).unwrap_or("");
    let st = loc.get("state").and_then(Value::as_str).unwrap_or("");

    let report = envelope(
        state,
        json!({
            "title": format!("LANDSAFE-NER Hazard Assessment — {name}, {dist}, {st}"),
            "generated_at": Utc::now().to_rfc3339(),
            "advisory_notice": ADVISORY_NOTICE,
            "location_metadata": loc,
            "sources": {
                "weather": weather.get("data_status").cloned().unwrap_or(Value::Null),
                "satellite": satellite.get("data_status").cloned().unwrap_or(Value::Null),
                "model": model_info.get("calibration").cloned().unwrap_or_else(|| json!("UNCALIBRATED")),
            },
            "observed_weather": weather.get("observed").cloned().unwrap_or(Value::Null),
            "forecast": weather.get("forecast").cloned().unwrap_or(Value::Null),
            "satellite_observations": {
                "snow_cover_pct": satellite.get("snow_cover_pct").cloned().unwrap_or(Value::Null),
                "snowmelt_rate": satellite.get("snowmelt_rate").cloned().unwrap_or(Value::Null),
                "bare_soil_pct": satellite.get("bare_soil_pct").cloned().unwrap_or(Value::Null),
                "vegetation_index": satellite.get("vegetation_index").cloned().unwrap_or(Value::Null),
                "farm_change_flag": satellite.get("farm_change_flag").cloned().unwrap_or(Value::Null),
                "flood_extent_flag": satellite.get("flood_extent_flag").cloned().unwrap_or(Value::Null),
            },
            "hazard_assessment": {
                "hazard_index": hazard.get("hazard_index").cloned().unwrap_or(Value::Null),
                "risk_category": hazard.get("risk_category").cloned().unwrap_or(Value::Null),
                "flood_index": hazard.get("flood_index").cloned().unwrap_or(Value::Null),
                "factor_of_safety": hazard.get("factor_of_safety").cloned().unwrap_or(Value::Null),
                "model_uncertainty": hazard.get("model_uncertainty").cloned().unwrap_or(Value::Null),
                "calibration": hazard.get("calibration").and_then(Value::as_str).unwrap_or("UNCALIBRATED"),
                "note": hazard.get("index_note").or_else(|| hazard.get("reason")).cloned().unwrap_or(Value::Null),
                "attribution": hazard.get("top_factors").cloned().unwrap_or_else(|| json!({})),
            },
        }),
    );

    persist_report_record(&state.db, loc_id, &report).await;
    Ok(report)
}

async fn export_risk_report(
    State(state): State<Arc<AppState>>,
    Path(loc_id): Path<i64>,
) -> Result<Json<Value>, AppError> {
    Ok(Json(build_report_payload(&state, loc_id).await?))
}

async fn export_risk_report_pdf(
    State(state): State<Arc<AppState>>,
    Path(loc_id): Path<i64>,
) -> Result<Response, AppError> {
    let report = build_report_payload(&state, loc_id).await?;
    let pdf_bytes = generate_hazard_pdf(&report);
    let safe_name = report
        .get("location_metadata")
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("District")
        .replace(' ', "_");
    let disp = format!("attachment; filename=\"LANDSAFE_Report_{safe_name}.pdf\"");
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/pdf".to_string()),
            (header::CONTENT_DISPOSITION, disp),
        ],
        pdf_bytes,
    )
        .into_response())
}

async fn list_data_sources(State(state): State<Arc<AppState>>) -> Result<Json<Value>, AppError> {
    let rows = state.db.list_sources_with_health().await?;
    let results: Vec<Value> = rows
        .into_iter()
        .map(|(ds, h_opt)| {
            let rl = state.source_limiters.get(&ds.id).get_status();
            let verified = state.source_registry.is_verified(&ds.id);
            json!({
                "id": ds.id,
                "name": ds.name,
                "provider": ds.provider,
                "cadence_minutes": ds.cadence_minutes,
                "licence": ds.licence,
                "api_endpoint": ds.api_endpoint,
                "is_active": ds.is_active,
                "is_verified": verified,
                "health": {
                    "status": h_opt.as_ref().map(|h| h.status.as_str()).unwrap_or("UNKNOWN"),
                    "last_successful_fetch": h_opt.as_ref().and_then(|h| h.last_successful_fetch.map(|d| d.to_rfc3339())),
                    "last_attempt_status": h_opt.as_ref().and_then(|h| h.last_attempt_status.clone()),
                    "consecutive_failures": h_opt.as_ref().map(|h| h.consecutive_failures).unwrap_or(0),
                    "average_latency_ms": h_opt.as_ref().map(|h| h.average_latency_ms).unwrap_or(0.0),
                    "updated_at": h_opt.as_ref().and_then(|h| h.updated_at.map(|d| d.to_rfc3339())),
                },
                "rate_limit": rl,
            })
        })
        .collect();
    Ok(Json(envelope(
        &state,
        json!({
            "total_sources": results.len(),
            "sources": results,
        }),
    )))
}

async fn get_source_health(
    State(state): State<Arc<AppState>>,
    Path(source_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    let Some((ds, h_opt)) = state.db.get_source_health(&source_id).await? else {
        return Err(AppError::NotFound(format!(
            "Source '{source_id}' not found."
        )));
    };
    let rl = state.source_limiters.get(&ds.id).get_status();
    let verified = state.source_registry.is_verified(&ds.id);
    Ok(Json(envelope(
        &state,
        json!({
            "id": ds.id,
            "name": ds.name,
            "provider": ds.provider,
            "cadence_minutes": ds.cadence_minutes,
            "licence": ds.licence,
            "is_active": ds.is_active,
            "is_verified": verified,
            "health": {
                "status": h_opt.as_ref().map(|h| h.status.as_str()).unwrap_or("UNKNOWN"),
                "last_successful_fetch": h_opt.as_ref().and_then(|h| h.last_successful_fetch.map(|d| d.to_rfc3339())),
                "last_attempt_status": h_opt.as_ref().and_then(|h| h.last_attempt_status.clone()),
                "consecutive_failures": h_opt.as_ref().map(|h| h.consecutive_failures).unwrap_or(0),
                "average_latency_ms": h_opt.as_ref().map(|h| h.average_latency_ms).unwrap_or(0.0),
                "updated_at": h_opt.as_ref().and_then(|h| h.updated_at.map(|d| d.to_rfc3339())),
            },
            "rate_limit": rl,
        }),
    )))
}

async fn trigger_source_ingestion(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(source_id): Path<String>,
) -> Result<Json<Value>, AppError> {
    require_admin(&state.settings, &headers)?;
    let res = state.scheduler.trigger_now(&state.db, &source_id).await?;
    let failed = res.get("success").and_then(Value::as_bool) == Some(false)
        || matches!(
            res.get("status").and_then(Value::as_str),
            Some("ERROR" | "BLOCKED" | "OFFLINE")
        );
    if failed {
        let msg = res
            .get("error")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("Ingestion cycle failed for source '{source_id}'."));
        return Err(AppError::BadGateway(msg));
    }
    Ok(Json(envelope(&state, res)))
}
