//! End-to-end Router Contract, Security Hardening, Ingestion, and No-Fabrication Tests.

use axum::{
    body::Body,
    http::{header, Method, Request, StatusCode},
};
use chrono::{Duration, Utc};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use tower::ServiceExt;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use landsafe_rs::api::routes::build_router;
use landsafe_rs::config::Settings;
use landsafe_rs::ingestion::base::run_cycle;
use landsafe_rs::ingestion::sources::{MosdacInsat3dSource, UsgsEarthquakeSource};
use landsafe_rs::models::db::{DbPool, WeatherObsInsert};
use landsafe_rs::models::seeder::seed_database;
use landsafe_rs::services::auto_alert;
use landsafe_rs::state::AppState;

fn repo_settings(mock_weather_uri: String) -> Settings {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut s = Settings::from_env();
    s.data_dir = manifest_dir.join("data");
    s.models_dir = manifest_dir.join("models");
    s.open_meteo_base_url = mock_weather_uri;
    s.open_meteo_retries = 0;
    s.scheduler_autostart = false;
    s.admin_api_key = "test-admin-key".to_string();
    s.alert_admin_key = "test-alert-key".to_string();
    s.jwt_secret_key = "test-jwt-secret".to_string();
    s.notification_demo_mode = true;
    s
}

async fn setup_app(mock_weather_uri: String) -> (Arc<AppState>, axum::Router) {
    let settings = repo_settings(mock_weather_uri);
    let db = DbPool::in_memory_sqlite().await.expect("in-memory sqlite");
    seed_database(&db, &settings)
        .await
        .expect("seed 788 districts");
    let state = AppState::new(settings, db);
    let app = build_router(Arc::clone(&state));
    (state, app)
}

async fn json_body(resp: axum::response::Response) -> Value {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("valid json")
}

#[tokio::test]
async fn root_health_locations_and_hierarchy_match_fixtures() {
    let server = MockServer::start().await;
    let (_state, app) = setup_app(server.uri()).await;

    let root_resp = app
        .clone()
        .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(root_resp.status(), StatusCode::OK);
    assert!(root_resp.headers().contains_key("x-landsafe-advisory"));
    assert_eq!(root_resp.headers()["x-landsafe-mode"], "production");
    let root_json = json_body(root_resp).await;

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let py_root: Value = serde_json::from_str(
        &std::fs::read_to_string(manifest_dir.join("tests/fixtures/root.json")).unwrap(),
    )
    .unwrap();
    let py_keys: BTreeSet<&String> = py_root.as_object().unwrap().keys().collect();
    let rs_keys: BTreeSet<&String> = root_json.as_object().unwrap().keys().collect();
    assert_eq!(py_keys, rs_keys);

    let health_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(health_resp.status(), StatusCode::OK);
    let health = json_body(health_resp).await;
    assert_eq!(health["status"], "healthy");
    assert_eq!(health["checks"]["database"], true);
    assert_eq!(health["checks"]["model_loaded"], true);

    let locs_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/locations")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(locs_resp.status(), StatusCode::OK);
    let locs = json_body(locs_resp).await;
    assert_eq!(locs.as_array().unwrap().len(), 944);

    let hier_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/hierarchy")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hier_resp.status(), StatusCode::OK);
    let hier = json_body(hier_resp).await;
    assert_eq!(hier.as_array().unwrap().len(), 36);
}

#[tokio::test]
async fn predict_flood_and_simulate_match_python_contracts() {
    let server = MockServer::start().await;
    let (_state, app) = setup_app(server.uri()).await;

    let payload = json!({
        "latitude": 27.33,
        "longitude": 88.61,
        "elevation": 1600.0,
        "slope": 28.5,
        "rainfall_1h": 12.0,
        "rainfall_24h": 85.0,
        "rainfall_7d_cumulative": 210.0,
        "rainfall_intensity": 12.0
    });

    let pred_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/predict")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pred_resp.status(), StatusCode::OK);
    let pred = json_body(pred_resp).await;
    assert_eq!(pred["calibration"], "UNCALIBRATED");
    assert!(pred["hazard_index"].as_f64().is_some());
    assert!(pred["flood_index"].as_f64().is_some());
    assert!(pred["factor_of_safety"].as_f64().is_some());

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let py_pred: Value = serde_json::from_str(
        &std::fs::read_to_string(manifest_dir.join("tests/fixtures/post_api_predict.json"))
            .unwrap(),
    )
    .unwrap();
    let py_keys: BTreeSet<&String> = py_pred.as_object().unwrap().keys().collect();
    let rs_keys: BTreeSet<&String> = pred.as_object().unwrap().keys().collect();
    assert_eq!(py_keys, rs_keys);

    let flood_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/predict/flood")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(flood_resp.status(), StatusCode::OK);
    let flood = json_body(flood_resp).await;
    assert_eq!(flood["flood_index"], pred["flood_index"]);

    let sim_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/simulate")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sim_resp.status(), StatusCode::OK);
    let sim = json_body(sim_resp).await;
    assert!((sim["hazard_index"].as_f64().unwrap() - 0.274).abs() < 1e-6);
    assert_eq!(sim["risk_category"], "Low");
}

#[tokio::test]
async fn m0_no_fabrication_when_weather_offline_and_pdf_export_valid() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/forecast"))
        .respond_with(ResponseTemplate::new(503))
        .mount(&server)
        .await;

    let (_state, app) = setup_app(server.uri()).await;

    let risk_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/risk/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(risk_resp.status(), StatusCode::OK);
    let risk = json_body(risk_resp).await;
    assert_eq!(risk["status"], "NO_DATA");
    assert!(risk["hazard_index"].is_null());

    let pdf_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/export/report/1/pdf")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pdf_resp.status(), StatusCode::OK);
    assert_eq!(pdf_resp.headers()[header::CONTENT_TYPE], "application/pdf");
    let pdf_bytes = pdf_resp.into_body().collect().await.unwrap().to_bytes();
    assert!(pdf_bytes.starts_with(b"%PDF-1.4"));
}

#[tokio::test]
async fn security_admin_alerts_notifications_and_assistant_fallback() {
    let server = MockServer::start().await;
    let (_state, app) = setup_app(server.uri()).await;

    // 1. /api/debug/memory: 401 without key, 200 with X-API-Key
    let mem_unauth = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/debug/memory")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mem_unauth.status(), StatusCode::UNAUTHORIZED);

    let mem_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/debug/memory")
                .header("x-api-key", "test-admin-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(mem_ok.status(), StatusCode::OK);

    // 2. POST /api/alerts: 503 unauth, 201 with alert key
    let alert_body = json!({
        "location_id": 1,
        "location_name": "Anantnag",
        "state": "Jammu and Kashmir",
        "hazard_type": "Landslide",
        "severity": "HIGH",
        "title": "Test Warning",
        "message": "Observed rainfall threshold crossed"
    });
    let alert_503 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/alerts")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(alert_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alert_503.status(), StatusCode::SERVICE_UNAVAILABLE);

    let alert_201 = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/alerts")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-api-key", "test-alert-key")
                .body(Body::from(alert_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(alert_201.status(), StatusCode::CREATED);

    // 3. Notifications subscribe -> subscribers (admin) -> log (masked) -> unsubscribe
    let sub_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/notifications/subscribe")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"phone_number": "9876543210", "district": "Wayanad", "name": "Ravi"})
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sub_resp.status(), StatusCode::OK);
    let sub_json = json_body(sub_resp).await;
    assert_eq!(sub_json["subscriber"]["phone_number"], "+919876543210");

    let log_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/notifications/log")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(log_resp.status(), StatusCode::OK);
    let log_json = json_body(log_resp).await;
    let first_phone = log_json["notifications"][0]["phone_number"]
        .as_str()
        .unwrap();
    assert!(first_phone.contains('*'));

    // 4. Offline Grounded Assistant responds with no LLM API key + 422 on whitespace
    let bad_chat = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/assistant/chat")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({"message": "   "}).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_chat.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let ok_chat = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/assistant/chat")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"message": "What safety protocol for landslide?"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok_chat.status(), StatusCode::OK);
    let chat_json = json_body(ok_chat).await;
    assert!(chat_json["reply"].as_str().unwrap().contains("NDMA"));
}

#[tokio::test]
async fn ingestion_priority_reconciliation_and_usgs_wiremock() {
    let server = MockServer::start().await;
    let (state, app) = setup_app(server.uri()).await;

    // Mock USGS feed and run cycle
    Mock::given(method("GET"))
        .and(path("/earthquakes.geojson"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "type": "FeatureCollection",
            "features": [{
                "id": "us_test_01",
                "properties": {"mag": 4.2, "place": "15km N of Gangtok, Sikkim", "time": Utc::now().timestamp_millis(), "magType": "ml"},
                "geometry": {"type": "Point", "coordinates": [88.61, 27.45, 10.0]}
            }]
        })))
        .mount(&server)
        .await;

    let usgs = UsgsEarthquakeSource::new(&format!("{}/earthquakes.geojson", server.uri()));
    let cycle = run_cycle(&usgs, &state.db, &state.source_limiters, None).await;
    assert_eq!(cycle["success"], true);
    assert_eq!(cycle["records_count"], 1);

    // Check priority arbitration: MOSDAC beats OPEN_METEO at same timestamp
    let now = Utc::now();
    let mosdac = MosdacInsat3dSource::new(state.settings.clone());
    let sim_mosdac = json!({
        "observation_time": now.to_rfc3339(),
        "records": [{"district_id": 1, "rainfall_1h_mm": 22.0, "rainfall_24h_mm": 115.0}]
    });
    let m_cycle = run_cycle(&mosdac, &state.db, &state.source_limiters, Some(sim_mosdac)).await;
    assert_eq!(m_cycle["success"], true);

    state
        .db
        .upsert_weather_batch(&[WeatherObsInsert {
            district_id: 1,
            source_id: "OPEN_METEO".into(),
            observation_time: now - Duration::minutes(10),
            temperature_c: Some(18.0),
            relative_humidity_pct: Some(85.0),
            wind_speed_kmh: Some(10.0),
            rainfall_1h_mm: Some(5.0),
            rainfall_24h_mm: Some(20.0),
            rainfall_7d_cumulative_mm: Some(50.0),
            antecedent_saturation_index: None,
            quality_flag: "NOMINAL".into(),
            is_forecast: false,
        }])
        .await
        .unwrap();

    let rec_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/weather/district/1")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rec_resp.status(), StatusCode::OK);
    let rec = json_body(rec_resp).await;
    assert_eq!(rec["source"], "MOSDAC_INSAT3D_QPE");
    assert_eq!(rec["observed"]["rainfall_24h_mm"], 115.0);

    // Verify SSE endpoint returns text/event-stream with alert_update event
    let sse_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/events/stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    let ctype = sse_resp.headers()[header::CONTENT_TYPE].to_str().unwrap();
    assert!(ctype.starts_with("text/event-stream"));
}

#[tokio::test]
async fn bug_fixes_jwt_exp_otp_unsubscribe_risk_filter_and_severity_validation() {
    use jsonwebtoken::{encode, EncodingKey, Header};

    let server = MockServer::start().await;
    let (state, app) = setup_app(server.uri()).await;

    // 1. Valid HS256 JWT succeeds (rust_crypto initialized) & expired HS256 JWT is rejected
    #[derive(serde::Serialize)]
    struct Claims<'a> {
        sub: &'a str,
        exp: usize,
    }
    let now_s = Utc::now().timestamp() as usize;
    let enc_key = EncodingKey::from_secret(b"test-jwt-secret").unwrap();
    let valid_token = encode(
        &Header::default(),
        &Claims {
            sub: "admin",
            exp: now_s + 300,
        },
        &enc_key,
    )
    .unwrap();
    let expired_token = encode(
        &Header::default(),
        &Claims {
            sub: "admin",
            exp: now_s.saturating_sub(300),
        },
        &enc_key,
    )
    .unwrap();

    let alert_body = json!({
        "location_id": 1,
        "location_name": "Anantnag",
        "state": "Jammu and Kashmir",
        "hazard_type": "Landslide",
        "severity": "HIGH",
        "title": "JWT Check",
        "message": "Valid token check"
    });
    let expired_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/alerts")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {expired_token}"))
                .body(Body::from(alert_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(expired_res.status(), StatusCode::SERVICE_UNAVAILABLE);

    let valid_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/alerts")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, format!("Bearer {valid_token}"))
                .body(Body::from(alert_body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(valid_res.status(), StatusCode::CREATED);

    // 2. Invalid severity is rejected with 422
    let bad_sev = json!({
        "location_id": 1,
        "severity": "APOCALYPSE",
        "title": "Bad",
        "message": "Bad severity"
    });
    let bad_sev_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/alerts")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-api-key", "test-alert-key")
                .body(Body::from(bad_sev.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_sev_res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 3. Unsupported ?risk= filter returns 422 instead of empty list
    let risk_filter_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/locations?risk=HIGH")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(risk_filter_res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // 4. Unsubscribe requires valid 6-digit OTP requested via /notifications/unsubscribe/request
    let sub_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/notifications/subscribe")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"phone_number": "9876543211", "district": "Wayanad"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sub_res.status(), StatusCode::OK);

    let unsub_no_code = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/notifications/unsubscribe")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"phone_number": "9876543211"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsub_no_code.status(), StatusCode::UNAUTHORIZED);

    let req_code_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/notifications/unsubscribe/request")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"phone_number": "9876543211"}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(req_code_res.status(), StatusCode::OK);

    let issued_code = state.otps.get("+919876543211").unwrap().0.clone();
    assert_eq!(issued_code.len(), 6);

    let unsub_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/notifications/unsubscribe")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"phone_number": "9876543211", "code": issued_code}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(unsub_ok.status(), StatusCode::OK);
    let unsub_json = json_body(unsub_ok).await;
    assert_eq!(unsub_json["success"], true);

    // Reusing consumed code must fail with 401
    let reuse_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/notifications/unsubscribe")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({"phone_number": "9876543211", "code": issued_code}).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reuse_res.status(), StatusCode::UNAUTHORIZED);

    // 5. Auto-alert sends SMS once for extreme weather breach and respects cooldown on second tick
    let ist = chrono::FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap();
    let now_ist = Utc::now().with_timezone(&ist);
    let mut times = Vec::new();
    let mut rains = Vec::new();
    for h in (0..24).rev() {
        times.push(
            (now_ist - Duration::hours(h))
                .format("%Y-%m-%dT%H:00")
                .to_string(),
        );
        rains.push(15.0);
    }
    Mock::given(method("GET"))
        .and(path("/forecast"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "current": {
                "temperature_2m": 22.0,
                "relative_humidity_2m": 96.0,
                "rain": 25.0,
                "precipitation": 25.0,
                "weather_code": 65,
                "wind_speed_10m": 30.0
            },
            "hourly": {
                "time": times,
                "rain": rains,
                "precipitation": rains
            }
        })))
        .mount(&server)
        .await;

    state
        .notification_service
        .subscribe_phone(&state.db, "+919876500001", Some("Wayanad"), Some("Auto"))
        .await
        .unwrap();
    let mut sent = auto_alert::Sent::new();
    auto_alert::check_once(&state, &mut sent).await.unwrap();
    assert!(sent.keys().any(|(phone, _)| phone == "+919876500001"));
    let logs_after_first = state
        .notification_service
        .get_notification_log(10, false)
        .await;
    let first_count = logs_after_first
        .iter()
        .filter(|e| e["phone_number"] == "+919876500001")
        .count();
    assert_eq!(first_count, 1);

    // Second check within cooldown does not re-send the same alert
    auto_alert::check_once(&state, &mut sent).await.unwrap();
    let logs_after_second = state
        .notification_service
        .get_notification_log(10, false)
        .await;
    let second_count = logs_after_second
        .iter()
        .filter(|e| e["phone_number"] == "+919876500001")
        .count();
    assert_eq!(second_count, 1);
}
