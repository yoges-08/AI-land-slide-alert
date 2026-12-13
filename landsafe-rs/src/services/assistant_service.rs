//! AI Weather & Hazard Assistant Service (`backend/app/services/assistant_service.py`).

use chrono::{FixedOffset, Offset, Utc};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::config::{Settings, ADVISORY_NOTICE};
use crate::ingestion::sources::UsgsEarthquakeSource;
use crate::ml::fos::round_even;
use crate::ml::MlEngine;
use crate::models::db::DbPool;
use crate::services::ml_service::{build_loc_with_weather_and_sat, predict_risk};
use crate::services::satellite_service::SatelliteService;
use crate::services::weather_reconciliation;
use crate::services::weather_service::WeatherService;

const SYSTEM_PROMPT: &str = "You are the LANDSAFE-NER AI Weather & Hazard Assistant, an expert meteorological and geotechnical AI assistant for all 788 LGD districts and 36 states/UTs in India.\n\n\
CRITICAL OPERATIONAL RULES:\n\
1. ZERO FABRICATION: You must NEVER hallucinate or guess rainfall numbers, hazard percentages, temperatures, or seismic events. You must ALWAYS query internal tools to obtain real data.\n\
2. CITATIONS & TIMESTAMPS: Cite the specific telemetry source (e.g. [Open-Meteo Live], [Copernicus Sentinel-2], [USGS Seismic]) and state timestamps in Indian Standard Time (IST).\n\
3. STATUTORY DISCLAIMER: LANDSAFE-NER is an academic, non-commercial monitoring aid. IMD, NDMA, and NCS are the sole official warning authorities in India. Always remind the user to follow IMD/NDMA/NCS directives.\n\
4. FORMATTING: Use clean markdown with bold metrics, bullet points, and concise comparison tables where appropriate.";

pub fn get_ist_now_str() -> String {
    let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap_or_else(|| Utc.fix());
    Utc::now()
        .with_timezone(&ist)
        .format("%d %b %Y, %I:%M %p IST")
        .to_string()
}

fn contains_word(haystack_lower: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack_lower[start..].find(needle_lower) {
        let idx = start + pos;
        let end = idx + needle_lower.len();
        let left_ok =
            idx == 0 || !(bytes[idx - 1].is_ascii_alphanumeric() || bytes[idx - 1] == b'_');
        let right_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn extract_coords(loc: Option<&Value>) -> Option<(f64, f64)> {
    let obj = loc?.as_object()?;
    let lat = obj.get("latitude")?.as_f64()?;
    let lon = obj.get("longitude")?.as_f64()?;
    if lat.is_finite() && lon.is_finite() {
        Some((lat, lon))
    } else {
        None
    }
}

fn enrich_location(loc: Option<&Value>, locs: &[Value]) -> Option<Value> {
    let orig = loc?;
    if extract_coords(Some(orig)).is_some() {
        return Some(orig.clone());
    }
    let obj = orig.as_object()?;
    let loc_id = obj.get("id").and_then(Value::as_i64);
    let loc_name = obj
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let loc_dist = obj
        .get("district")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    let found = loc_id
        .and_then(|id| {
            locs.iter()
                .find(|l| l.get("id").and_then(Value::as_i64) == Some(id))
        })
        .or_else(|| {
            if loc_name.is_empty() && loc_dist.is_empty() {
                None
            } else {
                locs.iter().find(|l| {
                    let ln = l
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let ld = l
                        .get("district")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    (!loc_name.is_empty() && ln == loc_name)
                        || (!loc_dist.is_empty() && ld == loc_dist)
                })
            }
        });

    if let Some(m) = found {
        let mut merged = m.as_object().cloned().unwrap_or_default();
        for (k, v) in obj {
            if !v.is_null() {
                merged.insert(k.clone(), v.clone());
            }
        }
        Some(Value::Object(merged))
    } else {
        Some(orig.clone())
    }
}

pub fn resolve_location(
    query: &str,
    current_location: Option<&Value>,
    locs: &[Value],
) -> Option<Value> {
    if locs.is_empty() {
        return current_location.cloned();
    }
    let enriched = enrich_location(current_location, locs);
    let q_lower = query.trim().to_ascii_lowercase();

    if [
        "here",
        "this district",
        "this place",
        "current district",
        "selected",
    ]
    .iter()
    .any(|w| q_lower.contains(w))
        && enriched.is_some()
    {
        return enriched;
    }

    let aliases = [
        ("bangalore", "Bengaluru Urban"),
        ("bengaluru", "Bengaluru Urban"),
        ("calcutta", "Kolkata"),
        ("bombay", "Mumbai City"),
        ("mumbai", "Mumbai City"),
        ("delhi", "New Delhi"),
        ("new delhi", "New Delhi"),
        ("madras", "Chennai"),
        ("trivandrum", "Thiruvananthapuram"),
        ("cochin", "Ernakulam"),
        ("kochi", "Ernakulam"),
        ("calicut", "Kozhikode"),
        ("pondicherry", "Puducherry"),
        ("baramulla", "Baramula"),
        ("leh", "Leh"),
        ("vizag", "Visakhapatnam"),
        ("darjeeling", "Darjeeling"),
        ("east sikkim", "Gangtok"),
        ("gangtok", "Gangtok"),
        ("north sikkim", "Mangan"),
        ("mangan", "Mangan"),
        ("shillong", "East Khasi Hills"),
        ("munnar", "Idukki"),
        ("ooty", "The Nilgiris"),
        ("coorg", "Kodagu"),
        ("joshimath", "Chamoli"),
        ("wayanad", "Wayanad"),
        ("idukki", "Idukki"),
        ("shimla", "Shimla"),
        ("chamoli", "Chamoli"),
        ("mandi", "Mandi"),
        ("rudraprayag", "Rudraprayag"),
        ("uttarkashi", "Uttarkashi"),
        ("guwahati", "Kamrup Metropolitan"),
    ];

    for (alias, target) in aliases {
        if contains_word(&q_lower, alias) {
            if let Some(m) = locs.iter().find(|l| {
                l.get("name")
                    .and_then(Value::as_str)
                    .map(|n| n.eq_ignore_ascii_case(target))
                    .unwrap_or(false)
                    || l.get("district")
                        .and_then(Value::as_str)
                        .map(|d| d.eq_ignore_ascii_case(target))
                        .unwrap_or(false)
            }) {
                return Some(m.clone());
            }
        }
    }

    for loc in locs {
        let name = loc.get("name").and_then(Value::as_str).unwrap_or("");
        let dist = loc.get("district").and_then(Value::as_str).unwrap_or("");
        if name.eq_ignore_ascii_case(&q_lower) || dist.eq_ignore_ascii_case(&q_lower) {
            return Some(loc.clone());
        }
    }

    let mut ordered: Vec<&Value> = locs.iter().collect();
    ordered.sort_by_key(|l| {
        if l.get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .contains("Sector-")
        {
            1
        } else {
            0
        }
    });

    for loc in &ordered {
        let name = loc
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let dist = loc
            .get("district")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if name.len() >= 3 && contains_word(&q_lower, &name) {
            return Some((*loc).clone());
        }
        if dist.len() >= 3 && contains_word(&q_lower, &dist) {
            return Some((*loc).clone());
        }
    }

    for loc in &ordered {
        let st = loc
            .get("state")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        if st.len() >= 3 && contains_word(&q_lower, &st) {
            let state_locs: Vec<&&Value> = ordered
                .iter()
                .filter(|l| {
                    l.get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .eq_ignore_ascii_case(&st)
                })
                .collect();
            if let Some(t1) = state_locs.iter().find(|l| {
                l.get("coverage_tier").and_then(Value::as_str) == Some("FULL_HAZARD_MONITORING")
                    || l.get("has_prediction").and_then(Value::as_bool) == Some(true)
            }) {
                return Some((**t1).clone());
            }
            if let Some(first) = state_locs.first() {
                return Some((**first).clone());
            }
        }
    }

    enriched.or_else(|| locs.first().cloned())
}

fn resolve_state_name(query_or_state: &str, locs: &[Value]) -> Option<String> {
    let text = query_or_state.trim().to_ascii_lowercase();
    if text.is_empty() {
        return None;
    }
    let mut canonical: HashMap<String, String> = HashMap::new();
    for l in locs {
        if let Some(s) = l.get("state").and_then(Value::as_str) {
            let st = s.trim();
            if !st.is_empty() {
                canonical
                    .entry(st.to_ascii_lowercase())
                    .or_insert_with(|| st.to_string());
            }
        }
    }

    let aliases = [
        ("himachal", "Himachal Pradesh"),
        ("arunachal", "Arunachal Pradesh"),
        ("jammu", "Jammu and Kashmir"),
        ("kashmir", "Jammu and Kashmir"),
        ("j&k", "Jammu and Kashmir"),
        ("andaman", "Andaman and Nicobar Islands"),
        ("nicobar", "Andaman and Nicobar Islands"),
        ("dadra", "Dadra and Nagar Haveli and Daman and Diu"),
        ("daman", "Dadra and Nagar Haveli and Daman and Diu"),
        ("diu", "Dadra and Nagar Haveli and Daman and Diu"),
        ("pondicherry", "Puducherry"),
        ("orissa", "Odisha"),
        ("uttaranchal", "Uttarakhand"),
    ];

    if let Some(c) = canonical.get(&text) {
        return Some(c.clone());
    }
    for (a, t) in aliases {
        if text == a {
            return Some(
                canonical
                    .get(&t.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| t.to_string()),
            );
        }
    }

    let mut states_sorted: Vec<&String> = canonical.keys().collect();
    states_sorted.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for st_lower in states_sorted {
        if contains_word(&text, st_lower) {
            return canonical.get(st_lower).cloned();
        }
    }
    for (a, t) in aliases {
        if contains_word(&text, a) {
            return Some(
                canonical
                    .get(&t.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| t.to_string()),
            );
        }
    }
    None
}

pub fn tool_rank_districts_by_risk(
    locs: &[Value],
    state: Option<&str>,
    limit: usize,
) -> Vec<Value> {
    let resolved_state =
        state.map(|s| resolve_state_name(s, locs).unwrap_or_else(|| s.trim().to_string()));
    let mut ranked: Vec<(f64, Value)> = Vec::new();
    for l in locs {
        let st = l.get("state").and_then(Value::as_str).unwrap_or("");
        if let Some(ref rs) = resolved_state {
            if !st.eq_ignore_ascii_case(rs) {
                continue;
            }
        }
        let slope = l.get("slope").and_then(Value::as_f64).unwrap_or(10.0);
        let elev = l.get("elevation").and_then(Value::as_f64).unwrap_or(300.0);
        let slope_score = ((slope - 5.0) / 40.0).clamp(0.0, 1.0);
        let elev_score = ((elev - 300.0) / 3200.0).clamp(0.0, 1.0);
        let tier_boost = if l.get("coverage_tier").and_then(Value::as_str)
            == Some("FULL_HAZARD_MONITORING")
            || l.get("has_prediction").and_then(Value::as_bool) == Some(true)
        {
            0.2
        } else {
            0.0
        };
        let susc = ((slope_score * 0.65) + (elev_score * 0.25) + tier_boost).clamp(0.05, 0.98);
        let cat = if susc >= 0.60 {
            "High"
        } else if susc >= 0.35 {
            "Moderate"
        } else {
            "Low"
        };
        ranked.push((
            susc,
            json!({
                "name": l.get("name"),
                "district": l.get("district"),
                "state": st,
                "susceptibility_score": round_even(susc, 3),
                "slope_deg": slope,
                "elevation_m": elev,
                "tier": l.get("coverage_tier"),
                "risk_category": cat,
            }),
        ));
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    ranked.into_iter().take(limit).map(|(_, v)| v).collect()
}

pub fn tool_get_safety_guidelines(hazard_type: &str) -> Value {
    let h = hazard_type.to_ascii_lowercase();
    if h.contains("landslide") || h.contains("debris") {
        json!({
            "hazard": "Landslide / Slope Failure",
            "authority": "National Disaster Management Authority (NDMA)",
            "actions_before": [
                "Identify local landslide-prone slopes and keep emergency evacuation routes clear.",
                "Inspect retaining walls, weep holes, and drainage channels for blockages or bulging.",
                "Stay tuned to local IMD heavy rainfall alerts (Orange/Red warnings)."
            ],
            "actions_during": [
                "If you hear rumbling, cracking trees, or sudden muddy water flow, EVACUATE uphill or perpendicular to the path immediately.",
                "Stay alert while driving; watch for collapsed road shoulders and falling boulders.",
                "Never cross a freshly collapsed landslide debris field."
            ],
            "actions_after": [
                "Stay away from slide areas; secondary landslides often occur following initial slope failure.",
                "Check for injured or trapped persons without entering direct hazard paths.",
                "Report broken utility lines to district emergency operations centres (1077 / 112)."
            ]
        })
    } else if h.contains("flood") || h.contains("rain") {
        json!({
            "hazard": "Heavy Rainfall / Flash Flood",
            "authority": "India Meteorological Department (IMD) & NDMA",
            "actions_before": [
                "Know flood evacuation centers in your district and elevate essential belongings.",
                "Keep emergency go-bags with medicines, drinking water, flashlight, and dry food ready."
            ],
            "actions_during": [
                "Move to higher ground immediately; do not wait for instructions if flash flooding starts.",
                "TURN AROUND, DON'T DROWN: Never walk, swim, or drive through flowing water (15 cm moves a person, 30 cm moves a car).",
                "Disconnect electrical mains and gas supplies if safe to do so."
            ],
            "actions_after": [
                "Boil drinking water or use water purification tablets.",
                "Avoid contact with floodwater containing sewage or submerged live power cables."
            ]
        })
    } else if h.contains("earthquake") || h.contains("seismic") {
        json!({
            "hazard": "Earthquake",
            "authority": "National Center for Seismology (NCS) & NDMA",
            "actions_during": [
                "DROP to the ground, COVER under a sturdy table or desk, and HOLD ON until shaking stops.",
                "Stay away from glass windows, exterior walls, and heavy hanging light fixtures.",
                "If outdoors, move to an open area away from power lines, steep slopes, and tall buildings."
            ],
            "actions_after": [
                "Be prepared for aftershocks.",
                "Do not use elevators; use stairwells cautiously.",
                "Check for gas leaks and fire hazards."
            ]
        })
    } else {
        json!({
            "hazard": "General Multi-Hazard Preparedness",
            "authority": "NDMA / IMD / NCS",
            "helpline_numbers": {"National Emergency": "112", "Disaster Helpline": "1078", "State Disaster Control": "1070", "District Disaster Control": "1077"},
            "advice": "Monitor official bulletins from IMD and NDMA. Comply immediately with local district magistrate evacuation orders."
        })
    }
}

pub struct AssistantDeps<'a> {
    pub settings: &'a Settings,
    pub db: Option<&'a DbPool>,
    pub ml_engine: Option<&'a MlEngine>,
    pub weather_service: Arc<WeatherService>,
    pub satellite_service: Arc<SatelliteService>,
    pub locations: &'a [Value],
}

async fn tool_get_current_weather(
    deps: &AssistantDeps<'_>,
    lat: f64,
    lon: f64,
    label: &str,
) -> Value {
    let w = deps.weather_service.fetch_live_weather(lat, lon).await;
    let observed = w.get("observed").and_then(Value::as_object);
    let status = w
        .get("data_status")
        .and_then(|d| d.get("status"))
        .or_else(|| w.get("status"))
        .and_then(Value::as_str)
        .unwrap_or("OFFLINE");
    let cond = w
        .get("condition_text")
        .and_then(Value::as_str)
        .unwrap_or(if status == "OFFLINE" {
            "Telemetry Offline"
        } else {
            "Unavailable"
        });

    json!({
        "location": label,
        "coordinates": {"latitude": lat, "longitude": lon},
        "temperature_c": w.get("temperature").cloned().unwrap_or(Value::Null),
        "humidity_pct": w.get("humidity").cloned().unwrap_or(Value::Null),
        "wind_speed_kmh": w.get("wind_speed").cloned().unwrap_or(Value::Null),
        "rainfall_1h_mm": observed.and_then(|o| o.get("rainfall_1h")).cloned().unwrap_or(Value::Null),
        "rainfall_24h_mm": observed.and_then(|o| o.get("rainfall_24h")).cloned().unwrap_or(Value::Null),
        "rainfall_7d_cumulative_mm": observed.and_then(|o| o.get("rainfall_7d_cumulative")).cloned().unwrap_or(Value::Null),
        "soil_moisture_pct": w.get("soil_moisture_pct").cloned().unwrap_or(Value::Null),
        "weather_condition": cond,
        "data_status": status,
        "source": w.get("source").and_then(Value::as_str).unwrap_or("Open-Meteo Reconciled Telemetry"),
        "timestamp_ist": get_ist_now_str(),
    })
}

async fn tool_get_weather_forecast(
    deps: &AssistantDeps<'_>,
    lat: f64,
    lon: f64,
    label: &str,
    days: usize,
) -> Value {
    let w = deps.weather_service.fetch_live_weather(lat, lon).await;
    let f5: Vec<Value> = w
        .get("forecast_5d")
        .and_then(Value::as_array)
        .map(|a| a.iter().take(days).cloned().collect())
        .unwrap_or_default();
    json!({
        "location": label,
        "coordinates": {"latitude": lat, "longitude": lon},
        "forecast_days": f5,
        "rainfall_trend_7d": w.get("rainfall_trend_7d").cloned().unwrap_or_else(|| json!([])),
        "data_status": w.get("status").and_then(Value::as_str).unwrap_or("OFFLINE"),
        "source": "Open-Meteo Forecasting Engine",
        "timestamp_ist": get_ist_now_str(),
    })
}

async fn tool_get_hazard_assessment(deps: &AssistantDeps<'_>, loc_opt: Option<&Value>) -> Value {
    let loc = enrich_location(loc_opt, deps.locations).unwrap_or_else(|| json!({}));
    let (weather, satellite) = match extract_coords(Some(&loc)) {
        Some((lat, lon)) => tokio::join!(
            deps.weather_service.fetch_live_weather(lat, lon),
            deps.satellite_service.get_satellite_observation(&loc),
        ),
        None => (
            json!({"status": "OFFLINE", "observed": {}}),
            json!({"status": "NO_DATA", "source": "pending"}),
        ),
    };

    let rain_24h = weather
        .get("observed")
        .and_then(|o| o.get("rainfall_24h"))
        .and_then(Value::as_f64);
    let weather_status = weather
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("OFFLINE");
    let sat_status = satellite
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("NO_DATA");

    let slope_deg = loc.get("slope").and_then(Value::as_f64).unwrap_or(15.0);
    let elev_m = loc
        .get("elevation")
        .and_then(Value::as_f64)
        .unwrap_or(500.0);
    let slope_score = ((slope_deg - 5.0) / 40.0).clamp(0.0, 1.0);
    let elev_score = ((elev_m - 300.0) / 3200.0).clamp(0.0, 1.0);
    let terrain_susc = round_even(
        ((slope_score * 0.70) + (elev_score * 0.30)).clamp(0.05, 0.95),
        3,
    );

    let (pred_json, hazard_status) = if rain_24h.is_some() {
        if let (Some(engine), Some(input)) = (
            deps.ml_engine,
            build_loc_with_weather_and_sat(&loc, &weather, &satellite),
        ) {
            if let Ok(p) = predict_risk(engine, &input) {
                (
                    serde_json::to_value(p).unwrap_or_else(|_| json!({})),
                    "LIVE_MODEL",
                )
            } else {
                (
                    json!({"hazard_index": null, "risk_category": "NO_DATA"}),
                    "NO_DATA",
                )
            }
        } else {
            (
                json!({"hazard_index": null, "risk_category": "NO_DATA"}),
                "NO_DATA",
            )
        }
    } else if sat_status == "FRESH"
        && satellite
            .get("vegetation_index")
            .and_then(Value::as_f64)
            .is_some()
    {
        let sat_veg = satellite
            .get("vegetation_index")
            .and_then(Value::as_f64)
            .unwrap_or(0.5);
        let sat_bare = satellite
            .get("bare_soil_pct")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let sat_fire = satellite
            .get("fire_detected")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let sat_hazard = round_even(
            ((slope_score * 0.40)
                + ((1.0 - sat_veg).max(0.0) * 0.25)
                + ((sat_bare / 100.0) * 0.20)
                + if sat_fire { 0.15 } else { 0.0 })
            .min(0.95),
            3,
        );
        let sat_cat = if sat_hazard >= 0.60 {
            "High"
        } else if sat_hazard >= 0.35 {
            "Moderate"
        } else {
            "Low"
        };
        (
            json!({
                "hazard_index": sat_hazard,
                "risk_category": sat_cat,
                "flood_index": Value::Null,
                "flood_risk_category": "NO_DATA",
                "key_risk_factors": Value::Null,
                "top_factors": {"slope": round_even(slope_score, 3), "vegetation": round_even(sat_veg, 3)},
            }),
            "DEGRADED",
        )
    } else {
        (
            json!({
                "hazard_index": Value::Null,
                "risk_category": "NO_DATA",
                "flood_index": Value::Null,
                "flood_risk_category": "NO_DATA",
                "key_risk_factors": Value::Null,
                "top_factors": {},
            }),
            "NO_DATA",
        )
    };

    json!({
        "location": loc.get("name"),
        "district": loc.get("district"),
        "state": loc.get("state"),
        "elevation_m": elev_m,
        "slope_deg": slope_deg,
        "hazard_status": hazard_status,
        "weather_status": weather_status,
        "satellite_status": sat_status,
        "hazard_index": pred_json.get("hazard_index").cloned().unwrap_or(Value::Null),
        "risk_category": pred_json.get("risk_category").cloned().unwrap_or(Value::Null),
        "flood_index": pred_json.get("flood_index").cloned().unwrap_or(Value::Null),
        "flood_risk_category": pred_json.get("flood_risk_category").cloned().unwrap_or(Value::Null),
        "factor_of_safety": pred_json.get("factor_of_safety").cloned().unwrap_or(Value::Null),
        "terrain_susceptibility_score": terrain_susc,
        "key_risk_factors": pred_json.get("key_risk_factors").cloned().unwrap_or(Value::Null),
        "top_factors": pred_json.get("top_factors").cloned().unwrap_or_else(|| json!({})),
        "rainfall_trend_7d": weather.get("rainfall_trend_7d").cloned().unwrap_or_else(|| json!([])),
        "satellite_observations": {
            "vegetation_ndvi": satellite.get("vegetation_index").cloned().unwrap_or(Value::Null),
            "bare_soil_pct": satellite.get("bare_soil_pct").cloned().unwrap_or(Value::Null),
            "snow_cover_pct": satellite.get("snow_cover_pct").cloned().unwrap_or(Value::Null),
            "fire_hotspots_detected": satellite.get("fire_detected").cloned().unwrap_or(Value::Null),
            "satellite_source": satellite.get("source").and_then(Value::as_str).unwrap_or("pending"),
        },
        "observed_rainfall_24h": rain_24h,
        "timestamp_ist": get_ist_now_str(),
        "disclaimer": ADVISORY_NOTICE,
    })
}

async fn tool_get_district_asi(
    deps: &AssistantDeps<'_>,
    loc: Option<&Value>,
    weather_trend: Option<&[Value]>,
) -> Value {
    let mut asi: Option<f64> = None;
    if let Some(trend) = weather_trend {
        if !trend.is_empty() {
            let vals: Vec<Option<f64>> = trend
                .iter()
                .rev()
                .map(|d| d.get("rainfall_mm").and_then(Value::as_f64))
                .collect();
            asi =
                weather_reconciliation::calculate_asi(&vals, weather_reconciliation::DECAY_FACTOR);
        }
    }
    if asi.is_none() {
        if let (Some(pool), Some(did)) = (
            deps.db,
            loc.and_then(|l| l.get("id")).and_then(Value::as_i64),
        ) {
            if let Ok(Some(v)) =
                weather_reconciliation::compute_district_asi(pool, did, None, false).await
            {
                asi = Some(v);
            }
        }
    }
    let status = match asi {
        None => "Unavailable (No Observed Rainfall)",
        Some(v) if v > 50.0 => "High Saturation",
        Some(v) if v > 20.0 => "Moderate Saturation",
        Some(_) => "Normal",
    };
    json!({
        "district": loc.and_then(|l| l.get("district").or_else(|| l.get("name"))).cloned().unwrap_or(Value::Null),
        "state": loc.and_then(|l| l.get("state")).cloned().unwrap_or(Value::Null),
        "antecedent_saturation_index_mm": asi,
        "decay_factor": 0.85,
        "saturation_status": status,
        "timestamp_ist": get_ist_now_str(),
    })
}

fn split_comparison(q: &str) -> (&str, Option<&str>) {
    for sep in [" vs. ", " vs ", " versus ", " and "] {
        if let Some((a, b)) = q.split_once(sep) {
            return (a, Some(b));
        }
    }
    (q, None)
}

pub async fn execute_grounded_fallback(
    deps: &AssistantDeps<'_>,
    query: &str,
    current_location: Option<&Value>,
) -> (String, Vec<String>, Vec<String>, Option<Value>) {
    let q = query.to_ascii_lowercase();
    let resolved_loc = resolve_location(query, current_location, deps.locations);
    let mut sources: Vec<String> = Vec::new();
    let mut tools_used: Vec<String> = Vec::new();

    if ["earthquake", "seismic", "tremor", "magnitude", "richter"]
        .iter()
        .any(|k| q.contains(k))
    {
        tools_used.push("get_recent_earthquakes".into());
        sources.push("USGS FDSN Real-Time Feed".into());
        let eqs = UsgsEarthquakeSource::default()
            .fetch_recent_summary(2.0, 5)
            .await;
        let reply = if eqs.is_empty() {
            format!(
                "### 🌐 Real-Time Seismic Activity (USGS / NCS)\n\n**Timestamp:** {}\n\n\
                 No significant seismic events ($M \\ge 2.5$) recorded in the South Asia / India regional bounding box in the last 24 hours.\n\n\
                 > **Official Source:** National Center for Seismology (NCS) operates the National Seismological Network. Always verify with [NCS](https://seismo.gov.in).",
                get_ist_now_str()
            )
        } else {
            let lines: Vec<String> = eqs
                .iter()
                .map(|e| {
                    let reg = if e.get("is_regional_trigger").and_then(Value::as_bool) == Some(true)
                    {
                        "*(Regional Trigger)*"
                    } else {
                        ""
                    };
                    let mag_s = e
                        .get("magnitude")
                        .and_then(Value::as_f64)
                        .map(|m| format!("M{m:.1}"))
                        .unwrap_or_else(|| "M?".into());
                    let depth_s = e
                        .get("depth_km")
                        .and_then(Value::as_f64)
                        .map(|d| format!("{d:.1} km"))
                        .unwrap_or_else(|| "Unknown depth".into());
                    let place = e
                        .get("place")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown location");
                    let t = e
                        .get("time_ist")
                        .and_then(Value::as_str)
                        .unwrap_or("Unknown time");
                    format!("- **{mag_s}** — {place} (Depth: {depth_s}) • *{t}* {reg}")
                })
                .collect();
            format!(
                "### 🌐 Recent Regional Seismic Activity\n\n**Timestamp:** {}\n\nLatest recorded earthquake events in the regional corridor:\n\n{}\n\n\
                 > [!NOTE]\n> Ground shaking is a primary geotechnical trigger for slope destabilization in the Himalayas and Western Ghats. NCS is the statutory seismic authority.",
                get_ist_now_str(),
                lines.join("\n")
            )
        };
        return (reply, sources, tools_used, resolved_loc);
    }

    if [
        "wayanad disaster",
        "2024 disaster",
        "what caused",
        "chooralmala",
        "mundakkai",
        "joshimath",
        "chamoli",
    ]
    .iter()
    .any(|k| q.contains(k))
    {
        tools_used.push("historical_disaster_analysis".into());
        sources.extend([
            "GSI Post-Disaster Reports".into(),
            "ISRO NRSC Geotechnical Survey".into(),
            "IMD Rainfall Records".into(),
        ]);
        let reply = if q.contains("joshimath") {
            "### 🏔️ Case Study Analysis: 2023 Joshimath Land Subsidence (Uttarakhand)\n\n\
             **Primary Geological & Human Triggers:**\n\
             - **Ancient Landslide Debris Foundation:** Joshimath town is situated on old glacial moraine and uncompacted landslide debris with low bearing capacity.\n\
             - **Hydrological Seepage & Infiltration:** Inadequate subterranean drainage led to excessive water pressure building up beneath foundations.\n\
             - **Slope Overburdening & Construction:** Rapid developmental loads without geotechnical slope reinforcement.\n\
             - **Tectonic Sensitivity:** Situated in Main Central Thrust (MCT) seismic Zone V.\n\n\
             > [!IMPORTANT]\n> LANDSAFE-NER monitors slope angle, bare soil exposure, and antecedent precipitation to flag similar geotechnical pre-conditions.".to_string()
        } else if q.contains("chamoli") {
            "### 🏔️ Case Study Analysis: 2021 Chamoli Flash Flood & Glacier Burst (Uttarakhand)\n\n\
             **Primary Triggers & Mechanics:**\n\
             - **Rock & Ice Avalanche:** A massive chunk of the Ronti peak hanging glacier (~27 million cubic meters) broke off at 5,600m elevation.\n\
             - **Debris & Mud Flow:** The falling mass plummeted ~2,000m down the Ronti Gad ravine, generating immense frictional heat that melted ice and pulverized rock into a hyper-concentrated slurry.\n\
             - **Impact:** Destruction of the Rishiganga and Tapovan-Vishnugad hydel power projects.\n\n\
             > [!NOTE]\n> Multi-sensor Sentinel-1 SAR and Sentinel-2 snowmelt telemetry in LANDSAFE-NER track sudden runoff volume anomalies.".to_string()
        } else {
            "### 🏔️ Technical Analysis: July 2024 Wayanad Landslide Catastrophe (Kerala)\n\n\
             **Geomorphological & Meteorological Causes:**\n\
             - **Extreme Rainfall Trigger:** Over **372 mm of torrential rainfall within 24 hours** (and 572 mm in 48 hours) saturated the Western Ghats slopes.\n\
             - **Antecedent Saturation (ASI > 95%):** Sustained monsoon precipitation filled soil pores, generating critical hydrostatic pore pressure.\n\
             - **Steep Hillside Failure:** Initial slope failure occurred at ~1,500m elevation in the Vellarimala / Punchirimattam hills.\n\
             - **Catastrophic Debris Flow:** The dislodged mass mixed with swollen waters of the Iruvanipuzha river, carrying massive boulders down into Chooralmala, Mundakkai, and Attamala.\n\n\
             **Mitigation Takeaway:** Continuous monitoring of Antecedent Soil Saturation (ASI) and live rainfall radar is essential for 12-to-24-hour early warning dispatch.".to_string()
        };
        return (reply, sources, tools_used, resolved_loc);
    }

    if [
        "what is landsafe",
        "methodology",
        "how does it work",
        "who created",
        "system overview",
    ]
    .iter()
    .any(|k| q.contains(k))
    {
        tools_used.push("system_documentation".into());
        sources.extend([
            "LANDSAFE-NER System Architecture".into(),
            "XGBoost ML Pipeline".into(),
            "LGD Directory".into(),
        ]);
        let reply = "### 🛡️ LANDSAFE-NER Multi-Hazard Intelligence Platform\n\n\
             **Architecture Overview:**\n\
             - **788 LGD Districts Monitored:** Comprehensive coverage across all 28 States & 8 Union Territories in India.\n\
             - **Multi-Source Weather Grid:** Automated reconciliation between MOSDAC (ISRO), NASA GPM, and Open-Meteo with caching and rate limiting.\n\
             - **Satellite Earth Observation:** Sentinel-2 Bare Soil Index (BSI) & NDVI, Sentinel-1 SAR flood extent mapping, and NASA FIRMS active fire hotspots.\n\
             - **Machine Learning Engine:** XGBoost gradient-boosted trees providing transparent SHAP (Shapley Additive Explanations) factor attribution.\n\
             - **Multi-Channel Dispatch:** Real-time SMS and WhatsApp emergency dispatch via Twilio and local fallback routes.\n\n\
             > [!NOTE]\n> LANDSAFE-NER operates as an academic monitoring aid with strict zero-fabrication standards. Official warnings are issued exclusively by IMD and NDMA.".to_string();
        return (reply, sources, tools_used, resolved_loc);
    }

    if ["compare", " vs ", "versus"].iter().any(|k| q.contains(k))
        && [
            "rain",
            "weather",
            "forecast",
            "temperature",
            "precipitation",
            "climate",
        ]
        .iter()
        .any(|k| q.contains(k))
    {
        let (part_a, part_b_opt) = split_comparison(&q);
        let loc_a = resolve_location(part_a, current_location, deps.locations)
            .or_else(|| resolved_loc.clone());
        let mut loc_b = part_b_opt.and_then(|pb| resolve_location(pb, None, deps.locations));
        if let (Some(la), Some(lb)) = (&loc_a, &loc_b) {
            if la.get("id") == lb.get("id") {
                loc_b = deps
                    .locations
                    .iter()
                    .find(|l| {
                        l.get("state") != la.get("state")
                            && l.get("coverage_tier").and_then(Value::as_str)
                                == Some("FULL_HAZARD_MONITORING")
                    })
                    .cloned();
            }
        }

        let mut targets = Vec::new();
        if let Some(a) = loc_a.clone() {
            targets.push(a);
        }
        if let Some(b) = loc_b {
            targets.push(b);
        }
        tools_used.extend(["resolve_location".into(), "get_current_weather".into()]);

        let mut w_results = Vec::new();
        for t in &targets {
            let lbl = format!(
                "{}, {}",
                t.get("name").and_then(Value::as_str).unwrap_or("Location"),
                t.get("state").and_then(Value::as_str).unwrap_or("")
            );
            let w = if let Some((lat, lon)) = extract_coords(Some(t)) {
                tool_get_current_weather(deps, lat, lon, &lbl).await
            } else {
                json!({
                    "location": lbl,
                    "temperature_c": Value::Null,
                    "rainfall_24h_mm": Value::Null,
                    "rainfall_7d_cumulative_mm": Value::Null,
                    "weather_condition": "Coordinates Unavailable",
                    "data_status": "OFFLINE",
                })
            };
            w_results.push(w);
        }

        if w_results
            .iter()
            .any(|w| w.get("data_status").and_then(Value::as_str) != Some("OFFLINE"))
        {
            sources.push("Open-Meteo Live API".into());
        } else {
            sources.push("Open-Meteo (Offline)".into());
        }

        let rows: Vec<String> = targets
            .iter()
            .zip(w_results.iter())
            .map(|(t, w)| {
                let tname = t.get("name").and_then(Value::as_str).unwrap_or("Location");
                let tstate = t.get("state").and_then(Value::as_str).unwrap_or("Unknown");
                let cond = w
                    .get("weather_condition")
                    .and_then(Value::as_str)
                    .unwrap_or("Unavailable");
                let temp = w
                    .get("temperature_c")
                    .and_then(Value::as_f64)
                    .map(|v| format!("{v}°C"))
                    .unwrap_or_else(|| "Offline".into());
                let r24 = w
                    .get("rainfall_24h_mm")
                    .and_then(Value::as_f64)
                    .map(|v| format!("{v} mm"))
                    .unwrap_or_else(|| "No Data".into());
                let r7 = w
                    .get("rainfall_7d_cumulative_mm")
                    .and_then(Value::as_f64)
                    .map(|v| format!("{v} mm"))
                    .unwrap_or_else(|| "No Data".into());
                format!("| **{tname}** ({tstate}) | {cond} | {temp} | {r24} | {r7} |")
            })
            .collect();

        let reply = format!(
            "### 🌦️ Meteorological Comparison\n\n**Timestamp:** {}\n\n\
             | Benchmark District | Condition | Temperature | Past 24h Rain | 7-Day Cumulative |\n\
             | :--- | :--- | :--- | :--- | :--- |\n{}\n\n\
             > [!NOTE]\n> Ground meteorological comparison from Open-Meteo. Official bulletins are issued exclusively by IMD.",
            get_ist_now_str(),
            rows.join("\n")
        );
        return (reply, sources, tools_used, loc_a);
    }

    if [
        "top 5",
        "top 10",
        "rank",
        "highest risk",
        "most prone",
        "compare",
        "worst",
        "vulnerable",
    ]
    .iter()
    .any(|k| q.contains(k))
    {
        tools_used.push("rank_districts_by_risk".into());
        sources.extend(["LGD 788 Database".into(), "GSI Susceptibility Index".into()]);
        let state_match = resolve_state_name(&q, deps.locations);
        let ranked = tool_rank_districts_by_risk(deps.locations, state_match.as_deref(), 5);
        let state_lbl = state_match
            .map(|s| format!(" in **{s}**"))
            .unwrap_or_else(|| " across Monitored Zones".into());

        let rows: Vec<String> = ranked
            .iter()
            .enumerate()
            .map(|(i, r)| {
                let cat = r
                    .get("risk_category")
                    .and_then(Value::as_str)
                    .unwrap_or("Low");
                let badge = match cat {
                    "High" => "🔴 High",
                    "Moderate" => "🟡 Moderate",
                    _ => "🟢 Low",
                };
                format!(
                    "| {} | **{}** ({}) | {:.3} | {} | {}° | {}m |",
                    i + 1,
                    r.get("name").and_then(Value::as_str).unwrap_or("District"),
                    r.get("state").and_then(Value::as_str).unwrap_or(""),
                    r.get("susceptibility_score")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0),
                    badge,
                    r.get("slope_deg").and_then(Value::as_f64).unwrap_or(0.0),
                    r.get("elevation_m").and_then(Value::as_f64).unwrap_or(0.0) as i64,
                )
            })
            .collect();

        let reply = format!(
            "### 📊 Landslide Susceptibility Ranking{state_lbl}\n\n**Timestamp:** {}\n\n\
             | Rank | District / Area | Susceptibility Index | Risk Tier | Slope | Elevation |\n\
             | :--- | :--- | :--- | :--- | :--- | :--- |\n{}\n\n\
             **Methodology:** Geomorphological multi-criteria susceptibility calculated from GSI terrain models (70% slope gradient + 30% elevation threshold). For real-time dispatch, refer to GSI / NDMA bulletins.",
            get_ist_now_str(),
            rows.join("\n")
        );
        return (reply, sources, tools_used, resolved_loc);
    }

    if [
        "safety",
        "guideline",
        "protocol",
        "what to do",
        "dos and donts",
        "evacuate",
        "emergency",
    ]
    .iter()
    .any(|k| q.contains(k))
    {
        tools_used.push("get_safety_guidelines".into());
        sources.push("NDMA / IMD Safety Protocols".into());
        let htype = if q.contains("landslide") {
            "landslide"
        } else if q.contains("flood") || q.contains("rain") {
            "flood"
        } else if q.contains("earthquake") {
            "earthquake"
        } else {
            "general"
        };
        let guide = tool_get_safety_guidelines(htype);
        let mut sections = Vec::new();
        for (key, header) in [
            ("actions_during", "**Immediate Actions (During Hazard):**"),
            ("actions_before", "\n**Preventive Measures (Before):**"),
            ("actions_after", "\n**Post-Event Actions (After):**"),
        ] {
            if let Some(arr) = guide.get(key).and_then(Value::as_array) {
                sections.push(header.to_string());
                for item in arr {
                    if let Some(s) = item.as_str() {
                        sections.push(format!("- {s}"));
                    }
                }
            }
        }
        let reply = format!(
            "### 🛡️ Official Safety Protocols: {}\n\n**Authority:** {}\n**Timestamp:** {}\n\n{}\n\n\
             **Emergency Toll-Free Helplines:**\n\
             - **National Emergency:** `112`\n\
             - **Disaster Helpline (NDMA):** `1078`\n\
             - **District Disaster Control Room:** `1077`",
            guide.get("hazard").and_then(Value::as_str).unwrap_or("Disaster Preparedness"),
            guide.get("authority").and_then(Value::as_str).unwrap_or("NDMA"),
            get_ist_now_str(),
            sections.join("\n")
        );
        return (reply, sources, tools_used, resolved_loc);
    }

    if [
        "rain",
        "tomorrow",
        "forecast",
        "weather",
        "temperature",
        "temp",
        "wind",
        "humidity",
        "precipitation",
        "cloud",
    ]
    .iter()
    .any(|k| q.contains(k))
    {
        tools_used.extend([
            "resolve_location".into(),
            "get_current_weather".into(),
            "get_weather_forecast".into(),
        ]);
        let loc_name = resolved_loc
            .as_ref()
            .and_then(|l| l.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("Selected District");
        let loc_state = resolved_loc
            .as_ref()
            .and_then(|l| l.get("state"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let label = format!("{loc_name}, {loc_state}");

        let (w, f) = if let Some((lat, lon)) = extract_coords(resolved_loc.as_ref()) {
            tokio::join!(
                tool_get_current_weather(deps, lat, lon, &label),
                tool_get_weather_forecast(deps, lat, lon, &label, 5),
            )
        } else {
            (
                json!({
                    "location": label,
                    "temperature_c": Value::Null,
                    "humidity_pct": Value::Null,
                    "wind_speed_kmh": Value::Null,
                    "rainfall_24h_mm": Value::Null,
                    "rainfall_7d_cumulative_mm": Value::Null,
                    "soil_moisture_pct": Value::Null,
                    "weather_condition": "Coordinates Unavailable",
                    "data_status": "OFFLINE",
                    "timestamp_ist": get_ist_now_str(),
                }),
                json!({"forecast_days": [], "data_status": "OFFLINE"}),
            )
        };

        if w.get("data_status").and_then(Value::as_str) != Some("OFFLINE") {
            sources.push("Open-Meteo Live API".into());
        } else {
            sources.push("Open-Meteo (Offline)".into());
        }

        let f_days = f
            .get("forecast_days")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let f_rows: Vec<String> = f_days
            .iter()
            .map(|day| {
                let p_sum = day
                    .get("rainfall_mm")
                    .or_else(|| day.get("precipitation_sum"))
                    .and_then(Value::as_f64);
                let p_badge = match p_sum {
                    None => "N/A".to_string(),
                    Some(v) if v > 10.0 => format!("🌧️ **{v} mm**"),
                    Some(v) => format!("{v} mm"),
                };
                let t_max = day
                    .get("temp_max")
                    .and_then(Value::as_f64)
                    .map(|v| format!("{v}°C"))
                    .unwrap_or_else(|| "N/A".into());
                let t_min = day
                    .get("temp_min")
                    .and_then(Value::as_f64)
                    .map(|v| format!("{v}°C"))
                    .unwrap_or_else(|| "N/A".into());
                let date_str = day.get("date").and_then(Value::as_str).unwrap_or("");
                let tail: String = date_str
                    .chars()
                    .rev()
                    .take(5)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                format!(
                    "| {} ({}) | {} | {} / {} | {} |",
                    day.get("day").and_then(Value::as_str).unwrap_or(""),
                    tail,
                    day.get("condition")
                        .and_then(Value::as_str)
                        .unwrap_or("N/A"),
                    t_max,
                    t_min,
                    p_badge,
                )
            })
            .collect();

        let forecast_section = if f_rows.is_empty() {
            "**5-Day Outlook:** Forecast unavailable while meteorological feed is offline."
                .to_string()
        } else {
            format!(
                "**5-Day Outlook & Rainfall Forecast:**\n\n| Day | Condition | Max / Min Temp | Expected Rain |\n| :--- | :--- | :--- | :--- |\n{}",
                f_rows.join("\n")
            )
        };

        let temp_s = w
            .get("temperature_c")
            .and_then(Value::as_f64)
            .map(|v| format!("{v}°C"))
            .unwrap_or_else(|| "Offline (No Data)".into());
        let hum_s = w
            .get("humidity_pct")
            .and_then(Value::as_f64)
            .map(|v| format!("{v}%"))
            .unwrap_or_else(|| "No Data".into());
        let wind_s = w
            .get("wind_speed_kmh")
            .and_then(Value::as_f64)
            .map(|v| format!("{v} km/h"))
            .unwrap_or_else(|| "No Data".into());
        let r24_s = w
            .get("rainfall_24h_mm")
            .and_then(Value::as_f64)
            .map(|v| format!("**{v} mm**"))
            .unwrap_or_else(|| "**No Data (Telemetry Offline)**".into());
        let r7_s = w
            .get("rainfall_7d_cumulative_mm")
            .and_then(Value::as_f64)
            .map(|v| format!("{v} mm"))
            .unwrap_or_else(|| "No Data".into());

        let reply = format!(
            "### 🌦️ Meteorological Report: **{loc_name}**, {loc_state}\n\n\
             **Current Observations (as of {}):**\n\
             - **Weather:** {} *(Status: {})*\n\
             - **Temperature:** {temp_s} (Humidity: {hum_s}, Wind: {wind_s})\n\
             - **Past 24h Precipitation:** {r24_s}\n\
             - **7-Day Cumulative Rainfall:** {r7_s}\n\
             - **Estimated Soil Moisture:** N/A\n\n\
             {forecast_section}\n\n\
             > [!NOTE]\n> Data ingested directly from Open-Meteo calibrated grid (Timezone: Asia/Kolkata). IMD remains the sole statutory authority for official meteorological alerts.",
            w.get("timestamp_ist").and_then(Value::as_str).unwrap_or(""),
            w.get("weather_condition").and_then(Value::as_str).unwrap_or("Unavailable"),
            w.get("data_status").and_then(Value::as_str).unwrap_or("OFFLINE"),
        );
        return (reply, sources, tools_used, resolved_loc);
    }

    tools_used.extend([
        "resolve_location".into(),
        "get_hazard_assessment".into(),
        "get_district_asi".into(),
    ]);
    let loc_name = resolved_loc
        .as_ref()
        .and_then(|l| l.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("Selected Location");
    let loc_state = resolved_loc
        .as_ref()
        .and_then(|l| l.get("state"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let hazard = tool_get_hazard_assessment(deps, resolved_loc.as_ref()).await;
    let trend = hazard
        .get("rainfall_trend_7d")
        .and_then(Value::as_array)
        .map(|a| a.as_slice());
    let asi = tool_get_district_asi(deps, resolved_loc.as_ref(), trend).await;

    sources.push("LGD 788 Database".into());
    if hazard.get("weather_status").and_then(Value::as_str) != Some("OFFLINE") {
        sources.push("Open-Meteo Telemetry".into());
    }
    if hazard.get("hazard_status").and_then(Value::as_str) == Some("LIVE_MODEL") {
        sources.push("XGBoost Hazard Model".into());
    }
    if matches!(
        hazard.get("satellite_status").and_then(Value::as_str),
        Some("FRESH" | "RECENT")
    ) {
        let ssrc = hazard
            .get("satellite_observations")
            .and_then(|s| s.get("satellite_source"))
            .and_then(Value::as_str)
            .unwrap_or("Copernicus / NASA FIRMS");
        sources.push(ssrc.into());
    }

    let cat = hazard.get("risk_category").and_then(Value::as_str);
    let badge = match cat {
        Some("Critical") => "🔴 **CRITICAL HAZARD**",
        Some("High") => "🟠 **HIGH HAZARD**",
        Some("Moderate") => "🟡 **MODERATE HAZARD**",
        Some("Low") => "🟢 **LOW HAZARD**",
        _ => "⚪ **AWAITING LIVE WEATHER OBSERVATION (TERRAIN BASELINE ONLY)**",
    };

    let sat = hazard.get("satellite_observations");
    let veg_txt = sat
        .and_then(|s| s.get("vegetation_ndvi"))
        .and_then(Value::as_f64)
        .map(|v| format!("{v:.2}"))
        .unwrap_or_else(|| "No Data".into());
    let soil_txt = sat
        .and_then(|s| s.get("bare_soil_pct"))
        .and_then(Value::as_f64)
        .map(|v| format!("{v}%"))
        .unwrap_or_else(|| "No Data".into());
    let fire_txt = match sat
        .and_then(|s| s.get("fire_hotspots_detected"))
        .and_then(Value::as_bool)
    {
        Some(true) => "🔥 Active Fire Hotspots Detected",
        Some(false) => "None Detected",
        None => "No Data",
    };
    let haz_idx_txt = match (hazard.get("hazard_index").and_then(Value::as_f64), cat) {
        (Some(hi), Some(c)) => format!("**{hi}** ({c})"),
        _ => "**NO DATA** (Weather offline — zero-fabrication policy)".to_string(),
    };
    let rain_txt = hazard
        .get("observed_rainfall_24h")
        .and_then(Value::as_f64)
        .map(|v| format!("{v} mm"))
        .unwrap_or_else(|| "Offline / No Data".into());
    let asi_txt = match asi
        .get("antecedent_saturation_index_mm")
        .and_then(Value::as_f64)
    {
        Some(v) => format!(
            "{v} mm ({})",
            asi.get("saturation_status")
                .and_then(Value::as_str)
                .unwrap_or("Normal")
        ),
        None => asi
            .get("saturation_status")
            .and_then(Value::as_str)
            .unwrap_or("Unavailable")
            .to_string(),
    };
    let fos_txt = hazard
        .get("factor_of_safety")
        .and_then(Value::as_f64)
        .map(|v| format!("{v}"))
        .unwrap_or_else(|| "N/A".into());

    let reply = format!(
        "### 🏔️ Multi-Hazard Intelligence Brief: **{loc_name}**, {loc_state}\n\n\
         **Timestamp:** {}\n\
         **Status:** {badge}\n\n\
         **Physical Geomorphology & Hazard Metrics:**\n\
         - **Landslide Hazard Index (Uncalibrated):** {haz_idx_txt}\n\
         - **Terrain Susceptibility Score:** {}/1.000 (Slope: {}°, Elev: {}m)\n\
         - **Factor of Safety (FoS):** {fos_txt}\n\
         - **Antecedent Saturation (ASI):** {asi_txt}\n\
         - **Observed 24h Rainfall:** {rain_txt}\n\
         - **Flash Flood Category:** {}\n\n\
         **Copernicus & NASA Satellite Telemetry:**\n\
         - **Vegetation Index (NDVI):** {veg_txt}\n\
         - **Bare Soil Fraction:** {soil_txt}\n\
         - **NASA FIRMS Hotspots:** {fire_txt}\n\
         - **Satellite Source:** {}\n\n\
         > **Advisory Disclaimer:** {ADVISORY_NOTICE}",
        hazard
            .get("timestamp_ist")
            .and_then(Value::as_str)
            .unwrap_or(""),
        hazard
            .get("terrain_susceptibility_score")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        hazard
            .get("slope_deg")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        hazard
            .get("elevation_m")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as i64,
        hazard
            .get("flood_risk_category")
            .and_then(Value::as_str)
            .unwrap_or("NO DATA"),
        sat.and_then(|s| s.get("satellite_source"))
            .and_then(Value::as_str)
            .unwrap_or("pending"),
    );
    (reply, sources, tools_used, resolved_loc)
}

async fn run_openai_compatible_chat(
    deps: &AssistantDeps<'_>,
    message: &str,
    current_location: Option<&Value>,
    history: &[HashMap<String, String>],
    endpoint_url: &str,
    default_model: &str,
    provider_label: &str,
) -> (String, Vec<String>, Vec<String>, Option<Value>) {
    let api_key = &deps.settings.llm_api_key;
    if api_key.is_empty() {
        return execute_grounded_fallback(deps, message, current_location).await;
    }

    let resolved_loc = resolve_location(message, current_location, deps.locations);
    let mut sources = vec!["LGD 788 Database".to_string()];
    let mut tools_used = vec!["resolve_location".to_string()];
    let mut live_ctx = String::new();
    if let Some(ref loc) = resolved_loc {
        let haz = tool_get_hazard_assessment(deps, Some(loc)).await;
        live_ctx = format!("\n[GROUNDED TELEMETRY SUMMARY: {haz}]");
        if haz.get("weather_status").and_then(Value::as_str) != Some("OFFLINE") {
            sources.push("Open-Meteo Live API".into());
        }
    }

    let mut msgs = vec![json!({"role": "system", "content": SYSTEM_PROMPT})];
    let hist_slice = if history.len() > 3 {
        &history[history.len() - 3..]
    } else {
        history
    };
    for turn in hist_slice {
        let role = if turn.get("role").map(|s| s.as_str()) == Some("user") {
            "user"
        } else {
            "assistant"
        };
        msgs.push(
            json!({"role": role, "content": turn.get("content").cloned().unwrap_or_default()}),
        );
    }
    msgs.push(json!({"role": "user", "content": format!("{live_ctx}\n{message}")}));

    let mut model_name = if deps.settings.llm_model.is_empty() {
        default_model.to_string()
    } else {
        deps.settings.llm_model.clone()
    };
    if provider_label == "openrouter" && model_name == "gemini-1.5-flash" {
        model_name = default_model.to_string();
    }

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let mut req = client.post(endpoint_url).bearer_auth(api_key).json(
        &json!({"model": model_name, "messages": msgs, "temperature": 0.15, "max_tokens": 800}),
    );
    if provider_label == "openrouter" {
        req = req.header("X-Title", "LANDSAFE-NER");
    }

    if let Ok(resp) = req.send().await {
        if resp.status().as_u16() == 200 {
            if let Ok(body) = resp.json::<Value>().await {
                if let Some(text) = body
                    .get("choices")
                    .and_then(Value::as_array)
                    .and_then(|c| c.first())
                    .and_then(|c| c.get("message"))
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_str)
                {
                    if !text.is_empty() {
                        tools_used.push(format!("{provider_label}_grounded_synthesis"));
                        return (text.to_string(), sources, tools_used, resolved_loc);
                    }
                }
            }
        }
    }

    execute_grounded_fallback(deps, message, current_location).await
}

async fn run_gemini_chat(
    deps: &AssistantDeps<'_>,
    message: &str,
    current_location: Option<&Value>,
    history: &[HashMap<String, String>],
) -> (String, Vec<String>, Vec<String>, Option<Value>) {
    let api_key = &deps.settings.llm_api_key;
    if api_key.is_empty() {
        return execute_grounded_fallback(deps, message, current_location).await;
    }

    let resolved_loc = resolve_location(message, current_location, deps.locations);
    let mut sources = vec!["LGD 788 Database".to_string()];
    let mut tools_used = vec!["resolve_location".to_string()];
    let mut live_ctx = String::new();
    if let Some(ref loc) = resolved_loc {
        let haz = tool_get_hazard_assessment(deps, Some(loc)).await;
        live_ctx = format!("\n[GROUNDED TELEMETRY SUMMARY: {haz}]");
        if haz.get("weather_status").and_then(Value::as_str) != Some("OFFLINE") {
            sources.push("Open-Meteo Live API".into());
        }
    }

    let mut contents = Vec::new();
    let hist_slice = if history.len() > 3 {
        &history[history.len() - 3..]
    } else {
        history
    };
    for turn in hist_slice {
        let role = if turn.get("role").map(|s| s.as_str()) == Some("user") {
            "user"
        } else {
            "model"
        };
        contents.push(json!({"role": role, "parts": [{"text": turn.get("content").cloned().unwrap_or_default()}]}));
    }

    let ctx_prefix = match &resolved_loc {
        Some(l) => format!(
            "[Current District: {}, {}, {} (Coordinates: {}, {})]{live_ctx}\n",
            l.get("name").and_then(Value::as_str).unwrap_or(""),
            l.get("district").and_then(Value::as_str).unwrap_or(""),
            l.get("state").and_then(Value::as_str).unwrap_or(""),
            l.get("latitude").and_then(Value::as_f64).unwrap_or(0.0),
            l.get("longitude").and_then(Value::as_f64).unwrap_or(0.0),
        ),
        None => String::new(),
    };
    contents.push(json!({"role": "user", "parts": [{"text": format!("{ctx_prefix}{message}")}]}));

    let model = if deps.settings.llm_model.is_empty() {
        "gemini-1.5-flash"
    } else {
        deps.settings.llm_model.as_str()
    };
    let url =
        format!("https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(6))
        .build()
        .unwrap_or_else(|_| reqwest::Client::new());

    let payload = json!({
        "systemInstruction": {"parts": [{"text": SYSTEM_PROMPT}]},
        "contents": contents,
        "generationConfig": {"temperature": 0.15, "maxOutputTokens": 800},
    });
    if let Ok(resp) = client
        .post(&url)
        .header("x-goog-api-key", api_key)
        .json(&payload)
        .send()
        .await
    {
        if resp.status().as_u16() == 200 {
            if let Ok(body) = resp.json::<Value>().await {
                let text = body
                    .get("candidates")
                    .and_then(Value::as_array)
                    .and_then(|c| c.first())
                    .and_then(|c| c.get("content"))
                    .and_then(|c| c.get("parts"))
                    .and_then(Value::as_array)
                    .map(|parts| {
                        parts
                            .iter()
                            .filter(|p| p.get("thought").and_then(Value::as_bool) != Some(true))
                            .filter_map(|p| p.get("text").and_then(Value::as_str))
                            .collect::<String>()
                    })
                    .unwrap_or_default();
                if !text.is_empty() {
                    tools_used.push("gemini_direct_grounded_synthesis".into());
                    return (text, sources, tools_used, resolved_loc);
                }
            }
        }
    }

    execute_grounded_fallback(deps, message, current_location).await
}

fn dedup_preserve(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item);
        }
    }
    out
}

pub async fn generate_assistant_response(
    deps: &AssistantDeps<'_>,
    message: &str,
    current_location: Option<&Value>,
    history: &[HashMap<String, String>],
) -> Value {
    let provider = deps.settings.llm_provider.to_ascii_lowercase();
    let (reply, sources, tools, loc) =
        if provider == "gemini" && !deps.settings.llm_api_key.is_empty() {
            run_gemini_chat(deps, message, current_location, history).await
        } else if provider == "openai" && !deps.settings.llm_api_key.is_empty() {
            run_openai_compatible_chat(
                deps,
                message,
                current_location,
                history,
                "https://api.openai.com/v1/chat/completions",
                "gpt-4o-mini",
                "openai",
            )
            .await
        } else if provider == "openrouter" && !deps.settings.llm_api_key.is_empty() {
            run_openai_compatible_chat(
                deps,
                message,
                current_location,
                history,
                "https://openrouter.ai/api/v1/chat/completions",
                "openrouter/free",
                "openrouter",
            )
            .await
        } else {
            execute_grounded_fallback(deps, message, current_location).await
        };

    let ctx_loc = loc.map(|l| {
        json!({
            "name": l.get("name"),
            "district": l.get("district"),
            "state": l.get("state"),
            "latitude": l.get("latitude"),
            "longitude": l.get("longitude"),
        })
    });

    json!({
        "reply": reply,
        "sources": dedup_preserve(sources),
        "tools_used": dedup_preserve(tools),
        "timestamp_ist": get_ist_now_str(),
        "context_location": ctx_loc,
        "advisory": ADVISORY_NOTICE,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_location_handles_aliases_and_cities() {
        let locs = vec![
            json!({"id": 1, "name": "Wayanad", "district": "Wayanad", "state": "Kerala", "latitude": 11.68, "longitude": 76.13, "slope": 22.0, "elevation": 780.0}),
            json!({"id": 2, "name": "Chamoli", "district": "Chamoli", "state": "Uttarakhand", "latitude": 30.40, "longitude": 79.33, "slope": 31.0, "elevation": 1600.0}),
        ];
        let r = resolve_location("What about Joshimath right now?", None, &locs).expect("resolved");
        assert_eq!(r["name"], "Chamoli");
    }
}
