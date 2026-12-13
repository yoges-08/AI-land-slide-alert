//! Cached Location Directory (788 LGD Districts + Sector Sites)
//! (`backend/app/api/routes.py` location loader & Sector->District resolver).

use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;

use crate::error::AppError;
use crate::models::db::DbPool;

pub const FABRICATED_FIELDS: &[&str] = &[
    "risk_probability",
    "risk_category",
    "flood_risk_category",
    "key_risk_factors",
    "snow_cover_pct",
    "snowmelt_rate",
    "bare_soil_pct",
    "vegetation_index",
    "farm_change_flag",
    "flood_extent_flag",
    "historical_landslides",
    "distance_road",
    "distance_river",
    "aspect",
    "land_cover",
    "satellite_source",
    "is_sample_data",
];

fn classify_provenance(name: &str) -> &'static str {
    if name.contains("Sector-") {
        "SYNTHETIC_SEED"
    } else {
        "CURATED_SEED"
    }
}

pub fn load_all_locations(data_dir: &Path) -> Vec<Value> {
    let mut cleaned: Vec<Value> = Vec::new();
    let mut curated_images: HashMap<(String, String), String> = HashMap::new();
    let mut sector_items: Vec<Map<String, Value>> = Vec::new();

    let ne_path = data_dir.join("ne_india_locations.json");
    if ne_path.exists() {
        if let Ok(raw) = std::fs::read_to_string(&ne_path) {
            if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(&raw) {
                for rec in items {
                    let Some(obj) = rec.as_object() else {
                        continue;
                    };
                    let st = obj
                        .get("state")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let dist = obj
                        .get("district")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let name = obj.get("name").and_then(Value::as_str).unwrap_or("");
                    if let Some(img) = obj.get("image_url").and_then(Value::as_str) {
                        if !img.is_empty() {
                            curated_images.insert((st.clone(), dist), img.to_string());
                            curated_images.insert((st, name.to_ascii_lowercase()), img.to_string());
                        }
                    }

                    if name.contains("Sector-") {
                        let mut item = Map::new();
                        for (k, v) in obj {
                            if !FABRICATED_FIELDS.contains(&k.as_str()) {
                                item.insert(k.clone(), v.clone());
                            }
                        }
                        item.insert("provenance".into(), json!(classify_provenance(name)));
                        item.insert("data_status".into(), json!("NO_DATA"));
                        sector_items.push(item);
                    }
                }
            }
        }
    }

    let lgd_path = data_dir.join("lgd_administrative_units.json");
    let geo_path = data_dir.parent().map(|p| {
        p.join("..")
            .join("frontend")
            .join("data")
            .join("geo_data.json")
    });
    let src_path = if lgd_path.exists() {
        Some(lgd_path)
    } else {
        geo_path.filter(|p| p.exists())
    };

    if let Some(path) = src_path {
        if let Ok(raw) = std::fs::read_to_string(&path) {
            if let Ok(data) = serde_json::from_str::<Value>(&raw) {
                if let Some(districts) = data.get("districts").and_then(Value::as_array) {
                    for (idx, d) in districts.iter().enumerate() {
                        let st = d
                            .get("state")
                            .or_else(|| d.get("s"))
                            .and_then(Value::as_str)
                            .unwrap_or("Unknown");
                        let dist_name = d
                            .get("name")
                            .or_else(|| d.get("n"))
                            .and_then(Value::as_str)
                            .unwrap_or("Unknown");
                        let key = (st.to_ascii_lowercase(), dist_name.to_ascii_lowercase());
                        let ll = d.get("ll").and_then(Value::as_array);
                        let lat = d
                            .get("latitude")
                            .and_then(Value::as_f64)
                            .or_else(|| ll.and_then(|a| a.first()).and_then(Value::as_f64))
                            .unwrap_or(20.0);
                        let lon = d
                            .get("longitude")
                            .and_then(Value::as_f64)
                            .or_else(|| ll.and_then(|a| a.get(1)).and_then(Value::as_f64))
                            .unwrap_or(78.0);
                        let tier = d.get("tier").and_then(Value::as_i64).unwrap_or(1);
                        let elev = d
                            .get("elevation_m")
                            .or_else(|| d.get("e"))
                            .and_then(Value::as_f64)
                            .unwrap_or(500.0);
                        let slope = d
                            .get("slope_deg")
                            .or_else(|| d.get("sl"))
                            .and_then(Value::as_f64)
                            .unwrap_or(15.0);
                        let geom_status = d
                            .get("geometry_status")
                            .or_else(|| d.get("status"))
                            .and_then(Value::as_str)
                            .unwrap_or("AVAILABLE");
                        let img = d
                            .get("image_url")
                            .and_then(Value::as_str)
                            .map(|s| s.to_string())
                            .or_else(|| curated_images.get(&key).cloned());
                        let coverage_tier = if tier == 1 {
                            "FULL_HAZARD_MONITORING"
                        } else if tier == 2 {
                            "SCREENING"
                        } else {
                            "PLAINS"
                        };

                        cleaned.push(json!({
                            "id": (idx + 1) as i64,
                            "name": dist_name,
                            "district": dist_name,
                            "state": st,
                            "lgd_code": d.get("lgd_code").cloned().unwrap_or(Value::Null),
                            "lgd_state_code": d.get("lgd_state_code").cloned().unwrap_or(Value::Null),
                            "latitude": lat,
                            "longitude": lon,
                            "elevation": elev,
                            "slope": slope,
                            "soil_type": d.get("soil").and_then(Value::as_str).unwrap_or("Clay Loam"),
                            "geology": d.get("geo").and_then(Value::as_str).unwrap_or("Sedimentary"),
                            "coverage_tier": coverage_tier,
                            "has_prediction": tier == 1,
                            "geometry_status": geom_status,
                            "terrain_provenance": "ESTIMATED / HEURISTIC — pending Copernicus GLO-30 DEM ingestion (see ARCHITECTURE.md)",
                            "image_url": img,
                            "provenance": "CURATED_SEED",
                            "data_status": "NO_DATA",
                        }));
                    }
                }
            }
        }
    }

    for (next_id, mut s_item) in ((cleaned.len() + 1) as i64..).zip(sector_items) {
        s_item.insert("id".into(), json!(next_id));
        cleaned.push(Value::Object(s_item));
    }

    cleaned
}

pub fn find_location_by_id(locations: &[Value], loc_id: i64) -> Result<&Value, AppError> {
    locations
        .iter()
        .find(|l| l.get("id").and_then(Value::as_i64) == Some(loc_id))
        .ok_or_else(|| AppError::NotFound(format!("Location ID {loc_id} not found.")))
}

pub async fn resolve_db_district_id(loc: &Value, db: &DbPool, locations: &[Value]) -> i64 {
    let loc_id = loc.get("id").and_then(Value::as_i64).unwrap_or(1);
    if loc_id <= 788 {
        return loc_id;
    }

    let raw_dist = loc
        .get("district")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let dist_name = match raw_dist.to_ascii_lowercase().as_str() {
        "the nilgiris" => "Nilgiris",
        "north sikkim" => "Mangan",
        "west sikkim" => "Gyalshing",
        "east sikkim" => "Gangtok",
        "south sikkim" => "Namchi",
        _ => raw_dist,
    };
    let state_name = loc
        .get("state")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    if !dist_name.is_empty() {
        if let Ok(all) = db.list_all_districts().await {
            if !state_name.is_empty() {
                if let Some(hit) = all.iter().find(|d| {
                    d.name.eq_ignore_ascii_case(dist_name)
                        && d.state_name.eq_ignore_ascii_case(state_name)
                }) {
                    return hit.id;
                }
            }
            if let Some(hit) = all.iter().find(|d| d.name.eq_ignore_ascii_case(dist_name)) {
                return hit.id;
            }
        }

        for candidate in locations {
            let cid = candidate.get("id").and_then(Value::as_i64).unwrap_or(0);
            if cid > 0 && cid <= 788 {
                let cd = candidate
                    .get("district")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let cs = candidate.get("state").and_then(Value::as_str).unwrap_or("");
                if cd.eq_ignore_ascii_case(dist_name)
                    && (state_name.is_empty() || cs.eq_ignore_ascii_case(state_name))
                {
                    return cid;
                }
            }
        }
    }

    loc_id
}
