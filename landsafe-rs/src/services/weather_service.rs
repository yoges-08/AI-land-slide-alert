//! Open-Meteo Ingestion & Cached Weather Service (`backend/app/services/weather_service.py`).

use chrono::{
    DateTime, Datelike, Duration, FixedOffset, NaiveDate, NaiveDateTime, Offset, TimeZone, Utc,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, Semaphore};

use crate::config::Settings;
use crate::core::freshness::{freshness_tier, liveness, no_data};
use crate::ingestion::rate_limiter::SourceRateLimiter;
use crate::ml::fos::round_even;

pub const SOURCE_KEY: &str = "open_meteo";
pub const PRODUCT_ID: &str = "open-meteo/forecast/v1";
pub const WEATHER_CACHE_TTL_SECONDS: f64 = 30.0 * 60.0;
const WEATHER_CACHE_MAX_SIZE: usize = 200;
const LAST_SUCCESS_MAX_SIZE: usize = 200;
const RATE_LIMIT_COOLDOWN_S: f64 = 300.0;
const MIN_REQUEST_INTERVAL_S: f64 = 0.4;

pub fn wmo_weather_info(code: Option<i64>) -> (Option<&'static str>, Option<&'static str>) {
    match code {
        Some(0) => (Some("Clear sky"), Some("Sun")),
        Some(1) => (Some("Mainly clear"), Some("SunMedium")),
        Some(2) => (Some("Partly cloudy"), Some("CloudSun")),
        Some(3) => (Some("Overcast"), Some("Cloud")),
        Some(45) => (Some("Foggy"), Some("CloudFog")),
        Some(48) => (Some("Depositing rime fog"), Some("CloudFog")),
        Some(51) => (Some("Light drizzle"), Some("CloudDrizzle")),
        Some(53) => (Some("Moderate drizzle"), Some("CloudDrizzle")),
        Some(55) => (Some("Dense drizzle"), Some("CloudDrizzle")),
        Some(61) => (Some("Slight rain"), Some("CloudRain")),
        Some(63) => (Some("Moderate rain"), Some("CloudRain")),
        Some(65) => (Some("Heavy rain"), Some("CloudRainWind")),
        Some(71) => (Some("Slight snow"), Some("CloudSnow")),
        Some(73) => (Some("Moderate snow"), Some("CloudSnow")),
        Some(75) => (Some("Heavy snow"), Some("Snowflake")),
        Some(80) => (Some("Slight rain showers"), Some("CloudRain")),
        Some(81) => (Some("Moderate rain showers"), Some("CloudRain")),
        Some(82) => (Some("Violent rain showers"), Some("CloudRainWind")),
        Some(95) => (Some("Thunderstorm"), Some("CloudLightning")),
        Some(96) => (Some("Thunderstorm with hail"), Some("CloudLightning")),
        Some(99) => (Some("Heavy thunderstorm with hail"), Some("CloudLightning")),
        _ => (None, None),
    }
}

pub fn ist_offset() -> FixedOffset {
    FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap_or_else(|| Utc.fix())
}

fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn parse_iso_ist_naive(value: &str) -> Option<NaiveDateTime> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(trimmed) {
        return Some(dt.with_timezone(&ist_offset()).naive_local());
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S") {
        return Some(ndt);
    }
    if let Ok(ndt) = NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M") {
        return Some(ndt);
    }
    if let Ok(nd) = NaiveDate::parse_from_str(trimmed, "%Y-%m-%d") {
        return nd.and_hms_opt(0, 0, 0);
    }
    None
}

pub fn ist_naive_to_utc(ndt: NaiveDateTime) -> DateTime<Utc> {
    ist_offset()
        .from_local_datetime(&ndt)
        .single()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&ndt))
}

fn format_month_day(d: NaiveDate) -> String {
    let month = match d.month() {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    };
    format!("{month} {:02}", d.day())
}

fn format_weekday(d: NaiveDate) -> &'static str {
    match d.weekday() {
        chrono::Weekday::Mon => "Mon",
        chrono::Weekday::Tue => "Tue",
        chrono::Weekday::Wed => "Wed",
        chrono::Weekday::Thu => "Thu",
        chrono::Weekday::Fri => "Fri",
        chrono::Weekday::Sat => "Sat",
        chrono::Weekday::Sun => "Sun",
    }
}

pub fn observed_window_sum(
    hourly_times: &[Value],
    values: &[Value],
    now: NaiveDateTime,
    hours: i64,
) -> (Option<f64>, usize) {
    if hourly_times.is_empty() || values.is_empty() {
        return (None, 0);
    }
    let window_start = now - Duration::hours(hours);
    let mut total = 0.0_f64;
    let mut count = 0_usize;

    for (ts_v, val_v) in hourly_times.iter().zip(values.iter()) {
        let Some(ts_str) = ts_v.as_str() else {
            continue;
        };
        let Some(ts) = parse_iso_ist_naive(ts_str) else {
            continue;
        };
        let Some(v) = val_v.as_f64() else {
            continue;
        };
        if ts > window_start && ts <= now {
            total += v;
            count += 1;
        }
    }

    if count == 0 {
        (None, 0)
    } else {
        (Some(round_even(total, 1)), count)
    }
}

pub fn parse_open_meteo_response(data: &Value) -> Value {
    let current = data.get("current").and_then(Value::as_object);
    let daily = data.get("daily").and_then(Value::as_object);
    let hourly = data.get("hourly").and_then(Value::as_object);

    let current_time_str = current
        .and_then(|c| c.get("time"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let now = parse_iso_ist_naive(current_time_str)
        .unwrap_or_else(|| Utc::now().with_timezone(&ist_offset()).naive_local());
    let received_at = Utc::now();

    let wmo_code = current
        .and_then(|c| c.get("weather_code"))
        .and_then(Value::as_i64);
    let (condition_text, icon_name) = wmo_weather_info(wmo_code);

    let empty_vec: Vec<Value> = Vec::new();
    let hourly_times = hourly
        .and_then(|h| h.get("time"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);
    let hourly_precip = hourly
        .and_then(|h| h.get("precipitation"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);

    let (rain_24h, hours_counted) = observed_window_sum(hourly_times, hourly_precip, now, 24);

    let daily_time = daily
        .and_then(|d| d.get("time"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);
    let daily_precip = daily
        .and_then(|d| d.get("precipitation_sum"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);
    let daily_codes = daily
        .and_then(|d| d.get("weather_code"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);
    let daily_max = daily
        .and_then(|d| d.get("temperature_2m_max"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);
    let daily_min = daily
        .and_then(|d| d.get("temperature_2m_min"))
        .and_then(Value::as_array)
        .unwrap_or(&empty_vec);

    let today = now.date();
    let today_idx = daily_time.iter().position(|d| {
        d.as_str()
            .and_then(parse_iso_ist_naive)
            .map(|dt| dt.date() == today)
            .unwrap_or(false)
    });

    let mut rainfall_trend_7d = Vec::new();
    if let Some(t_idx) = today_idx {
        let start = t_idx.saturating_sub(6);
        for i in start..=t_idx {
            let iso_str = daily_time.get(i).and_then(Value::as_str).unwrap_or("");
            let date_lbl = parse_iso_ist_naive(iso_str)
                .map(|dt| format_month_day(dt.date()))
                .unwrap_or_else(|| iso_str.to_string());
            let rain_mm = daily_precip
                .get(i)
                .and_then(Value::as_f64)
                .map(|v| round_even(v, 1));
            rainfall_trend_7d.push(json!({
                "date": date_lbl,
                "iso_date": iso_str,
                "rainfall_mm": rain_mm,
            }));
        }
    }

    let obs_days: Vec<f64> = rainfall_trend_7d
        .iter()
        .filter_map(|d| d.get("rainfall_mm").and_then(Value::as_f64))
        .collect();
    let rain_7d = if obs_days.is_empty() {
        None
    } else {
        Some(round_even(obs_days.iter().sum(), 1))
    };

    let mut forecast_5d = Vec::new();
    if let Some(t_idx) = today_idx {
        let end = (t_idx + 5).min(daily_time.len());
        for i in t_idx..end {
            let iso_str = daily_time.get(i).and_then(Value::as_str).unwrap_or("");
            let dt = parse_iso_ist_naive(iso_str);
            let offset = i - t_idx;
            let day_name = match offset {
                0 => "Today".to_string(),
                1 => "Tomorrow".to_string(),
                _ => dt
                    .map(|d| format_weekday(d.date()).to_string())
                    .unwrap_or_else(|| format!("+{offset}d")),
            };
            let code = daily_codes.get(i).and_then(Value::as_i64);
            let (cond, ic) = wmo_weather_info(code);
            let t_max = daily_max.get(i).cloned().unwrap_or(Value::Null);
            let t_min = daily_min.get(i).cloned().unwrap_or(Value::Null);
            let r_mm = daily_precip
                .get(i)
                .and_then(Value::as_f64)
                .map(|v| round_even(v, 1));
            forecast_5d.push(json!({
                "day": day_name,
                "date": iso_str,
                "is_forecast": offset > 0,
                "condition": cond,
                "icon": ic,
                "temp_max": t_max,
                "temp_min": t_min,
                "rainfall_mm": r_mm,
            }));
        }
    }

    let observed_at_utc = ist_naive_to_utc(now);
    let tier = freshness_tier(SOURCE_KEY, Some(observed_at_utc), None);
    let quality = if hours_counted >= 24 {
        "GOOD"
    } else if hours_counted > 0 {
        "DEGRADED"
    } else {
        "SUSPECT"
    };

    let provenance = json!({
        "source": "Open-Meteo",
        "dataset_product_id": PRODUCT_ID,
        "observed_at": observed_at_utc.to_rfc3339(),
        "received_at": received_at.to_rfc3339(),
        "processed_at": Utc::now().to_rfc3339(),
        "spatial_resolution": "~11 km (ground model, not satellite)",
        "temporal_resolution": "hourly",
        "licence": "Open-Meteo free tier, non-commercial",
        "quality_flag": quality,
    });

    let temp = current
        .and_then(|c| c.get("temperature_2m"))
        .cloned()
        .unwrap_or(Value::Null);
    let humidity = current
        .and_then(|c| c.get("relative_humidity_2m"))
        .cloned()
        .unwrap_or(Value::Null);
    let wind_speed = current
        .and_then(|c| c.get("wind_speed_10m"))
        .cloned()
        .unwrap_or(Value::Null);
    let rain_1h = current
        .and_then(|c| c.get("precipitation"))
        .cloned()
        .unwrap_or(Value::Null);

    let forecast_only: Vec<Value> = forecast_5d
        .iter()
        .filter(|f| f.get("is_forecast").and_then(Value::as_bool) == Some(true))
        .cloned()
        .collect();

    json!({
        "data_status": {
            "status": tier,
            "source": SOURCE_KEY,
            "liveness": liveness(SOURCE_KEY),
            "observed_at": observed_at_utc.to_rfc3339(),
            "provenance": provenance,
        },
        "status": tier,
        "source": "Open-Meteo",
        "source_note": "Ground forecast model, cross-check only. Not a satellite source.",
        "observed": {
            "temperature": temp,
            "humidity": humidity,
            "wind_speed": wind_speed,
            "rainfall_1h": rain_1h,
            "rainfall_24h": rain_24h,
            "rainfall_24h_hours_counted": hours_counted,
            "rainfall_7d_cumulative": rain_7d,
            "weather_code": wmo_code,
            "condition_text": condition_text,
            "observed_at": observed_at_utc.to_rfc3339(),
        },
        "forecast": {
            "issued_at": received_at.to_rfc3339(),
            "days": forecast_only,
        },
        "temperature": temp,
        "humidity": humidity,
        "wind_speed": wind_speed,
        "rainfall_1h": rain_1h,
        "rainfall_24h": rain_24h,
        "rainfall_7d_cumulative": rain_7d,
        "weather_code": wmo_code,
        "condition_text": condition_text,
        "icon_name": icon_name,
        "rainfall_trend_7d": rainfall_trend_7d,
        "forecast_5d": forecast_5d,
        "last_updated": observed_at_utc.to_rfc3339(),
    })
}

fn cache_key_for(lat: f64, lon: f64) -> (i64, i64) {
    (
        (round_even(lat, 1) * 10.0).round() as i64,
        (round_even(lon, 1) * 10.0).round() as i64,
    )
}

#[derive(Debug, Clone)]
struct CacheEntry {
    ts: f64,
    value: Option<Value>,
}

#[derive(Debug)]
pub struct WeatherService {
    client: reqwest::Client,
    base_url: String,
    timeout_s: u64,
    retries: u32,
    rate_limiter: Arc<SourceRateLimiter>,
    semaphore: Semaphore,
    last_request_ts: Mutex<f64>,
    cache: Mutex<HashMap<(i64, i64), CacheEntry>>,
    last_success: Mutex<HashMap<(i64, i64), String>>,
}

impl WeatherService {
    pub fn new(settings: &Settings, rate_limiter: Arc<SourceRateLimiter>) -> Self {
        let timeout = std::time::Duration::from_secs(settings.open_meteo_timeout_s.max(1));
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .pool_max_idle_per_host(2)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            base_url: settings
                .open_meteo_base_url
                .trim_end_matches('/')
                .to_string(),
            timeout_s: settings.open_meteo_timeout_s,
            retries: settings.open_meteo_retries,
            rate_limiter,
            semaphore: Semaphore::new(3),
            last_request_ts: Mutex::new(0.0),
            cache: Mutex::new(HashMap::new()),
            last_success: Mutex::new(HashMap::new()),
        }
    }

    pub async fn cache_len(&self) -> usize {
        self.cache.lock().await.len()
    }

    pub async fn last_success_len(&self) -> usize {
        self.last_success.lock().await.len()
    }

    pub async fn fetch_for_simulation(&self, lat: f64, lon: f64) -> Value {
        let key = cache_key_for(lat, lon);
        let now = now_epoch_secs();
        {
            let cache = self.cache.lock().await;
            if let Some(entry) = cache.get(&key) {
                if let Some(ref val) = entry.value {
                    if (now - entry.ts) < WEATHER_CACHE_TTL_SECONDS * 2.0 {
                        return val.clone();
                    }
                }
            }
        }
        self.fetch_live_weather(lat, lon).await
    }

    pub async fn fetch_live_weather(&self, lat: f64, lon: f64) -> Value {
        let key = cache_key_for(lat, lon);
        let now = now_epoch_secs();

        {
            let mut cache = self.cache.lock().await;
            cache.retain(|_, v| (now - v.ts) <= WEATHER_CACHE_TTL_SECONDS);
            if cache.len() > WEATHER_CACHE_MAX_SIZE {
                let mut pairs: Vec<((i64, i64), f64)> =
                    cache.iter().map(|(k, v)| (*k, v.ts)).collect();
                pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                let remove_n = cache.len() - WEATHER_CACHE_MAX_SIZE;
                for (old_k, _) in pairs.into_iter().take(remove_n) {
                    cache.remove(&old_k);
                }
            }

            if let Some(entry) = cache.get(&key) {
                if let Some(ref val) = entry.value {
                    if (now - entry.ts) < WEATHER_CACHE_TTL_SECONDS {
                        return val.clone();
                    }
                } else if (now - entry.ts) < RATE_LIMIT_COOLDOWN_S {
                    return self
                        .unavailable(key, "Rate-limited (cooldown active)")
                        .await;
                }
            }
        }

        let _permit = self.semaphore.acquire().await;
        {
            let mut last_ts = self.last_request_ts.lock().await;
            let elapsed = now_epoch_secs() - *last_ts;
            if elapsed < MIN_REQUEST_INTERVAL_S {
                tokio::time::sleep(std::time::Duration::from_secs_f64(
                    MIN_REQUEST_INTERVAL_S - elapsed,
                ))
                .await;
            }
            *last_ts = now_epoch_secs();
        }

        let url = format!("{}/forecast", self.base_url);
        let query = [
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            (
                "current",
                "temperature_2m,relative_humidity_2m,precipitation,rain,weather_code,wind_speed_10m".to_string(),
            ),
            ("hourly", "precipitation,rain".to_string()),
            (
                "daily",
                "weather_code,temperature_2m_max,temperature_2m_min,precipitation_sum,precipitation_probability_max".to_string(),
            ),
            ("timezone", "Asia/Kolkata".to_string()),
            ("past_days", "6".to_string()),
            ("forecast_days", "6".to_string()),
        ];

        let mut last_error = String::new();
        for attempt in 0..=self.retries {
            if !self.rate_limiter.acquire_async(1).await {
                last_error = "Open-Meteo daily rate limit budget exhausted".to_string();
                break;
            }

            let resp_res = self
                .client
                .get(&url)
                .query(&query)
                .header(
                    "User-Agent",
                    "LANDSAFE-NER/1.0 (academic-monitoring; contact: yoges0302)",
                )
                .timeout(std::time::Duration::from_secs(self.timeout_s.max(1)))
                .send()
                .await;

            match resp_res {
                Ok(resp) => {
                    let status = resp.status();
                    if status.as_u16() == 200 {
                        match resp.json::<Value>().await {
                            Ok(body) => {
                                let parsed = parse_open_meteo_response(&body);
                                let obs_at = parsed
                                    .get("data_status")
                                    .and_then(|s| s.get("observed_at"))
                                    .and_then(Value::as_str)
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| Utc::now().to_rfc3339());
                                {
                                    let mut ls = self.last_success.lock().await;
                                    if ls.len() >= LAST_SUCCESS_MAX_SIZE && !ls.contains_key(&key) {
                                        if let Some(first_k) = ls.keys().next().copied() {
                                            ls.remove(&first_k);
                                        }
                                    }
                                    ls.insert(key, obs_at);
                                }
                                let mut cache = self.cache.lock().await;
                                cache.insert(
                                    key,
                                    CacheEntry {
                                        ts: now_epoch_secs(),
                                        value: Some(parsed.clone()),
                                    },
                                );
                                return parsed;
                            }
                            Err(e) => {
                                last_error = format!("JSON decode error: {e}");
                            }
                        }
                    } else if status.as_u16() == 429 {
                        let retry_after = resp
                            .headers()
                            .get("retry-after")
                            .and_then(|v| v.to_str().ok())
                            .and_then(|s| s.trim().parse::<f64>().ok())
                            .map(|f| (f as i64).max(1))
                            .unwrap_or(60);
                        let mut cache = self.cache.lock().await;
                        cache.insert(
                            key,
                            CacheEntry {
                                ts: now_epoch_secs(),
                                value: None,
                            },
                        );
                        last_error = format!("HTTP 429 (Rate-limited, retry after {retry_after}s)");
                        break;
                    } else {
                        last_error = format!("HTTP {}", status.as_u16());
                    }
                }
                Err(e) => {
                    last_error = format!("Transport error: {e}");
                }
            }

            if attempt < self.retries {
                let backoff = 0.5 * (1_u64 << attempt) as f64;
                tokio::time::sleep(std::time::Duration::from_secs_f64(backoff)).await;
            }
        }

        if last_error.is_empty() {
            last_error = "unknown error".to_string();
        }
        self.unavailable(key, &last_error).await
    }

    async fn unavailable(&self, key: (i64, i64), reason: &str) -> Value {
        let last_ok = self.last_success.lock().await.get(&key).cloned();
        let data_status = no_data(
            SOURCE_KEY,
            &format!("Open-Meteo unreachable ({reason})"),
            last_ok,
            None,
            true,
        );
        json!({
            "data_status": data_status,
            "status": "OFFLINE",
            "source": "Open-Meteo",
            "observed": Value::Null,
            "forecast": Value::Null,
            "temperature": Value::Null,
            "humidity": Value::Null,
            "wind_speed": Value::Null,
            "rainfall_1h": Value::Null,
            "rainfall_24h": Value::Null,
            "rainfall_7d_cumulative": Value::Null,
            "weather_code": Value::Null,
            "condition_text": Value::Null,
            "icon_name": Value::Null,
            "rainfall_trend_7d": [],
            "forecast_5d": [],
            "last_updated": Value::Null,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3_observed_window_excludes_future_forecast_hours() {
        let times = vec![
            json!("2026-06-15T06:00"),
            json!("2026-06-15T12:00"),
            json!("2026-06-15T18:00"), // > now -> forecast, must be excluded
        ];
        let precip = vec![json!(10.0), json!(20.0), json!(500.0)];
        let now = parse_iso_ist_naive("2026-06-15T12:00").expect("now");
        let (sum, count) = observed_window_sum(&times, &precip, now, 24);
        assert_eq!(count, 2);
        assert_eq!(sum, Some(30.0));
    }

    #[tokio::test]
    async fn live_weather_returns_offline_zero_fabrication_on_500() {
        let mock_server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(500))
            .mount(&mock_server)
            .await;

        let mut settings = Settings::from_env();
        settings.open_meteo_base_url = mock_server.uri();
        settings.open_meteo_retries = 0;

        let limiter = Arc::new(SourceRateLimiter::new("open_meteo", 1000, 100.0));
        let svc = WeatherService::new(&settings, limiter);
        let res = svc.fetch_live_weather(27.33, 88.61).await;

        assert_eq!(res["status"], "OFFLINE");
        assert!(res["observed"].is_null());
        assert!(res["rainfall_24h"].is_null());
    }
}
