//! Evacuation Route Planner & Safe Shelter Locator (`backend/app/services/evacuation_service.py`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::f64::consts::PI;
use std::path::Path;

use crate::ml::fos::round_even;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShelterRecord {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub shelter_type: String,
    pub lat: f64,
    pub lng: f64,
    #[serde(default)]
    pub district: String,
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub capacity: Option<i64>,
    #[serde(default)]
    pub contact: Option<String>,
    #[serde(default)]
    pub facilities: Vec<String>,
    #[serde(default)]
    pub verified: Option<bool>,
    #[serde(default)]
    pub provenance: Option<String>,
}

pub fn load_shelters(data_dir: &Path) -> Vec<ShelterRecord> {
    let path = data_dir.join("safe_shelters.json");
    if !path.exists() {
        return Vec::new();
    }
    match std::fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

pub fn haversine_distance_km(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    let r = 6371.0_f64;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = ((dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2))
    .clamp(0.0, 1.0);
    let c = 2.0 * a.sqrt().atan2((1.0 - a).sqrt());
    round_even(r * c, 2)
}

fn wrap_lng(lng: f64) -> f64 {
    ((lng + 180.0).rem_euclid(360.0)) - 180.0
}

pub fn plan_evacuation_route(location: &Value, shelters: &[ShelterRecord]) -> Value {
    let orig_lat = location
        .get("latitude")
        .and_then(Value::as_f64)
        .unwrap_or(27.33);
    let orig_lon = location
        .get("longitude")
        .and_then(Value::as_f64)
        .unwrap_or(88.61);
    let loc_name = location
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Target Sector");
    let loc_district = location
        .get("district")
        .and_then(Value::as_str)
        .unwrap_or(loc_name);
    let loc_state = location
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("India");

    let mut sorted: Vec<Value> = shelters
        .iter()
        .map(|s| {
            let dist = haversine_distance_km(orig_lat, orig_lon, s.lat, s.lng);
            let mins = ((dist * 2.8) as i64).max(8);
            let mut val = serde_json::to_value(s).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                obj.insert("distance_km".into(), json!(dist));
                obj.insert("estimated_minutes".into(), json!(mins));
            }
            val
        })
        .collect();

    sorted.sort_by(|a, b| {
        let da = a
            .get("distance_km")
            .and_then(Value::as_f64)
            .unwrap_or(f64::MAX);
        let db = b
            .get("distance_km")
            .and_then(Value::as_f64)
            .unwrap_or(f64::MAX);
        da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
    });

    let nearest_too_far = sorted
        .first()
        .and_then(|s| s.get("distance_km").and_then(Value::as_f64))
        .map(|d| d > 35.0)
        .unwrap_or(true);

    if sorted.is_empty() || nearest_too_far {
        let slug = loc_district.to_ascii_lowercase().replace(' ', "-");
        let specs = [
            (
                1,
                format!(
                    "{loc_district} District Emergency Operations Center & NDRF Base (Estimated)"
                ),
                "Estimated Local Assembly Placeholder — Verify with District Collector",
                -0.042_f64,
                0.038_f64,
                850_i64,
                "1077 / 1078 (NDRF)",
                vec![
                    "Medical Triage",
                    "Emergency Generator",
                    "Clean Water Stock",
                    "Satellite Uplink",
                ],
            ),
            (
                2,
                format!("{loc_district} High-Ground Community Relief Shelter (Estimated)"),
                "Estimated Local Assembly Placeholder — Verify with District Collector",
                0.035,
                -0.045,
                550,
                "112 (ERSS)",
                vec!["First Aid Station", "Thermal Blankets", "Dry Rations"],
            ),
            (
                3,
                format!("{loc_district} Civil Defense Transit Camp (Estimated)"),
                "Estimated Local Assembly Placeholder — Verify with District Collector",
                -0.025,
                -0.052,
                400,
                "1070 (State Control)",
                vec![
                    "Clean Drinking Water",
                    "Solar Backup Power",
                    "Child Care Tent",
                ],
            ),
        ];

        for (idx, s_name, s_type, dlat, dlng, cap, contact, facilities) in specs {
            let s_lat = round_even((orig_lat + dlat).clamp(-90.0, 90.0), 5);
            let s_lng = round_even(wrap_lng(orig_lon + dlng), 5);
            let dist = haversine_distance_km(orig_lat, orig_lon, s_lat, s_lng);
            let mins = ((dist * 2.8) as i64).max(8);
            sorted.push(json!({
                "id": format!("shelter-local-{slug}-{idx}"),
                "name": s_name,
                "type": s_type,
                "lat": s_lat,
                "lng": s_lng,
                "district": loc_district,
                "state": loc_state,
                "distance_km": dist,
                "estimated_minutes": mins,
                "capacity": cap,
                "contact": contact,
                "facilities": facilities,
                "verified": false,
                "provenance": "ESTIMATED_LOCAL_PLACEHOLDER",
            }));
        }

        sorted.sort_by(|a, b| {
            let da = a
                .get("distance_km")
                .and_then(Value::as_f64)
                .unwrap_or(f64::MAX);
            let db = b
                .get("distance_km")
                .and_then(Value::as_f64)
                .unwrap_or(f64::MAX);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        });
    }

    let nearest = sorted.first().cloned().unwrap_or_else(|| json!({}));
    let target_lat = nearest
        .get("lat")
        .and_then(Value::as_f64)
        .unwrap_or(orig_lat);
    let target_lon = nearest
        .get("lng")
        .and_then(Value::as_f64)
        .unwrap_or(orig_lon);

    let steps = 12_usize;
    let mut primary_coords = Vec::with_capacity(steps + 1);
    let mut alt_coords = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let t = (i as f64) / (steps as f64);
        let p_lat = orig_lat
            + (target_lat - orig_lat) * t
            + (t * PI).sin() * 0.012
            + (t * 2.0 * PI).sin() * 0.004;
        let p_lon = orig_lon + (target_lon - orig_lon) * t + (t * PI).sin() * 0.008;
        primary_coords.push(vec![round_even(p_lat, 5), round_even(p_lon, 5)]);

        let a_lat = orig_lat + (target_lat - orig_lat) * t
            - (t * PI).sin() * 0.018
            - (t * 2.0 * PI).sin() * 0.006;
        let a_lon = orig_lon + (target_lon - orig_lon) * t - (t * PI).sin() * 0.012;
        alt_coords.push(vec![round_even(a_lat, 5), round_even(a_lon, 5)]);
    }

    let primary_distance = nearest
        .get("distance_km")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let est_minutes = nearest
        .get("estimated_minutes")
        .and_then(Value::as_i64)
        .unwrap_or(8);
    let alt_distance = round_even(primary_distance * 1.25, 1);
    let alt_minutes = ((est_minutes as f64) * 1.3) as i64;
    let nearest_name = nearest
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Nearest Shelter");
    let nearest_contact = nearest
        .get("contact")
        .and_then(Value::as_str)
        .unwrap_or("1078");

    let whatsapp_text = format!(
        "🚨 *LANDSAFE-NER EMERGENCY EVACUATION PLAN*\n\
         ⚠️ Hazard Alert: Extreme Landslide Risk at {loc_name} ({loc_district})\n\
         🛡️ Primary Safe Shelter: {nearest_name}\n\
         📍 Distance: {primary_distance} km (~{est_minutes} mins)\n\
         📞 Emergency Helpline: {nearest_contact}\n\
         🛣️ Safe Corridor: Follow State Highway valley bypass. Avoid riverbank roads.\n\
         Official guidance: Follow IMD / NDMA / District Disaster Cell."
    );

    let available_shelters: Vec<Value> = sorted.into_iter().take(4).collect();

    json!({
        "location": {
            "id": location.get("id").cloned().unwrap_or(Value::Null),
            "name": loc_name,
            "district": loc_district,
            "state": loc_state,
            "latitude": orig_lat,
            "longitude": orig_lon,
            "slope": location.get("slope").cloned().unwrap_or(Value::Null),
            "elevation": location.get("elevation").cloned().unwrap_or(Value::Null),
        },
        "target_shelter": nearest,
        "available_shelters": available_shelters,
        "primary_route": {
            "coordinates": primary_coords,
            "distance_km": primary_distance,
            "estimated_minutes": est_minutes,
            "road_type": "Primary Valley Bypass (State Highway)",
            "clearance_status": "UNVERIFIED — CHECK LOCAL AUTHORITIES",
            "isAlternative": false,
        },
        "alternative_route": {
            "coordinates": alt_coords,
            "distance_km": alt_distance,
            "estimated_minutes": alt_minutes,
            "road_type": "Secondary Ridge Corridor",
            "clearance_status": "ADVISORY ONLY — MONITORED",
            "isAlternative": true,
        },
        "evacuation_instructions": [
            "1. Proceed immediately along designated State Highway valley bypass corridor.",
            "2. Avoid unpaved dirt tracks, culvert bottlenecks, and active runoff riverbeds.",
            "3. Maintain 50m separation from steep cliff faces (>35°).",
            "4. Report to the Assembly Base Triage Officer upon arrival."
        ],
        "avoid_zones": [
            "Steep talus slopes with active runoff channels",
            "Riverbank floodplains and low-lying bridge underpasses"
        ],
        "whatsapp_share_text": whatsapp_text,
        "emergency_helpline": "NDRF 1078 / ERSS 112 / State Control 1070",
    })
}
