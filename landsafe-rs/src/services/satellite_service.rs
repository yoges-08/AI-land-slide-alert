//! Satellite Earth Observation Service (`backend/app/services/satellite_service.py`).

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

use crate::config::Settings;
use crate::core::freshness::{freshness_tier, no_data};
use crate::core::mode::is_demo;
use crate::demo::fake_satellite::compute_satellite_indices;
use crate::ml::fos::round_even;

const SAT_CACHE_TTL_SECONDS: f64 = 30.0 * 60.0;
const SAT_CACHE_MAX_SIZE: usize = 150;
const PENDING_REASON: &str =
    "Satellite indices awaiting active provider imagery or credentials. Derived heuristics were removed in M0.";

fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn satellite_map_layers() -> Value {
    json!({
        "nasa_gibs_truecolor": {
            "name": "NASA GIBS True Colour (MODIS Terra)",
            "type": "wmts",
            "url_template": "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/MODIS_Terra_CorrectedReflectance_TrueColor/default/{time}/GoogleMapsCompatible_Level9/{z}/{y}/{x}.jpg",
            "time_dimension": "required",
            "attribution": "NASA Global Imagery Browse Services (GIBS), EOSDIS",
            "source": "NASA GIBS",
            "licence": "NASA open data",
            "format": "jpg",
            "max_zoom": 9,
            "status": "VERIFIED",
        },
        "isro_bhuvan_wms": {
            "name": "ISRO Bhuvan LULC (india3)",
            "type": "wms",
            "url": "https://bhuvan-vec1.nrsc.gov.in/bhuvan/gwc/service/wms",
            "layers": "india3",
            "attribution": "ISRO / NRSC Bhuvan",
            "source": "ISRO Bhuvan",
            "licence": "UNCONFIRMED for the india3 layer",
            "format": "image/png",
            "status": "PENDING_VERIFICATION",
            "enabled": false,
            "note": "Toggle only, disabled by default. Licence for the india3 layer is unconfirmed and it must be served as a WMS request, not a slippy TileLayer.",
        }
    })
}

pub fn pending_index_layers() -> Value {
    json!({
        "soil_moisture_flood_sar": {
            "name": "SAR soil moisture / flood extent",
            "primary": "NISAR S-SAR (Bhoonidhi)",
            "fallback": "Copernicus Sentinel-1",
            "status": "PENDING",
            "milestone": "M4",
            "blocker": "Bhoonidhi account approval",
        },
        "vegetation": {
            "name": "Vegetation / land cover",
            "primary": "Copernicus Sentinel-2",
            "fallback": "Resourcesat LISS-3/4 (Bhoonidhi)",
            "status": "OPERATIONAL",
            "milestone": "M4",
            "blocker": Value::Null,
        },
        "rainfall_qpe": {
            "name": "Satellite rainfall (QPE)",
            "primary": "INSAT-3D/3DR IMSRA (MOSDAC)",
            "fallback": "NASA GPM IMERG",
            "status": "PENDING",
            "milestone": "M3/M4",
            "blocker": "MOSDAC account",
        },
        "fire_hotspots": {
            "name": "Active fire hotspots",
            "primary": "NASA FIRMS",
            "fallback": Value::Null,
            "status": "OPERATIONAL",
            "milestone": "M4",
            "blocker": Value::Null,
        },
    })
}

pub fn get_available_layers() -> Value {
    let mut map = satellite_map_layers()
        .as_object()
        .cloned()
        .unwrap_or_default();
    map.insert("_pending_index_layers".to_string(), pending_index_layers());
    Value::Object(map)
}

#[derive(Debug, Clone)]
struct TokenCache {
    token: Option<String>,
    expiry: f64,
}

#[derive(Debug)]
pub struct SatelliteService {
    client: reqwest::Client,
    settings: Settings,
    cdse_token: Mutex<TokenCache>,
    bhoonidhi_token: Mutex<TokenCache>,
    cache: Mutex<HashMap<(i64, i64), (f64, Value)>>,
    pub cdse_token_url: String,
    pub cdse_stats_url: String,
    pub firms_base_url: String,
    pub bhoonidhi_base_url: String,
}

impl SatelliteService {
    pub fn new(settings: Settings) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(15))
            .pool_max_idle_per_host(2)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            client,
            settings,
            cdse_token: Mutex::new(TokenCache {
                token: None,
                expiry: 0.0,
            }),
            bhoonidhi_token: Mutex::new(TokenCache {
                token: None,
                expiry: 0.0,
            }),
            cache: Mutex::new(HashMap::new()),
            cdse_token_url: "https://identity.dataspace.copernicus.eu/auth/realms/CDSE/protocol/openid-connect/token".to_string(),
            cdse_stats_url: "https://sh.dataspace.copernicus.eu/api/v1/statistics".to_string(),
            firms_base_url: "https://firms.modaps.eosdis.nasa.gov".to_string(),
            bhoonidhi_base_url: "https://bhoonidhi-api.nrsc.gov.in".to_string(),
        }
    }

    pub async fn cache_len(&self) -> usize {
        self.cache.lock().await.len()
    }

    async fn get_cdse_token(&self) -> Option<String> {
        if self.settings.cdse_client_id.is_empty() || self.settings.cdse_client_secret.is_empty() {
            return None;
        }
        let now = now_epoch_secs();
        {
            let guard = self.cdse_token.lock().await;
            if let Some(ref tok) = guard.token {
                if now < guard.expiry {
                    return Some(tok.clone());
                }
            }
        }

        let resp = self
            .client
            .post(&self.cdse_token_url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", self.settings.cdse_client_id.as_str()),
                ("client_secret", self.settings.cdse_client_secret.as_str()),
            ])
            .send()
            .await
            .ok()?;

        if resp.status().as_u16() != 200 {
            return None;
        }
        let data: Value = resp.json().await.ok()?;
        let tok = data
            .get("access_token")
            .and_then(Value::as_str)?
            .to_string();
        let exp = data
            .get("expires_in")
            .and_then(Value::as_f64)
            .unwrap_or(600.0);
        let mut guard = self.cdse_token.lock().await;
        guard.token = Some(tok.clone());
        guard.expiry = now + (exp - 60.0).max(60.0);
        Some(tok)
    }

    pub async fn fetch_sentinel2_indices(&self, lat: f64, lon: f64) -> Option<Value> {
        let token = self.get_cdse_token().await?;
        let end_date = Utc::now();
        let start_date = end_date - Duration::days(20);
        let bbox_delta = 0.05_f64;

        let evalscript = r#"//VERSION=3
function setup() {
    return {
        input: [{ bands: ["B04", "B08", "SCL", "dataMask"] }],
        output: [
            { id: "default", bands: 2, sampleType: "FLOAT32" },
            { id: "dataMask", bands: 1 }
        ]
    };
}
function evaluatePixel(sample) {
    let ndvi = (sample.B08 - sample.B04) / (sample.B08 + sample.B04 + 0.0001);
    let bare = (sample.SCL == 5) ? 1.0 : 0.0;
    return {
        default: [ndvi, bare],
        dataMask: [sample.dataMask]
    };
}"#;

        let payload = json!({
            "input": {
                "bounds": {
                    "bbox": [lon - bbox_delta, lat - bbox_delta, lon + bbox_delta, lat + bbox_delta],
                    "properties": {"crs": "http://www.opengis.net/def/crs/EPSG/0/4326"}
                },
                "data": [{
                    "type": "sentinel-2-l2a",
                    "dataFilter": {
                        "timeRange": {
                            "from": start_date.format("%Y-%m-%dT00:00:00Z").to_string(),
                            "to": end_date.format("%Y-%m-%dT23:59:59Z").to_string(),
                        },
                        "maxCloudCoverage": 80
                    }
                }]
            },
            "aggregation": {
                "timeRange": {
                    "from": start_date.format("%Y-%m-%dT00:00:00Z").to_string(),
                    "to": end_date.format("%Y-%m-%dT23:59:59Z").to_string(),
                },
                "aggregationInterval": {"of": "P20D"},
                "evalscript": evalscript
            }
        });

        let resp = self
            .client
            .post(&self.cdse_stats_url)
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await
            .ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let latest = body.get("data")?.as_array()?.last()?;
        let bands = latest
            .get("outputs")
            .and_then(|o| o.get("default"))
            .and_then(|d| d.get("bands"))?;

        let ndvi = bands
            .get("B0")
            .and_then(|b| b.get("stats"))
            .and_then(|s| s.get("mean"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());
        let bare = bands
            .get("B1")
            .and_then(|b| b.get("stats"))
            .and_then(|s| s.get("mean"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());

        if ndvi.is_none() && bare.is_none() {
            return None;
        }

        let obs_at = latest
            .get("interval")
            .and_then(|i| i.get("to"))
            .cloned()
            .unwrap_or(Value::Null);

        Some(json!({
            "vegetation_index": ndvi.map(|v| round_even(v, 3)),
            "bare_soil_pct": bare.map(|v| round_even(v * 100.0, 1)),
            "source": "Copernicus Sentinel-2 L2A",
            "observed_at": obs_at,
        }))
    }

    pub async fn fetch_sentinel1_sar(&self, lat: f64, lon: f64) -> Option<Value> {
        let token = self.get_cdse_token().await?;
        let end_date = Utc::now();
        let start_date = end_date - Duration::days(14);
        let bbox_delta = 0.05_f64;

        let evalscript = r#"//VERSION=3
function setup() {
    return {
        input: [{ bands: ["VV", "VH", "dataMask"] }],
        output: [
            { id: "default", bands: 3, sampleType: "FLOAT32" },
            { id: "dataMask", bands: 1 }
        ]
    };
}
function evaluatePixel(sample) {
    let vv_db = 10 * Math.log10(Math.max(sample.VV, 1e-10));
    let vh_db = 10 * Math.log10(Math.max(sample.VH, 1e-10));
    let ratio = sample.VH / Math.max(sample.VV, 1e-10);
    return {
        default: [vv_db, vh_db, ratio],
        dataMask: [sample.dataMask]
    };
}"#;

        let payload = json!({
            "input": {
                "bounds": {
                    "bbox": [lon - bbox_delta, lat - bbox_delta, lon + bbox_delta, lat + bbox_delta],
                    "properties": {"crs": "http://www.opengis.net/def/crs/EPSG/0/4326"}
                },
                "data": [{
                    "type": "sentinel-1-grd",
                    "dataFilter": {
                        "timeRange": {
                            "from": start_date.format("%Y-%m-%dT00:00:00Z").to_string(),
                            "to": end_date.format("%Y-%m-%dT23:59:59Z").to_string(),
                        },
                        "acquisitionMode": "IW"
                    }
                }]
            },
            "aggregation": {
                "timeRange": {
                    "from": start_date.format("%Y-%m-%dT00:00:00Z").to_string(),
                    "to": end_date.format("%Y-%m-%dT23:59:59Z").to_string(),
                },
                "aggregationInterval": {"of": "P14D"},
                "evalscript": evalscript
            }
        });

        let resp = self
            .client
            .post(&self.cdse_stats_url)
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await
            .ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let latest = body.get("data")?.as_array()?.last()?;
        let bands = latest
            .get("outputs")
            .and_then(|o| o.get("default"))
            .and_then(|d| d.get("bands"))?;

        let vv_mean = bands
            .get("B0")
            .and_then(|b| b.get("stats"))
            .and_then(|s| s.get("mean"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())?;
        let vh_mean = bands
            .get("B1")
            .and_then(|b| b.get("stats"))
            .and_then(|s| s.get("mean"))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());

        let flood_flag = vv_mean < -18.0;
        let snow_pct = if vv_mean < -12.0 && vh_mean.map(|vh| vh < -22.0).unwrap_or(false) {
            Some(round_even(((-12.0 - vv_mean) * 15.0).clamp(0.0, 100.0), 1))
        } else {
            None
        };

        let obs_at = latest
            .get("interval")
            .and_then(|i| i.get("to"))
            .cloned()
            .unwrap_or(Value::Null);

        Some(json!({
            "flood_extent_flag": flood_flag,
            "snow_cover_pct": snow_pct,
            "snowmelt_rate": Value::Null,
            "vv_backscatter_db": round_even(vv_mean, 2),
            "vh_backscatter_db": vh_mean.map(|v| round_even(v, 2)),
            "source": "Copernicus Sentinel-1 GRD",
            "observed_at": obs_at,
        }))
    }

    pub async fn fetch_nasa_firms_fire(&self, lat: f64, lon: f64) -> Option<bool> {
        if self.settings.nasa_firms_map_key.is_empty() {
            return None;
        }
        let w = round_even(lon - 0.5, 3);
        let s = round_even(lat - 0.5, 3);
        let e = round_even(lon + 0.5, 3);
        let n = round_even(lat + 0.5, 3);
        let url = format!(
            "{}/api/area/csv/{}/VIIRS_SNPP_NRT/{w},{s},{e},{n}/1",
            self.firms_base_url.trim_end_matches('/'),
            self.settings.nasa_firms_map_key
        );

        let resp = self.client.get(&url).send().await.ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let body = resp.text().await.ok()?;
        let lines: Vec<&str> = body
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty())
            .collect();
        let header = lines.first()?;
        if !header
            .to_ascii_lowercase()
            .starts_with("latitude,longitude")
        {
            return None;
        }
        Some(lines.len() > 1)
    }

    async fn fetch_bhoonidhi_token(&self) -> Option<String> {
        let key = &self.settings.bhoonidhi_api_key;
        if !key.is_empty() && key != "pending_manual_nrsc_approval" && key.len() > 20 {
            return Some(key.clone());
        }
        if self.settings.bhoonidhi_user_id.is_empty() || self.settings.bhoonidhi_password.is_empty()
        {
            return None;
        }
        let now = now_epoch_secs();
        {
            let guard = self.bhoonidhi_token.lock().await;
            if let Some(ref tok) = guard.token {
                if now < guard.expiry {
                    return Some(tok.clone());
                }
            }
        }
        let url = format!(
            "{}/auth/token",
            self.bhoonidhi_base_url.trim_end_matches('/')
        );
        let resp = self
            .client
            .post(&url)
            .json(&json!({
                "userId": self.settings.bhoonidhi_user_id,
                "password": self.settings.bhoonidhi_password,
                "grant_type": "password",
            }))
            .send()
            .await
            .ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let data: Value = resp.json().await.ok()?;
        let token = data
            .get("access_token")
            .or_else(|| data.get("token"))
            .and_then(Value::as_str)?
            .to_string();
        let exp = data
            .get("expires_in")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .unwrap_or(3600.0);
        let mut guard = self.bhoonidhi_token.lock().await;
        guard.token = Some(token.clone());
        guard.expiry = now + (exp - 60.0).max(60.0);
        Some(token)
    }

    async fn fetch_bhoonidhi_scenes(&self, lat: f64, lon: f64) -> Option<Value> {
        let token = self.fetch_bhoonidhi_token().await?;
        let bbox_delta = 0.08_f64;
        let end_date = Utc::now();
        let start_date = end_date - Duration::days(30);
        let url = format!(
            "{}/data/search",
            self.bhoonidhi_base_url.trim_end_matches('/')
        );

        let payload = json!({
            "collections": [
                "NISAR_SSAR_GSLC",
                "ResourceSat-2A_LISS4-MX70_L2",
                "ResourceSat-2A_LISS3_L2",
                "EOS-04_SAR-FRS1_L2A",
                "Sentinel-1A_SAR-IW_GRD",
                "EOS-06_OCM-LAC_L2C-NDVI",
            ],
            "bbox": [lon - bbox_delta, lat - bbox_delta, lon + bbox_delta, lat + bbox_delta],
            "datetime": format!(
                "{}T00:00:00Z/{}T23:59:59Z",
                start_date.format("%Y-%m-%d"),
                end_date.format("%Y-%m-%d")
            ),
            "limit": 5,
        });

        let resp = self
            .client
            .post(&url)
            .bearer_auth(&token)
            .json(&payload)
            .send()
            .await
            .ok()?;
        if resp.status().as_u16() != 200 {
            return None;
        }
        let body: Value = resp.json().await.ok()?;
        let feature = body.get("features")?.as_array()?.first()?;
        let props = feature
            .get("properties")
            .cloned()
            .unwrap_or_else(|| json!({}));
        let assets = feature.get("assets").cloned().unwrap_or_else(|| json!({}));
        let sensor = props
            .get("instruments")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .or_else(|| props.get("Instrument"))
            .or_else(|| props.get("sensor"))
            .and_then(Value::as_str)
            .unwrap_or("LISS-4");
        let satellite = props
            .get("Platform")
            .or_else(|| props.get("platform"))
            .or_else(|| props.get("satellite"))
            .or_else(|| feature.get("collection"))
            .and_then(Value::as_str)
            .unwrap_or("Resourcesat/Cartosat");

        Some(json!({
            "satellite": satellite,
            "sensor": sensor,
            "collection": feature.get("collection").cloned().unwrap_or(Value::Null),
            "acquisition_date": props.get("datetime").or_else(|| props.get("acquisition_date")).cloned().unwrap_or(Value::Null),
            "cloud_cover_pct": props.get("eo:cloud_cover").or_else(|| props.get("cloud_cover")).cloned().unwrap_or(Value::Null),
            "scene_id": feature.get("id").and_then(Value::as_str).unwrap_or("Unknown"),
            "preview_url": assets.get("thumbnail").and_then(|t| t.get("href")).or_else(|| assets.get("preview").and_then(|p| p.get("href"))).cloned().unwrap_or(Value::Null),
            "source": "ISRO / NRSC Bhoonidhi Open Data",
        }))
    }

    pub async fn get_satellite_observation(&self, location: &Value) -> Value {
        let elev = location
            .get("elevation")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let slope = location.get("slope").and_then(Value::as_f64).unwrap_or(0.0);
        let lat = location
            .get("latitude")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let lon = location
            .get("longitude")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);

        if is_demo(&self.settings) {
            return compute_satellite_indices(elev, slope, lat, lon, true);
        }

        let key = (
            (round_even(lat, 3) * 1000.0).round() as i64,
            (round_even(lon, 3) * 1000.0).round() as i64,
        );
        let now = now_epoch_secs();
        {
            let mut cache = self.cache.lock().await;
            cache.retain(|_, (ts, _)| (now - *ts) <= SAT_CACHE_TTL_SECONDS);
            if cache.len() > SAT_CACHE_MAX_SIZE {
                let mut pairs: Vec<((i64, i64), f64)> =
                    cache.iter().map(|(k, (ts, _))| (*k, *ts)).collect();
                pairs.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                let drop_n = cache.len() - SAT_CACHE_MAX_SIZE;
                for (old_k, _) in pairs.into_iter().take(drop_n) {
                    cache.remove(&old_k);
                }
            }
            if let Some((ts, cached)) = cache.get(&key) {
                if (now - *ts) < SAT_CACHE_TTL_SECONDS {
                    return cached.clone();
                }
            }
        }

        let (s2, s1, fire, bhoonidhi) = tokio::join!(
            self.fetch_sentinel2_indices(lat, lon),
            self.fetch_sentinel1_sar(lat, lon),
            self.fetch_nasa_firms_fire(lat, lon),
            self.fetch_bhoonidhi_scenes(lat, lon),
        );

        let result = if s2.is_some() || s1.is_some() || fire.is_some() || bhoonidhi.is_some() {
            let mut parts: Vec<String> = Vec::new();
            if let Some(ref b) = bhoonidhi {
                let sat_name = b.get("satellite").and_then(Value::as_str).unwrap_or("EO");
                parts.push(format!("ISRO Bhoonidhi ({sat_name})"));
            }
            if s2.is_some() {
                parts.push("Copernicus Sentinel-2 L2A".to_string());
            }
            if s1.is_some() {
                parts.push("Copernicus Sentinel-1 SAR".to_string());
            }
            if fire.is_some() {
                parts.push("NASA FIRMS".to_string());
            }
            let primary_source = parts.join(" + ");

            let mut best_rank: Option<(usize, &str)> = None;
            let pairs = [
                (
                    "resourcesat_liss",
                    bhoonidhi
                        .as_ref()
                        .and_then(|v| v.get("acquisition_date"))
                        .and_then(Value::as_str),
                ),
                (
                    "sentinel2",
                    s2.as_ref()
                        .and_then(|v| v.get("observed_at"))
                        .and_then(Value::as_str),
                ),
                (
                    "sentinel1",
                    s1.as_ref()
                        .and_then(|v| v.get("observed_at"))
                        .and_then(Value::as_str),
                ),
            ];
            for (cadence_key, ts_opt) in pairs {
                if let Some(ts_str) = ts_opt {
                    if let Ok(dt) = DateTime::parse_from_rfc3339(ts_str.trim()) {
                        let tier = freshness_tier(cadence_key, Some(dt.with_timezone(&Utc)), None);
                        let rank = match tier {
                            "FRESH" => Some(0),
                            "RECENT" => Some(1),
                            "AGING" => Some(2),
                            "STALE" => Some(3),
                            _ => None,
                        };
                        if let Some(r) = rank {
                            if best_rank.map(|(br, _)| r < br).unwrap_or(true) {
                                best_rank = Some((r, tier));
                            }
                        }
                    }
                }
            }

            let sat_status = best_rank.map(|(_, t)| t).unwrap_or("RECENT");
            let observed_at_val = bhoonidhi
                .as_ref()
                .and_then(|v| v.get("acquisition_date"))
                .and_then(Value::as_str)
                .or_else(|| {
                    s2.as_ref()
                        .and_then(|v| v.get("observed_at"))
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    s1.as_ref()
                        .and_then(|v| v.get("observed_at"))
                        .and_then(Value::as_str)
                })
                .map(|s| s.to_string())
                .unwrap_or_else(|| Utc::now().to_rfc3339());

            let status_source = if bhoonidhi.is_some() {
                "isro_bhoonidhi"
            } else if s2.is_some() || s1.is_some() {
                "copernicus_sentinel"
            } else {
                "nasa_firms"
            };

            json!({
                "data_status": {
                    "status": sat_status,
                    "source": status_source,
                    "observed_at": observed_at_val,
                },
                "status": sat_status,
                "source": primary_source,
                "snow_cover_pct": s1.as_ref().and_then(|v| v.get("snow_cover_pct")).cloned().unwrap_or(Value::Null),
                "snowmelt_rate": s1.as_ref().and_then(|v| v.get("snowmelt_rate")).cloned().unwrap_or(Value::Null),
                "bare_soil_pct": s2.as_ref().and_then(|v| v.get("bare_soil_pct")).cloned().unwrap_or(Value::Null),
                "vegetation_index": s2.as_ref().and_then(|v| v.get("vegetation_index")).cloned().unwrap_or(Value::Null),
                "farm_change_flag": Value::Null,
                "flood_extent_flag": s1.as_ref().and_then(|v| v.get("flood_extent_flag")).cloned().unwrap_or(Value::Null),
                "fire_detected": fire,
                "bhoonidhi_scene": bhoonidhi,
                "last_updated": observed_at_val,
                "pending_sources": pending_index_layers(),
            })
        } else {
            let status = no_data(
                "nisar_ssar",
                PENDING_REASON,
                None,
                Some(
                    "M4 ingestion: Bhoonidhi -> FIRMS -> INSAT-3D/3DR -> NISAR -> Resourcesat"
                        .to_string(),
                ),
                false,
            );
            json!({
                "data_status": status,
                "status": "NO_DATA",
                "source": "pending — ISRO Bhoonidhi / NISAR / Sentinel-1 / Resourcesat / Sentinel-2 (M4)",
                "snow_cover_pct": Value::Null,
                "snowmelt_rate": Value::Null,
                "bare_soil_pct": Value::Null,
                "vegetation_index": Value::Null,
                "farm_change_flag": Value::Null,
                "flood_extent_flag": Value::Null,
                "fire_detected": Value::Null,
                "bhoonidhi_scene": Value::Null,
                "last_updated": Value::Null,
                "pending_sources": pending_index_layers(),
            })
        };

        let mut cache = self.cache.lock().await;
        cache.insert(key, (now_epoch_secs(), result.clone()));
        result
    }
}
