//! Quarantined demo-mode synthetic satellite estimator (`backend/demo/fake_satellite.py`).

use chrono::{Duration, Utc};
use serde_json::{json, Value};

use crate::core::mode::DEMO_LABEL;
use crate::ml::fos::round_even;

pub fn compute_satellite_indices(
    elevation: f64,
    slope: f64,
    lat: f64,
    _lon: f64,
    is_monsoon: bool,
) -> Value {
    let now = Utc::now();

    let (snow_cover, snowmelt_rate) = if elevation > 2500.0 {
        let sc = ((elevation - 2200.0) * 0.035 + if lat > 27.5 { 25.0 } else { 10.0 }).min(92.0);
        let sm = if is_monsoon {
            round_even(sc * 0.08, 2)
        } else {
            0.4
        };
        (sc, sm)
    } else if elevation > 1800.0 {
        let sc = round_even(((elevation - 1800.0) * 0.015).max(0.0), 1);
        (sc, 0.2)
    } else {
        (0.0, 0.0)
    };

    let bare_soil = round_even(
        (slope * 0.95 + if elevation < 1000.0 { 15.0 } else { 5.0 }).clamp(8.0, 75.0),
        1,
    );
    let ndvi = round_even(
        (0.85 - (bare_soil / 100.0) * 0.5 - if snow_cover > 30.0 { 0.2 } else { 0.0 })
            .clamp(0.15, 0.88),
        2,
    );
    let farm_change = slope > 20.0 && slope < 38.0 && bare_soil > 30.0 && ndvi > 0.45;
    let flood_flag = elevation < 150.0 && slope < 8.0 && lat < 26.5;

    json!({
        "data_mode": DEMO_LABEL,
        "status": "RECENT",
        "snow_cover_pct": snow_cover,
        "snowmelt_rate": snowmelt_rate,
        "bare_soil_pct": bare_soil,
        "vegetation_index": ndvi,
        "farm_change_flag": farm_change,
        "flood_extent_flag": flood_flag,
        "fire_detected": Value::Null,
        "bhoonidhi_scene": Value::Null,
        "source": format!("{DEMO_LABEL} — synthetic, derived from elevation/slope only"),
        "last_updated": (now - Duration::hours(4)).to_rfc3339(),
        "disclaimer": format!("{DEMO_LABEL}. Not derived from any satellite observation."),
        "data_status": {
            "status": "RECENT",
            "data_mode": DEMO_LABEL,
            "source": "demo_synthetic",
        }
    })
}
