//! Base Ingestion Trait & Standardized Lifecycle (`backend/app/ingestion/base.py`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use std::time::Instant;
use thiserror::Error;

use crate::ingestion::rate_limiter::RateLimiterRegistry;
use crate::models::db::{DbPool, HazardEventRow, NewSatelliteObs, WeatherObsInsert};
use crate::services::weather_reconciliation;

#[derive(Debug, Error)]
pub enum IngestionError {
    #[error("{0}")]
    RateLimitExceeded(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Fetch(String),
    #[error("{0}")]
    Storage(String),
}

#[derive(Debug, Clone)]
pub struct OwnedSatObs {
    pub district_id: i64,
    pub source_id: String,
    pub granule_id: String,
    pub capture_time: DateTime<Utc>,
    pub snow_cover_fraction: Option<f64>,
    pub snowmelt_mm_day: Option<f64>,
    pub bare_soil_index: Option<f64>,
    pub ndvi: Option<f64>,
    pub sar_inundation_km2: Option<f64>,
    pub quality_flag: String,
}

#[derive(Debug, Clone)]
pub enum NormalizedBatch {
    Weather(Vec<WeatherObsInsert>),
    Earthquakes(Vec<HazardEventRow>),
    Satellites(Vec<OwnedSatObs>),
}

pub fn parse_iso_utc(
    val: Option<&Value>,
    source_id: &str,
) -> Result<DateTime<Utc>, IngestionError> {
    let Some(v) = val else {
        return Err(IngestionError::Validation(format!(
            "[{source_id}] Missing or invalid observation timestamp"
        )));
    };
    let Some(s) = v.as_str() else {
        return Err(IngestionError::Validation(format!(
            "[{source_id}] Missing or invalid observation timestamp"
        )));
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(IngestionError::Validation(format!(
            "[{source_id}] Missing or invalid observation timestamp"
        )));
    }
    DateTime::parse_from_rfc3339(&trimmed.replace('Z', "+00:00"))
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| {
            IngestionError::Validation(format!(
                "[{source_id}] Invalid observation timestamp: '{trimmed}'"
            ))
        })
}

pub fn first_not_none<'a>(
    map: &'a serde_json::Map<String, Value>,
    keys: &[&str],
) -> Option<&'a Value> {
    for k in keys {
        if let Some(v) = map.get(*k) {
            if !v.is_null() {
                return Some(v);
            }
        }
    }
    None
}

#[async_trait]
pub trait IngestionSource: Send + Sync {
    fn source_id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn provider(&self) -> &'static str;
    fn cadence_minutes(&self) -> i32;
    fn licence(&self) -> &'static str;
    fn api_endpoint(&self) -> Option<String>;
    fn is_active(&self) -> bool {
        true
    }
    fn max_retries(&self) -> usize {
        3
    }
    fn retry_backoff_base_s(&self) -> f64 {
        0.5
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError>;

    fn validate(&self, raw: &Value) -> Result<(), IngestionError> {
        match raw {
            Value::Null => Err(IngestionError::Validation(format!(
                "[{}] Payload is null/empty",
                self.source_id()
            ))),
            Value::Array(arr) if arr.is_empty() => Err(IngestionError::Validation(format!(
                "[{}] Payload collection is empty",
                self.source_id()
            ))),
            Value::Object(map) if map.is_empty() => Err(IngestionError::Validation(format!(
                "[{}] Payload collection is empty",
                self.source_id()
            ))),
            _ => Ok(()),
        }
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError>;
}

pub async fn run_cycle(
    source: &dyn IngestionSource,
    db: &DbPool,
    limiters: &RateLimiterRegistry,
    simulated_payload: Option<Value>,
) -> Value {
    let start = Instant::now();
    let sid = source.source_id();
    let limiter = limiters.get(sid);

    if !limiter.acquire_async(1).await {
        let latency_ms = ((start.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
        let err_msg = format!("Rate limit / daily budget exhausted for {sid}");
        let _ = db
            .update_source_health(
                sid,
                false,
                Some(latency_ms),
                &format!("FAILED: {err_msg}"),
                Some("DEGRADED"),
            )
            .await;
        return json!({
            "source_id": sid,
            "success": false,
            "records_count": 0,
            "latency_ms": latency_ms,
            "status": "RATE_LIMITED",
            "error": err_msg,
        });
    }

    let retries = source.max_retries().max(1);
    let mut raw_opt: Option<Value> = None;
    let mut last_err: Option<IngestionError> = None;

    for attempt in 1..=retries {
        match source.fetch(simulated_payload.clone()).await {
            Ok(v) => {
                raw_opt = Some(v);
                last_err = None;
                break;
            }
            Err(e @ IngestionError::RateLimitExceeded(_)) => {
                last_err = Some(e);
                break;
            }
            Err(e) => {
                last_err = Some(e);
                if attempt < retries {
                    let backoff = source.retry_backoff_base_s() * (1_u64 << (attempt - 1)) as f64;
                    tokio::time::sleep(std::time::Duration::from_secs_f64(backoff)).await;
                }
            }
        }
    }

    let raw = match raw_opt {
        Some(v) => v,
        None => {
            let err =
                last_err.unwrap_or_else(|| IngestionError::Fetch("Unknown fetch error".into()));
            let latency_ms = ((start.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
            let (status_str, target_health) = match &err {
                IngestionError::RateLimitExceeded(_) => ("RATE_LIMITED", Some("DEGRADED")),
                _ => ("OFFLINE", None),
            };
            let msg = match &err {
                IngestionError::RateLimitExceeded(m) => m.clone(),
                other => format!("Failed after {retries} attempts: {other}"),
            };
            let _ = db
                .update_source_health(
                    sid,
                    false,
                    Some(latency_ms),
                    &format!("FAILED: {msg}"),
                    target_health,
                )
                .await;
            return json!({
                "source_id": sid,
                "success": false,
                "records_count": 0,
                "latency_ms": latency_ms,
                "status": status_str,
                "error": msg,
            });
        }
    };

    if let Err(err) = source.validate(&raw) {
        let latency_ms = ((start.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
        let msg = err.to_string();
        let _ = db
            .update_source_health(
                sid,
                false,
                Some(latency_ms),
                &format!("FAILED: {msg}"),
                None,
            )
            .await;
        return json!({
            "source_id": sid,
            "success": false,
            "records_count": 0,
            "latency_ms": latency_ms,
            "status": "OFFLINE",
            "error": msg,
        });
    }

    let batch = match source.normalize(&raw) {
        Ok(b) => b,
        Err(err) => {
            let latency_ms = ((start.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
            let msg = err.to_string();
            let _ = db
                .update_source_health(
                    sid,
                    false,
                    Some(latency_ms),
                    &format!("FAILED: {msg}"),
                    None,
                )
                .await;
            return json!({
                "source_id": sid,
                "success": false,
                "records_count": 0,
                "latency_ms": latency_ms,
                "status": "OFFLINE",
                "error": msg,
            });
        }
    };

    let stored_count_res = match &batch {
        NormalizedBatch::Weather(recs) => weather_reconciliation::store_observations(db, recs)
            .await
            .map_err(|e| IngestionError::Storage(e.to_string())),
        NormalizedBatch::Earthquakes(evts) => db
            .upsert_hazard_events(evts)
            .await
            .map_err(|e| IngestionError::Storage(e.to_string())),
        NormalizedBatch::Satellites(sats) => {
            let mut cnt = 0_usize;
            for s in sats {
                let obs = NewSatelliteObs {
                    district_id: s.district_id,
                    source_id: &s.source_id,
                    granule_id: &s.granule_id,
                    capture_time: s.capture_time,
                    snow_cover_fraction: s.snow_cover_fraction,
                    snowmelt_mm_day: s.snowmelt_mm_day,
                    bare_soil_index: s.bare_soil_index,
                    ndvi: s.ndvi,
                    sar_inundation_km2: s.sar_inundation_km2,
                    quality_flag: &s.quality_flag,
                };
                if let Err(e) = db.upsert_satellite_observation(&obs).await {
                    return {
                        let latency_ms =
                            ((start.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
                        let msg = e.to_string();
                        let _ = db
                            .update_source_health(
                                sid,
                                false,
                                Some(latency_ms),
                                &format!("FAILED: {msg}"),
                                None,
                            )
                            .await;
                        json!({
                            "source_id": sid,
                            "success": false,
                            "records_count": 0,
                            "latency_ms": latency_ms,
                            "status": "OFFLINE",
                            "error": msg,
                        })
                    };
                }
                cnt += 1;
            }
            Ok(cnt)
        }
    };

    let latency_ms = ((start.elapsed().as_secs_f64() * 1000.0) * 100.0).round() / 100.0;
    match stored_count_res {
        Ok(stored_count) => {
            let _ = db
                .update_source_health(sid, true, Some(latency_ms), "SUCCESS", Some("FRESH"))
                .await;
            json!({
                "source_id": sid,
                "success": true,
                "records_count": stored_count,
                "latency_ms": latency_ms,
                "status": "FRESH",
                "error": Value::Null,
            })
        }
        Err(err) => {
            let msg = err.to_string();
            let _ = db
                .update_source_health(
                    sid,
                    false,
                    Some(latency_ms),
                    &format!("FAILED: {msg}"),
                    None,
                )
                .await;
            json!({
                "source_id": sid,
                "success": false,
                "records_count": 0,
                "latency_ms": latency_ms,
                "status": "OFFLINE",
                "error": msg,
            })
        }
    }
}
