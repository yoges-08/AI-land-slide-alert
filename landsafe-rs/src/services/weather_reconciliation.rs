//! Weather Reconciliation & Antecedent Saturation Index (ASI) Engine
//! (`backend/app/services/weather_reconciliation.py`).

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};

use crate::config::ADVISORY_NOTICE;
use crate::core::freshness::freshness_tier;
use crate::error::AppError;
use crate::ml::fos::round_even;
use crate::models::db::{DbPool, WeatherObsInsert, WeatherObsRow};

pub const WEATHER_SOURCE_PRIORITY: &[&str] =
    &["MOSDAC_INSAT3D_QPE", "NASA_GPM_IMERG", "OPEN_METEO"];
pub const DECAY_FACTOR: f64 = 0.85;

pub fn calculate_asi(daily_rainfall_past_10d: &[Option<f64>], decay: f64) -> Option<f64> {
    if daily_rainfall_past_10d.is_empty() {
        return None;
    }
    let mut total_asi = 0.0_f64;
    let mut valid_days = 0_usize;

    for (k_idx, r_opt) in daily_rainfall_past_10d.iter().take(10).enumerate() {
        let k = (k_idx + 1) as i32;
        if let Some(r_val) = r_opt {
            if r_val.is_finite() && *r_val >= 0.0 {
                total_asi += decay.powi(k) * (*r_val);
                valid_days += 1;
            }
        }
    }

    if valid_days == 0 {
        None
    } else {
        Some(round_even(total_asi, 2))
    }
}

pub async fn resolve_district_id(db: &DbPool, district_id: i64, by_lgd: bool) -> i64 {
    match db.resolve_district(district_id, by_lgd).await {
        Ok(Some(row)) => row.id,
        _ => district_id,
    }
}

pub async fn store_observations(
    db: &DbPool,
    records: &[WeatherObsInsert],
) -> Result<usize, AppError> {
    if records.is_empty() {
        return Ok(0);
    }
    db.upsert_weather_batch(records).await
}

pub async fn compute_district_asi(
    db: &DbPool,
    district_id: i64,
    ref_time: Option<DateTime<Utc>>,
    by_lgd: bool,
) -> Result<Option<f64>, AppError> {
    let target_id = resolve_district_id(db, district_id, by_lgd).await;
    let reference = ref_time.unwrap_or_else(Utc::now);
    let earliest = (reference - Duration::days(11))
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|n| n.and_utc())
        .unwrap_or(reference);

    let all_obs = db
        .fetch_district_weather_window(target_id, earliest, Some(false))
        .await?;

    let mut past_10d: Vec<Option<f64>> = Vec::with_capacity(10);
    for day_offset in 1..=10 {
        let target_date = (reference - Duration::days(day_offset)).date_naive();
        let candidates: Vec<&WeatherObsRow> = all_obs
            .iter()
            .filter(|o| {
                o.observation_time.date_naive() == target_date && o.rainfall_24h_mm.is_some()
            })
            .collect();

        let mut chosen: Option<&WeatherObsRow> = None;
        for preferred in WEATHER_SOURCE_PRIORITY {
            if let Some(m) = candidates.iter().find(|c| c.source_id == *preferred) {
                chosen = Some(*m);
                break;
            }
        }
        if chosen.is_none() {
            chosen = candidates.first().copied();
        }
        past_10d.push(chosen.and_then(|c| c.rainfall_24h_mm));
    }

    Ok(calculate_asi(&past_10d, DECAY_FACTOR))
}

pub async fn get_reconciled_district_weather(
    db: &DbPool,
    district_id: i64,
    by_lgd: bool,
) -> Result<Value, AppError> {
    let target_id = resolve_district_id(db, district_id, by_lgd).await;
    let since = Utc::now() - Duration::days(30);
    let recent_obs = db
        .fetch_district_weather_window(target_id, since, Some(false))
        .await?;

    if recent_obs.is_empty() {
        return Ok(json!({
            "district_id": district_id,
            "status": "NO_DATA",
            "source": "None",
            "observed": Value::Null,
            "antecedent_saturation_index": Value::Null,
            "advisory": ADVISORY_NOTICE,
            "timestamp": Utc::now().to_rfc3339(),
        }));
    }

    let max_time = recent_obs[0].observation_time;
    let active_candidates: Vec<&WeatherObsRow> = recent_obs
        .iter()
        .filter(|o| (max_time - o.observation_time).num_seconds().abs() <= 10_800)
        .collect();

    let mut chosen: Option<&WeatherObsRow> = None;
    for preferred in WEATHER_SOURCE_PRIORITY {
        if let Some(m) = active_candidates.iter().find(|o| {
            o.source_id == *preferred && (o.rainfall_24h_mm.is_some() || o.rainfall_1h_mm.is_some())
        }) {
            chosen = Some(*m);
            break;
        }
    }
    let chosen_obs = chosen
        .or_else(|| active_candidates.first().copied())
        .or_else(|| recent_obs.first());

    let asi_val = compute_district_asi(db, target_id, None, false).await?;

    let Some(obs) = chosen_obs else {
        return Ok(json!({
            "district_id": district_id,
            "status": "NO_DATA",
            "source": "None",
            "observed": Value::Null,
            "antecedent_saturation_index": Value::Null,
            "advisory": ADVISORY_NOTICE,
            "timestamp": Utc::now().to_rfc3339(),
        }));
    };

    let src_upper = obs.source_id.to_ascii_uppercase();
    let source_key = if src_upper.contains("MOSDAC") || src_upper.contains("INSAT") {
        "insat_3d_qpe"
    } else if src_upper.contains("GPM") || src_upper.contains("NASA") {
        "gpm_imerg"
    } else if src_upper.contains("OPEN_METEO") {
        "open_meteo"
    } else {
        obs.source_id.as_str()
    };

    let tier = freshness_tier(source_key, Some(obs.observation_time), None);

    Ok(json!({
        "district_id": district_id,
        "status": tier,
        "source": obs.source_id,
        "observed": {
            "observation_time": obs.observation_time.to_rfc3339(),
            "rainfall_1h_mm": obs.rainfall_1h_mm,
            "rainfall_24h_mm": obs.rainfall_24h_mm,
            "rainfall_7d_cumulative_mm": obs.rainfall_7d_cumulative_mm,
            "temperature_c": obs.temperature_c,
            "relative_humidity_pct": obs.relative_humidity_pct,
            "wind_speed_kmh": obs.wind_speed_kmh,
            "quality_flag": obs.quality_flag,
        },
        "antecedent_saturation_index": asi_val,
        "advisory": ADVISORY_NOTICE,
        "timestamp": Utc::now().to_rfc3339(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asi_decay_weights_match_0_85_formula() {
        assert_eq!(calculate_asi(&[], DECAY_FACTOR), None);
        assert_eq!(calculate_asi(&[None, None], DECAY_FACTOR), None);
        let asi = calculate_asi(&[Some(100.0), Some(50.0)], DECAY_FACTOR).expect("asi");
        // 0.85^1 * 100 + 0.85^2 * 50 = 85.0 + 36.125 = 121.125 -> round_even(2) = 121.12 or 121.13
        let expected = round_even(85.0 + 36.125, 2);
        assert!((asi - expected).abs() < 1e-6);
    }
}
