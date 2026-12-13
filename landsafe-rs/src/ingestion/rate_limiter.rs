//! Per-source Rate Limiting and Daily Call Budget Guards (`backend/app/ingestion/rate_limiter.py`).

use chrono::{NaiveDate, Utc};
use dashmap::DashMap;
use serde::Serialize;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct RateLimiterStatus {
    pub source_id: String,
    pub daily_budget: u64,
    pub calls_today: u64,
    pub remaining_budget: u64,
    pub quota_exceeded: bool,
    pub reset_date: String,
}

#[derive(Debug)]
struct LimiterInner {
    calls_today: u64,
    last_call: Option<Instant>,
    reset_date: NaiveDate,
}

#[derive(Debug)]
pub struct SourceRateLimiter {
    pub source_id: String,
    pub daily_budget: u64,
    pub min_interval: Duration,
    inner: Mutex<LimiterInner>,
}

impl SourceRateLimiter {
    pub fn new(source_id: &str, daily_budget: u64, max_calls_per_second: f64) -> Self {
        let min_interval = if max_calls_per_second > 0.0 {
            Duration::from_secs_f64(1.0 / max_calls_per_second)
        } else {
            Duration::ZERO
        };
        Self {
            source_id: source_id.to_string(),
            daily_budget,
            min_interval,
            inner: Mutex::new(LimiterInner {
                calls_today: 0,
                last_call: None,
                reset_date: Utc::now().date_naive(),
            }),
        }
    }

    fn rollover_if_needed(guard: &mut LimiterInner) {
        let today = Utc::now().date_naive();
        if today > guard.reset_date {
            guard.calls_today = 0;
            guard.reset_date = today;
        }
    }

    pub fn can_call(&self, count: u64) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        Self::rollover_if_needed(&mut guard);
        guard.calls_today.saturating_add(count) <= self.daily_budget
    }

    pub async fn acquire_async(&self, count: u64) -> bool {
        let sleep_dur = {
            let Ok(mut guard) = self.inner.lock() else {
                return false;
            };
            Self::rollover_if_needed(&mut guard);
            if guard.calls_today.saturating_add(count) > self.daily_budget {
                return false;
            }
            let wait = guard
                .last_call
                .map(|prev| {
                    let elapsed = prev.elapsed();
                    if elapsed < self.min_interval {
                        self.min_interval - elapsed
                    } else {
                        Duration::ZERO
                    }
                })
                .unwrap_or(Duration::ZERO);
            guard.calls_today = guard.calls_today.saturating_add(count);
            guard.last_call = Some(Instant::now() + wait);
            wait
        };

        if !sleep_dur.is_zero() {
            tokio::time::sleep(sleep_dur).await;
        }
        true
    }

    pub fn reset_usage(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.calls_today = 0;
            guard.last_call = None;
            guard.reset_date = Utc::now().date_naive();
        }
    }

    pub fn get_status(&self) -> RateLimiterStatus {
        let Ok(mut guard) = self.inner.lock() else {
            return RateLimiterStatus {
                source_id: self.source_id.clone(),
                daily_budget: self.daily_budget,
                calls_today: 0,
                remaining_budget: self.daily_budget,
                quota_exceeded: false,
                reset_date: Utc::now().date_naive().to_string(),
            };
        };
        Self::rollover_if_needed(&mut guard);
        RateLimiterStatus {
            source_id: self.source_id.clone(),
            daily_budget: self.daily_budget,
            calls_today: guard.calls_today,
            remaining_budget: self.daily_budget.saturating_sub(guard.calls_today),
            quota_exceeded: guard.calls_today >= self.daily_budget,
            reset_date: guard.reset_date.to_string(),
        }
    }
}

#[derive(Debug, Default)]
pub struct RateLimiterRegistry {
    limiters: DashMap<String, Arc<SourceRateLimiter>>,
}

impl RateLimiterRegistry {
    pub fn with_defaults() -> Self {
        let reg = Self::default();
        let defaults = [
            ("open_meteo", 10_000_u64, 5.0_f64),
            ("usgs_fdsn", 50_000, 2.0),
            ("gpm_imerg", 20_000, 5.0),
            ("firms", 10_000, 1.0),
            ("mosdac_insat3d_qpe", 10_000, 2.0),
            ("copernicus_s1_sar", 5_000, 1.0),
            ("copernicus_s2_optical", 5_000, 1.0),
            ("nasa_coolr", 5_000, 1.0),
        ];
        for (id, budget, rps) in defaults {
            reg.limiters.insert(
                id.to_string(),
                Arc::new(SourceRateLimiter::new(id, budget, rps)),
            );
        }
        reg
    }

    pub fn get(&self, source_id: &str) -> Arc<SourceRateLimiter> {
        let raw = source_id.trim().to_ascii_lowercase();
        let key = match raw.as_str() {
            "nasa_gpm_imerg" => "gpm_imerg".to_string(),
            "nasa_firms" => "firms".to_string(),
            "insat_3d_qpe" => "mosdac_insat3d_qpe".to_string(),
            "sentinel1" => "copernicus_s1_sar".to_string(),
            "sentinel2" => "copernicus_s2_optical".to_string(),
            _ => raw,
        };
        if let Some(existing) = self.limiters.get(&key) {
            return Arc::clone(existing.value());
        }
        let created = Arc::new(SourceRateLimiter::new(&key, 10_000, 10.0));
        self.limiters.insert(key, Arc::clone(&created));
        created
    }
}
