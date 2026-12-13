//! Every 30 minutes, checks subscribed districts and sends SMS on a threshold breach.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::services::alert_service::severity_rank;
use crate::services::ml_service::{build_loc_with_weather_and_sat, predict_risk};
use crate::state::AppState;

const CHECK_EVERY: Duration = Duration::from_secs(30 * 60);
const RESEND_AFTER: Duration = Duration::from_secs(4 * 60 * 60);

pub type Sent = HashMap<(String, i64), (Instant, i32)>;

pub async fn run(state: Arc<AppState>) {
    let mut sent = Sent::new();
    let mut ticker = tokio::time::interval(CHECK_EVERY);
    loop {
        ticker.tick().await;
        if let Err(e) = check_once(&state, &mut sent).await {
            tracing::warn!("Automatic alert check failed: {e}");
        }
    }
}

pub async fn check_once(state: &AppState, sent: &mut Sent) -> anyhow::Result<()> {
    let Some(engine) = state.ml_engine.as_ref() else {
        return Ok(());
    };
    let subs = state
        .notification_service
        .get_subscribers(&state.db)
        .await?;
    let text = |v: &Value, k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_lowercase()
    };
    let mut wanted: Vec<String> = subs.iter().map(|s| text(s, "district")).collect();
    wanted.sort();
    wanted.dedup();

    for district in wanted {
        // "All Districts" subscribers get the alerts of every district checked here.
        let Some(loc) = state
            .locations
            .iter()
            .find(|l| text(l, "district") == district)
        else {
            continue;
        };
        let lat = loc.get("latitude").and_then(Value::as_f64).unwrap_or(0.0);
        let lon = loc.get("longitude").and_then(Value::as_f64).unwrap_or(0.0);
        let (weather, satellite) = tokio::join!(
            state.weather_service.fetch_live_weather(lat, lon),
            state.satellite_service.get_satellite_observation(loc),
        );
        let Some(input) = build_loc_with_weather_and_sat(loc, &weather, &satellite) else {
            continue;
        };
        let risk = serde_json::to_value(predict_risk(engine, &input)?)?;
        let result = state
            .alert_service
            .evaluate_threshold_breach(Some(&state.db), loc, &weather, &risk, true)
            .await;
        let Some(level) = result.get("alert_level").and_then(Value::as_str) else {
            continue;
        };
        let rank = severity_rank(level);
        let loc_id = loc.get("id").and_then(Value::as_i64).unwrap_or(0);
        let score = (risk
            .get("hazard_index")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            * 100.0) as i64;
        let name = loc
            .get("district")
            .and_then(Value::as_str)
            .unwrap_or("District");

        for sub in &subs {
            let chosen = text(sub, "district");
            if chosen != district && chosen != "all districts" {
                continue;
            }
            let Some(phone) = sub.get("phone_number").and_then(Value::as_str) else {
                continue;
            };
            let key = (phone.to_string(), loc_id);
            if sent
                .get(&key)
                .is_some_and(|(at, old)| at.elapsed() < RESEND_AFTER && rank <= *old)
            {
                continue;
            }
            let res = state
                .notification_service
                .send_sms_alert(&state.settings, phone, name, level, score, None)
                .await;
            if res.get("status").and_then(Value::as_str) != Some("FAILED") {
                sent.insert(key, (Instant::now(), rank));
            }
        }
    }
    Ok(())
}
