//! Operational Data Source Ingestors (`backend/app/ingestion/sources/*`).

use async_trait::async_trait;
use base64::Engine as _;
use chrono::{DateTime, Duration, NaiveDate, TimeZone, Utc};
use serde_json::{json, Value};
use std::sync::Arc;

use crate::config::Settings;
use crate::ingestion::base::{
    first_not_none, parse_iso_utc, IngestionError, IngestionSource, NormalizedBatch, OwnedSatObs,
};
use crate::models::db::{HazardEventRow, WeatherObsInsert};
use crate::services::satellite_service::SatelliteService;
use crate::services::weather_service::{ist_offset, parse_open_meteo_response, WeatherService};

pub struct MosdacInsat3dSource {
    pub settings: Settings,
    pub client: reqwest::Client,
    pub api_endpoint: String,
    pub token_endpoint: String,
    pub logout_endpoint: String,
}

impl MosdacInsat3dSource {
    pub fn new(settings: Settings) -> Self {
        let ep = std::env::var("MOSDAC_API_ENDPOINT")
            .unwrap_or_else(|_| "https://mosdac.gov.in/apios/datasets.json".to_string());
        Self {
            settings,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(20))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            api_endpoint: ep,
            token_endpoint: "https://mosdac.gov.in/download_api/gettoken".to_string(),
            logout_endpoint: "https://mosdac.gov.in/download_api/logout".to_string(),
        }
    }
}

#[async_trait]
impl IngestionSource for MosdacInsat3dSource {
    fn source_id(&self) -> &'static str {
        "MOSDAC_INSAT3D_QPE"
    }
    fn name(&self) -> &'static str {
        "INSAT-3D/3DR Quantitative Precipitation Estimation (QPE & IMSRA)"
    }
    fn provider(&self) -> &'static str {
        "ISRO / SAC / MOSDAC"
    }
    fn cadence_minutes(&self) -> i32 {
        30
    }
    fn licence(&self) -> &'static str {
        "Open Government Data (OGD) / Research Non-Commercial"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.api_endpoint.clone())
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        let mut token = self.settings.mosdac_auth_token.clone();
        let username = &self.settings.mosdac_username;
        let password = &self.settings.mosdac_password;
        if token.is_empty() && (username.is_empty() || password.is_empty()) {
            return Err(IngestionError::Fetch(
                "MOSDAC credentials are not configured. Set MOSDAC_USERNAME/MOSDAC_PASSWORD or MOSDAC_AUTH_TOKEN in environment to enable.".to_string(),
            ));
        }

        let mut logged_in = false;
        if token.is_empty() {
            let login = self
                .client
                .post(&self.token_endpoint)
                .json(&json!({"username": username, "password": password}))
                .send()
                .await
                .map_err(|e| IngestionError::Fetch(format!("MOSDAC connection failed: {e}")))?;
            let st = login.status().as_u16();
            if st == 401 || st == 403 {
                return Err(IngestionError::Fetch(format!(
                    "MOSDAC authentication failed (HTTP {st}). Check MOSDAC_USERNAME/MOSDAC_PASSWORD."
                )));
            }
            if st != 200 {
                return Err(IngestionError::Fetch(format!(
                    "MOSDAC gettoken returned HTTP {st}"
                )));
            }
            let body: Value = login
                .json()
                .await
                .map_err(|e| IngestionError::Fetch(format!("MOSDAC token JSON error: {e}")))?;
            token = body
                .get("access_token")
                .or_else(|| body.get("token"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if token.is_empty() {
                return Err(IngestionError::Fetch(
                    "MOSDAC gettoken succeeded but returned no access_token.".to_string(),
                ));
            }
            logged_in = true;
        }

        let now_utc = Utc::now();
        let start = (now_utc - Duration::days(2)).format("%Y-%m-%d").to_string();
        let end = now_utc.format("%Y-%m-%d").to_string();
        let ds_id = std::env::var("MOSDAC_DATASET_ID").unwrap_or_else(|_| "3RIMG_L2B_HEM".into());

        let resp_res = self
            .client
            .get(&self.api_endpoint)
            .bearer_auth(&token)
            .header("Accept", "application/json")
            .header(
                "User-Agent",
                "LANDSAFE-NER/1.0 (Disaster-Early-Warning-Research)",
            )
            .query(&[
                ("datasetId", ds_id),
                ("startTime", start),
                ("endTime", end),
                ("boundingBox", "68.0,6.0,98.0,38.0".to_string()),
                ("count", "5".to_string()),
            ])
            .send()
            .await;

        if logged_in {
            let _ = self
                .client
                .post(&self.logout_endpoint)
                .json(&json!({"username": username}))
                .send()
                .await;
        }

        let resp = resp_res
            .map_err(|e| IngestionError::Fetch(format!("MOSDAC connection failed: {e}")))?;
        let st = resp.status().as_u16();
        if st == 200 {
            resp.json()
                .await
                .map_err(|e| IngestionError::Fetch(format!("MOSDAC JSON error: {e}")))
        } else if st == 401 || st == 403 {
            Err(IngestionError::Fetch(format!(
                "MOSDAC authentication required (HTTP {st})."
            )))
        } else {
            Err(IngestionError::Fetch(format!(
                "MOSDAC server returned HTTP {st}"
            )))
        }
    }

    fn validate(&self, raw: &Value) -> Result<(), IngestionError> {
        let Some(obj) = raw.as_object() else {
            return Err(IngestionError::Validation(
                "[MOSDAC_INSAT3D_QPE] Root payload must be a JSON dictionary".into(),
            ));
        };
        if obj.is_empty() {
            return Err(IngestionError::Validation(
                "[MOSDAC_INSAT3D_QPE] Payload collection is empty".into(),
            ));
        }
        if obj.get("entries").and_then(Value::as_array).is_some() {
            return Ok(());
        }
        if !obj.contains_key("records")
            && !obj.contains_key("measurements")
            && !obj.contains_key("grid")
        {
            return Err(IngestionError::Validation(
                "[MOSDAC_INSAT3D_QPE] Payload missing precipitation data collections ('records' or 'measurements')".into(),
            ));
        }
        if first_not_none(obj, &["observation_time", "timestamp"]).is_none() {
            return Err(IngestionError::Validation(
                "[MOSDAC_INSAT3D_QPE] Missing observation timestamp".into(),
            ));
        }
        Ok(())
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let obj = raw
            .as_object()
            .ok_or_else(|| IngestionError::Validation("Expected object".into()))?;
        if obj.get("entries").and_then(Value::as_array).is_some() {
            return Ok(NormalizedBatch::Weather(Vec::new()));
        }
        let obs_time = parse_iso_utc(
            first_not_none(obj, &["observation_time", "timestamp"]),
            self.source_id(),
        )?;
        let items = obj
            .get("records")
            .or_else(|| obj.get("measurements"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut out = Vec::new();
        for item in items {
            let Some(m) = item.as_object() else {
                continue;
            };
            let Some(district_id) = m.get("district_id").and_then(Value::as_i64) else {
                continue;
            };
            let r1h = first_not_none(m, &["rainfall_1h_mm", "rain_rate_mmh", "qpe_val"])
                .and_then(Value::as_f64);
            let r24h =
                first_not_none(m, &["rainfall_24h_mm", "rain_24h_sum"]).and_then(Value::as_f64);
            let r7d = m.get("rainfall_7d_cumulative_mm").and_then(Value::as_f64);
            let qflag = m
                .get("quality_flag")
                .and_then(Value::as_str)
                .unwrap_or("NOMINAL")
                .to_string();
            out.push(WeatherObsInsert {
                district_id,
                source_id: self.source_id().to_string(),
                observation_time: obs_time,
                temperature_c: None,
                relative_humidity_pct: None,
                wind_speed_kmh: None,
                rainfall_1h_mm: r1h,
                rainfall_24h_mm: r24h,
                rainfall_7d_cumulative_mm: r7d,
                antecedent_saturation_index: None,
                quality_flag: qflag,
                is_forecast: false,
            });
        }
        Ok(NormalizedBatch::Weather(out))
    }
}

pub struct NasaGpmSource {
    pub settings: Settings,
    pub client: reqwest::Client,
    pub api_endpoint: String,
}

impl NasaGpmSource {
    pub fn new(settings: Settings) -> Self {
        let ep = std::env::var("NASA_GPM_API_ENDPOINT")
            .unwrap_or_else(|_| "https://cmr.earthdata.nasa.gov/search/granules.json".into());
        Self {
            settings,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            api_endpoint: ep,
        }
    }
}

#[async_trait]
impl IngestionSource for NasaGpmSource {
    fn source_id(&self) -> &'static str {
        "NASA_GPM_IMERG"
    }
    fn name(&self) -> &'static str {
        "NASA Global Precipitation Measurement (GPM IMERG Early/Late Run)"
    }
    fn provider(&self) -> &'static str {
        "NASA Earthdata / GSFC"
    }
    fn cadence_minutes(&self) -> i32 {
        30
    }
    fn licence(&self) -> &'static str {
        "NASA Open Data Policy (Free / Unrestricted)"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.api_endpoint.clone())
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        let user = std::env::var("EARTHDATA_USERNAME").unwrap_or_default();
        let pass = std::env::var("EARTHDATA_PASSWORD").unwrap_or_default();
        if self.settings.earthdata_token.is_empty() && (user.is_empty() || pass.is_empty()) {
            return Err(IngestionError::Fetch(
                "EARTHDATA_TOKEN is empty. Skipping NASA GPM fetch to conserve memory. Configure EARTHDATA_TOKEN in environment to enable.".to_string(),
            ));
        }
        if self.api_endpoint.contains("gpm.nasa.gov/api/v1/imerg") {
            return Err(IngestionError::Fetch(
                "NASA GPM API endpoint is a placeholder URL (returns HTTP 404). Update NASA_GPM_API_ENDPOINT to https://cmr.earthdata.nasa.gov/search/granules.json".to_string(),
            ));
        }

        let auth_hdr = if !self.settings.earthdata_token.is_empty() {
            format!("Bearer {}", self.settings.earthdata_token)
        } else {
            let encoded = base64::engine::general_purpose::STANDARD
                .encode(format!("{user}:{pass}").as_bytes());
            format!("Basic {encoded}")
        };
        let temporal = format!(
            "{},",
            (Utc::now() - Duration::hours(6)).format("%Y-%m-%dT%H:%M:%SZ")
        );
        let resp = self
            .client
            .get(&self.api_endpoint)
            .header("Accept", "application/json")
            .header("User-Agent", "LANDSAFE-NER/1.0 (Academic-Disaster-Watch)")
            .header("Authorization", auth_hdr)
            .query(&[
                ("collection_concept_id", "C2723754864-GES_DISC"),
                ("temporal", temporal.as_str()),
                ("bounding_box", "68,6,98,38"),
                ("sort_key", "-start_date"),
                ("page_size", "1"),
            ])
            .send()
            .await
            .map_err(|e| IngestionError::Fetch(format!("NASA GPM connection failed: {e}")))?;

        let st = resp.status().as_u16();
        if st == 200 {
            resp.json()
                .await
                .map_err(|e| IngestionError::Fetch(format!("NASA GPM JSON error: {e}")))
        } else if st == 401 || st == 403 {
            Err(IngestionError::Fetch(format!(
                "NASA Earthdata authentication error (HTTP {st})"
            )))
        } else {
            Err(IngestionError::Fetch(format!(
                "NASA GPM server returned HTTP {st}"
            )))
        }
    }

    fn validate(&self, raw: &Value) -> Result<(), IngestionError> {
        let Some(obj) = raw.as_object() else {
            return Err(IngestionError::Validation(
                "[NASA_GPM_IMERG] Root payload must be a JSON dictionary".into(),
            ));
        };
        if obj.is_empty() {
            return Err(IngestionError::Validation(
                "[NASA_GPM_IMERG] Payload collection is empty".into(),
            ));
        }
        if obj.get("feed").and_then(Value::as_object).is_some() {
            return Ok(());
        }
        if !obj.contains_key("granules")
            && !obj.contains_key("measurements")
            && !obj.contains_key("records")
        {
            return Err(IngestionError::Validation(
                "[NASA_GPM_IMERG] Payload missing precipitation data items".into(),
            ));
        }
        if first_not_none(obj, &["observation_time", "timestamp"]).is_none() {
            return Err(IngestionError::Validation(
                "[NASA_GPM_IMERG] Missing observation timestamp".into(),
            ));
        }
        Ok(())
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let obj = raw
            .as_object()
            .ok_or_else(|| IngestionError::Validation("Expected object".into()))?;
        if obj.get("feed").and_then(Value::as_object).is_some() {
            return Ok(NormalizedBatch::Weather(Vec::new()));
        }
        let obs_time = parse_iso_utc(
            first_not_none(obj, &["observation_time", "timestamp"]),
            self.source_id(),
        )?;
        let items = obj
            .get("granules")
            .or_else(|| obj.get("measurements"))
            .or_else(|| obj.get("records"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut out = Vec::new();
        for item in items {
            let Some(m) = item.as_object() else {
                continue;
            };
            let Some(district_id) = m.get("district_id").and_then(Value::as_i64) else {
                continue;
            };
            let r1h = first_not_none(
                m,
                &["precipitation_cal", "precipitation_1h_mm", "rainfall_1h_mm"],
            )
            .and_then(Value::as_f64);
            let r24h = first_not_none(m, &["precipitation_24h_mm", "rainfall_24h_mm"])
                .and_then(Value::as_f64);
            let q_idx = m
                .get("quality_index")
                .and_then(Value::as_f64)
                .unwrap_or(1.0);
            let qflag = if q_idx < 0.5 { "DEGRADED" } else { "NOMINAL" }.to_string();
            out.push(WeatherObsInsert {
                district_id,
                source_id: self.source_id().to_string(),
                observation_time: obs_time,
                temperature_c: None,
                relative_humidity_pct: None,
                wind_speed_kmh: None,
                rainfall_1h_mm: r1h,
                rainfall_24h_mm: r24h,
                rainfall_7d_cumulative_mm: m
                    .get("rainfall_7d_cumulative_mm")
                    .and_then(Value::as_f64),
                antecedent_saturation_index: None,
                quality_flag: qflag,
                is_forecast: false,
            });
        }
        Ok(NormalizedBatch::Weather(out))
    }
}

pub struct OpenMeteoSource {
    pub weather_service: Arc<WeatherService>,
    pub api_endpoint: String,
}

impl OpenMeteoSource {
    pub fn new(settings: &Settings, weather_service: Arc<WeatherService>) -> Self {
        Self {
            weather_service,
            api_endpoint: format!(
                "{}/forecast",
                settings.open_meteo_base_url.trim_end_matches('/')
            ),
        }
    }
}

#[async_trait]
impl IngestionSource for OpenMeteoSource {
    fn source_id(&self) -> &'static str {
        "OPEN_METEO"
    }
    fn name(&self) -> &'static str {
        "Open-Meteo Weather API (Ground-Model Cross-Check)"
    }
    fn provider(&self) -> &'static str {
        "Open-Meteo"
    }
    fn cadence_minutes(&self) -> i32 {
        60
    }
    fn licence(&self) -> &'static str {
        "Non-Commercial / Free Tier (<10k calls/day)"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.api_endpoint.clone())
    }
    fn max_retries(&self) -> usize {
        2
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        // Tier-1 benchmark Gangtok (LGD district_id=266)
        let live = self
            .weather_service
            .fetch_live_weather(27.3389, 88.6065)
            .await;
        if live.get("status").and_then(Value::as_str) != Some("OFFLINE") {
            if let Some(obs) = live.get("observed").and_then(Value::as_object) {
                let qflag = live
                    .get("data_status")
                    .and_then(|d| d.get("provenance"))
                    .and_then(|p| p.get("quality_flag"))
                    .and_then(Value::as_str)
                    .unwrap_or("NOMINAL");
                return Ok(json!({
                    "observation_time": obs.get("observed_at").cloned().unwrap_or_else(|| json!(Utc::now().to_rfc3339())),
                    "measurements": [{
                        "district_id": 266,
                        "temperature_c": obs.get("temperature"),
                        "relative_humidity_pct": obs.get("humidity"),
                        "wind_speed_kmh": obs.get("wind_speed"),
                        "rainfall_1h_mm": obs.get("rainfall_1h"),
                        "rainfall_24h_mm": obs.get("rainfall_24h"),
                        "rainfall_7d_cumulative_mm": obs.get("rainfall_7d_cumulative"),
                        "quality_flag": qflag,
                    }]
                }));
            }
        }
        let reason = live
            .get("data_status")
            .and_then(|d| d.get("reason"))
            .and_then(Value::as_str)
            .unwrap_or("Open-Meteo unavailable");
        let lower = reason.to_ascii_lowercase();
        if ["429", "rate-limit", "rate limit", "cooldown", "budget"]
            .iter()
            .any(|tok| lower.contains(tok))
        {
            Err(IngestionError::RateLimitExceeded(reason.to_string()))
        } else {
            Err(IngestionError::Fetch(reason.to_string()))
        }
    }

    fn validate(&self, raw: &Value) -> Result<(), IngestionError> {
        let Some(obj) = raw.as_object() else {
            return Err(IngestionError::Validation(
                "[OPEN_METEO] Payload must be a dictionary".into(),
            ));
        };
        if !obj.contains_key("current")
            && !obj.contains_key("hourly")
            && !obj.contains_key("measurements")
        {
            return Err(IngestionError::Validation(
                "[OPEN_METEO] Missing 'current' or 'hourly' weather blocks".into(),
            ));
        }
        Ok(())
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let obj = raw
            .as_object()
            .ok_or_else(|| IngestionError::Validation("Expected object".into()))?;
        if let Some(items) = obj.get("measurements").and_then(Value::as_array) {
            let obs_time = obj
                .get("observation_time")
                .map(|v| parse_iso_utc(Some(v), self.source_id()))
                .transpose()?
                .unwrap_or_else(Utc::now);
            let mut out = Vec::new();
            for item in items {
                let Some(m) = item.as_object() else {
                    continue;
                };
                let Some(did) = m.get("district_id").and_then(Value::as_i64) else {
                    continue;
                };
                out.push(WeatherObsInsert {
                    district_id: did,
                    source_id: self.source_id().to_string(),
                    observation_time: obs_time,
                    temperature_c: m.get("temperature_c").and_then(Value::as_f64),
                    relative_humidity_pct: m.get("relative_humidity_pct").and_then(Value::as_f64),
                    wind_speed_kmh: m.get("wind_speed_kmh").and_then(Value::as_f64),
                    rainfall_1h_mm: m.get("rainfall_1h_mm").and_then(Value::as_f64),
                    rainfall_24h_mm: m.get("rainfall_24h_mm").and_then(Value::as_f64),
                    rainfall_7d_cumulative_mm: m
                        .get("rainfall_7d_cumulative_mm")
                        .and_then(Value::as_f64),
                    antecedent_saturation_index: None,
                    quality_flag: m
                        .get("quality_flag")
                        .and_then(Value::as_str)
                        .unwrap_or("NOMINAL")
                        .to_string(),
                    is_forecast: false,
                });
            }
            return Ok(NormalizedBatch::Weather(out));
        }

        let district_id = obj
            .get("_meta")
            .and_then(|m| m.get("district_id"))
            .and_then(Value::as_i64)
            .unwrap_or(266);
        let parsed = parse_open_meteo_response(raw);
        let mut records = Vec::new();
        if let Some(obs) = parsed.get("observed").and_then(Value::as_object) {
            let obs_time = obs
                .get("observed_at")
                .map(|v| parse_iso_utc(Some(v), self.source_id()))
                .transpose()?
                .unwrap_or_else(Utc::now);
            let qflag = parsed
                .get("data_status")
                .and_then(|d| d.get("provenance"))
                .and_then(|p| p.get("quality_flag"))
                .and_then(Value::as_str)
                .unwrap_or("NOMINAL")
                .to_string();
            records.push(WeatherObsInsert {
                district_id,
                source_id: self.source_id().to_string(),
                observation_time: obs_time,
                temperature_c: obs.get("temperature").and_then(Value::as_f64),
                relative_humidity_pct: obs.get("humidity").and_then(Value::as_f64),
                wind_speed_kmh: obs.get("wind_speed").and_then(Value::as_f64),
                rainfall_1h_mm: obs.get("rainfall_1h").and_then(Value::as_f64),
                rainfall_24h_mm: obs.get("rainfall_24h").and_then(Value::as_f64),
                rainfall_7d_cumulative_mm: obs
                    .get("rainfall_7d_cumulative")
                    .and_then(Value::as_f64),
                antecedent_saturation_index: None,
                quality_flag: qflag,
                is_forecast: false,
            });
        }
        if let Some(days) = parsed
            .get("forecast")
            .and_then(|f| f.get("days"))
            .and_then(Value::as_array)
        {
            for fday in days {
                let Some(fdate_s) = fday.get("date").and_then(Value::as_str) else {
                    continue;
                };
                if let Ok(nd) = NaiveDate::parse_from_str(fdate_s, "%Y-%m-%d") {
                    if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
                        let ftime = ist_offset()
                            .from_local_datetime(&ndt)
                            .single()
                            .map(|d| d.with_timezone(&Utc))
                            .unwrap_or_else(|| Utc.from_utc_datetime(&ndt));
                        records.push(WeatherObsInsert {
                            district_id,
                            source_id: self.source_id().to_string(),
                            observation_time: ftime,
                            temperature_c: fday.get("temp_max").and_then(Value::as_f64),
                            relative_humidity_pct: None,
                            wind_speed_kmh: None,
                            rainfall_1h_mm: None,
                            rainfall_24h_mm: fday.get("rainfall_mm").and_then(Value::as_f64),
                            rainfall_7d_cumulative_mm: None,
                            antecedent_saturation_index: None,
                            quality_flag: "ESTIMATED".to_string(),
                            is_forecast: true,
                        });
                    }
                }
            }
        }
        Ok(NormalizedBatch::Weather(records))
    }
}

pub struct UsgsEarthquakeSource {
    pub client: reqwest::Client,
    pub feed_url: String,
}

impl Default for UsgsEarthquakeSource {
    fn default() -> Self {
        Self::new("https://earthquake.usgs.gov/earthquakes/feed/v1.0/summary/all_day.geojson")
    }
}

impl UsgsEarthquakeSource {
    pub fn new(feed_url: &str) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            feed_url: feed_url.to_string(),
        }
    }

    pub async fn fetch_recent_summary(&self, min_magnitude: f64, limit: usize) -> Vec<Value> {
        let Ok(raw) = self.fetch(None).await else {
            return Vec::new();
        };
        let Ok(NormalizedBatch::Earthquakes(mut events)) = self.normalize(&raw) else {
            return Vec::new();
        };
        events.retain(|e| e.magnitude.unwrap_or(0.0) >= min_magnitude);
        events.sort_by_key(|a| std::cmp::Reverse(a.event_time));

        events
            .into_iter()
            .take(limit)
            .map(|e| {
                let evt_ist = e
                    .event_time
                    .with_timezone(&ist_offset())
                    .format("%d %b %Y, %I:%M %p IST")
                    .to_string();
                let is_regional =
                    (5.0..=40.0).contains(&e.latitude) && (65.0..=100.0).contains(&e.longitude);
                json!({
                    "place": e.disclosure.unwrap_or_else(|| "Unknown".into()),
                    "magnitude": e.magnitude,
                    "magnitude_type": "ml",
                    "depth_km": e.depth_km,
                    "latitude": e.latitude,
                    "longitude": e.longitude,
                    "time_ist": evt_ist,
                    "is_regional_trigger": is_regional,
                })
            })
            .collect()
    }
}

#[async_trait]
impl IngestionSource for UsgsEarthquakeSource {
    fn source_id(&self) -> &'static str {
        "USGS_FDSN"
    }
    fn name(&self) -> &'static str {
        "USGS Earthquake Hazards Program FDSN Real-Time Feed"
    }
    fn provider(&self) -> &'static str {
        "USGS"
    }
    fn cadence_minutes(&self) -> i32 {
        15
    }
    fn licence(&self) -> &'static str {
        "US Public Domain (Free / Open Data)"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.feed_url.clone())
    }
    fn max_retries(&self) -> usize {
        2
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        let resp = self
            .client
            .get(&self.feed_url)
            .send()
            .await
            .map_err(|e| IngestionError::Fetch(format!("USGS fetch failed: {e}")))?;
        let st = resp.status().as_u16();
        if st == 200 {
            resp.json()
                .await
                .map_err(|e| IngestionError::Fetch(format!("USGS JSON error: {e}")))
        } else {
            Err(IngestionError::Fetch(format!("USGS returned HTTP {st}")))
        }
    }

    fn validate(&self, raw: &Value) -> Result<(), IngestionError> {
        let Some(obj) = raw.as_object() else {
            return Err(IngestionError::Validation(
                "[USGS_FDSN] Payload must be a dictionary".into(),
            ));
        };
        if obj.get("features").and_then(Value::as_array).is_none() {
            return Err(IngestionError::Validation(
                "[USGS_FDSN] GeoJSON payload missing 'features' list".into(),
            ));
        }
        Ok(())
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let features = raw
            .get("features")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        let mut records = Vec::new();
        for feat in features {
            let props = feat.get("properties").and_then(Value::as_object);
            let coords = feat
                .get("geometry")
                .and_then(|g| g.get("coordinates"))
                .and_then(Value::as_array);
            let Some(c) = coords else { continue };
            let Some(lon) = c.first().and_then(Value::as_f64) else {
                continue;
            };
            let Some(lat) = c.get(1).and_then(Value::as_f64) else {
                continue;
            };
            let depth = c.get(2).and_then(Value::as_f64);
            let mag = props.and_then(|p| p.get("mag")).and_then(Value::as_f64);
            let is_south_asia = (5.0..=40.0).contains(&lat) && (65.0..=100.0).contains(&lon);
            if !is_south_asia && mag.map(|m| m < 4.5).unwrap_or(true) {
                continue;
            }
            let event_time = props
                .and_then(|p| p.get("time"))
                .and_then(Value::as_i64)
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or_else(Utc::now);
            let evt_id = feat
                .get("id")
                .or_else(|| props.and_then(|p| p.get("code")))
                .and_then(Value::as_str)
                .unwrap_or("")
                .chars()
                .take(50)
                .collect::<String>();
            if evt_id.is_empty() {
                continue;
            }
            let place = props
                .and_then(|p| p.get("place"))
                .and_then(Value::as_str)
                .unwrap_or("Unknown")
                .to_string();

            records.push(HazardEventRow {
                id: evt_id,
                hazard_type: "EARTHQUAKE".to_string(),
                event_time,
                magnitude: mag,
                depth_km: depth,
                latitude: lat,
                longitude: lon,
                district_id: None,
                pga_estimate_g: None,
                source: self.source_id().to_string(),
                disclosure: Some(format!(
                    "USGS FDSN real-time feed ({place}; detection only, not prediction)."
                )),
            });
        }
        Ok(NormalizedBatch::Earthquakes(records))
    }
}

pub struct CopernicusSentinel2Source {
    pub settings: Settings,
    pub satellite_service: Arc<SatelliteService>,
}

#[async_trait]
impl IngestionSource for CopernicusSentinel2Source {
    fn source_id(&self) -> &'static str {
        "COPERNICUS_S2_OPTICAL"
    }
    fn name(&self) -> &'static str {
        "Sentinel-2 MultiSpectral Instrument (NDVI & Bare Soil Exposure)"
    }
    fn provider(&self) -> &'static str {
        "European Space Agency (ESA) / Copernicus CDSE"
    }
    fn cadence_minutes(&self) -> i32 {
        7200
    }
    fn licence(&self) -> &'static str {
        "Copernicus Open Access Policy"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.satellite_service.cdse_stats_url.clone())
    }
    fn max_retries(&self) -> usize {
        2
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        if self.settings.cdse_client_id.is_empty() || self.settings.cdse_client_secret.is_empty() {
            return Err(IngestionError::Fetch(
                "CDSE credentials not configured.".into(),
            ));
        }
        let mut res = self
            .satellite_service
            .fetch_sentinel2_indices(27.3389, 88.6065)
            .await
            .ok_or_else(|| {
                IngestionError::Fetch(
                    "Copernicus Sentinel-2 returned no statistical interval.".into(),
                )
            })?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("_district_id".into(), json!(266));
        }
        Ok(res)
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let district_id = raw
            .get("_district_id")
            .and_then(Value::as_i64)
            .unwrap_or(266);
        let granule_id = raw
            .get("granule_id")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("S2L2A-{}", Utc::now().format("%Y%m%d")));
        let capture_time = raw
            .get("observed_at")
            .and_then(|v| parse_iso_utc(Some(v), self.source_id()).ok())
            .unwrap_or_else(Utc::now);
        Ok(NormalizedBatch::Satellites(vec![OwnedSatObs {
            district_id,
            source_id: self.source_id().to_string(),
            granule_id,
            capture_time,
            snow_cover_fraction: None,
            snowmelt_mm_day: None,
            bare_soil_index: raw.get("bare_soil_pct").and_then(Value::as_f64),
            ndvi: raw.get("vegetation_index").and_then(Value::as_f64),
            sar_inundation_km2: None,
            quality_flag: "NOMINAL".to_string(),
        }]))
    }
}

pub struct CopernicusSentinel1Source {
    pub settings: Settings,
    pub satellite_service: Arc<SatelliteService>,
}

#[async_trait]
impl IngestionSource for CopernicusSentinel1Source {
    fn source_id(&self) -> &'static str {
        "COPERNICUS_S1_SAR"
    }
    fn name(&self) -> &'static str {
        "Sentinel-1 Synthetic Aperture Radar (SAR Ground Moisture / Flood Inundation)"
    }
    fn provider(&self) -> &'static str {
        "European Space Agency (ESA) / Copernicus CDSE"
    }
    fn cadence_minutes(&self) -> i32 {
        8640
    }
    fn licence(&self) -> &'static str {
        "Copernicus Open Access Policy"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.satellite_service.cdse_stats_url.clone())
    }
    fn max_retries(&self) -> usize {
        2
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        if self.settings.cdse_client_id.is_empty() || self.settings.cdse_client_secret.is_empty() {
            return Err(IngestionError::Fetch(
                "CDSE credentials not configured.".into(),
            ));
        }
        let mut res = self
            .satellite_service
            .fetch_sentinel1_sar(27.3389, 88.6065)
            .await
            .ok_or_else(|| {
                IngestionError::Fetch(
                    "Copernicus Sentinel-1 SAR returned no statistical interval.".into(),
                )
            })?;
        if let Some(obj) = res.as_object_mut() {
            obj.insert("_district_id".into(), json!(266));
        }
        Ok(res)
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let district_id = raw
            .get("_district_id")
            .and_then(Value::as_i64)
            .unwrap_or(266);
        let granule_id = raw
            .get("granule_id")
            .and_then(Value::as_str)
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("S1GRD-{}", Utc::now().format("%Y%m%d")));
        let capture_time = raw
            .get("observed_at")
            .and_then(|v| parse_iso_utc(Some(v), self.source_id()).ok())
            .unwrap_or_else(Utc::now);
        let flood = raw
            .get("flood_extent_flag")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        Ok(NormalizedBatch::Satellites(vec![OwnedSatObs {
            district_id,
            source_id: self.source_id().to_string(),
            granule_id,
            capture_time,
            snow_cover_fraction: raw.get("snow_cover_pct").and_then(Value::as_f64),
            snowmelt_mm_day: raw.get("snowmelt_rate").and_then(Value::as_f64),
            bare_soil_index: None,
            ndvi: None,
            sar_inundation_km2: Some(if flood { 1.0 } else { 0.0 }),
            quality_flag: "NOMINAL".to_string(),
        }]))
    }
}

pub struct NasaFirmsSource {
    pub settings: Settings,
    pub satellite_service: Arc<SatelliteService>,
}

#[async_trait]
impl IngestionSource for NasaFirmsSource {
    fn source_id(&self) -> &'static str {
        "NASA_FIRMS"
    }
    fn name(&self) -> &'static str {
        "NASA Fire Information for Resource Management System (FIRMS Near-Real-Time)"
    }
    fn provider(&self) -> &'static str {
        "NASA LANCE / FIRMS"
    }
    fn cadence_minutes(&self) -> i32 {
        60
    }
    fn licence(&self) -> &'static str {
        "NASA Open Data Policy (MAP_KEY)"
    }
    fn api_endpoint(&self) -> Option<String> {
        Some(self.satellite_service.firms_base_url.clone())
    }
    fn max_retries(&self) -> usize {
        2
    }

    async fn fetch(&self, simulated_payload: Option<Value>) -> Result<Value, IngestionError> {
        if let Some(sim) = simulated_payload {
            return Ok(sim);
        }
        if self.settings.nasa_firms_map_key.is_empty() {
            return Err(IngestionError::Fetch(
                "NASA_FIRMS_MAP_KEY not configured.".into(),
            ));
        }
        let fire = self
            .satellite_service
            .fetch_nasa_firms_fire(27.3389, 88.6065)
            .await
            .ok_or_else(|| {
                IngestionError::Fetch("NASA FIRMS API unreachable or rejected request.".into())
            })?;
        Ok(json!({
            "district_id": 266,
            "fire_detected": fire,
            "observed_at": Utc::now().to_rfc3339(),
        }))
    }

    fn validate(&self, raw: &Value) -> Result<(), IngestionError> {
        let Some(obj) = raw.as_object() else {
            return Err(IngestionError::Validation(
                "[NASA_FIRMS] Payload must be a dictionary".into(),
            ));
        };
        if !obj.contains_key("fire_detected") {
            return Err(IngestionError::Validation(
                "[NASA_FIRMS] Missing fire_detected boolean".into(),
            ));
        }
        Ok(())
    }

    fn normalize(&self, raw: &Value) -> Result<NormalizedBatch, IngestionError> {
        self.validate(raw)?;
        let district_id = raw
            .get("district_id")
            .and_then(Value::as_i64)
            .unwrap_or(266);
        let fire_detected = raw
            .get("fire_detected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let capture_time = raw
            .get("observed_at")
            .and_then(|v| parse_iso_utc(Some(v), self.source_id()).ok())
            .unwrap_or_else(Utc::now);
        Ok(NormalizedBatch::Satellites(vec![OwnedSatObs {
            district_id,
            source_id: self.source_id().to_string(),
            granule_id: format!("FIRMS-{}", Utc::now().format("%Y%m%d%H")),
            capture_time,
            snow_cover_fraction: None,
            snowmelt_mm_day: None,
            bare_soil_index: None,
            ndvi: None,
            sar_inundation_km2: None,
            quality_flag: if fire_detected {
                "FIRE_DETECTED".to_string()
            } else {
                "NOMINAL".to_string()
            },
        }]))
    }
}
