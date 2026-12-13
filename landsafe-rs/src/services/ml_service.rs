//! Pure-Rust ML Inference, Simulation & Model Info Service (`backend/app/services/ml_service.py`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::error::AppError;
use crate::ml::fos::{compute_geotechnical_fos, round_even};
use crate::ml::shap::tree_shap;
use crate::ml::{LandslideInput, MlEngine};
use crate::models::schema::KeyRiskFactors;

pub const INDEX_NOTE: &str = "Unitless hazard index on [0,1]. NOT a probability, likelihood or \
    confidence. The model was trained on synthetic, formula-derived \
    labels and has never been validated against observed landslide \
    events. Superseded in M6.";

pub const CONFIDENCE_NOTE: &str = "This hazard index has not been validated against observed landslides. Use IMD/NDMA guidance as the authoritative source.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PredictionOutput {
    pub hazard_index: f64,
    pub risk_category: String,
    pub flood_index: Option<f64>,
    pub flood_risk_category: Option<String>,
    pub factor_of_safety: f64,
    pub susceptibility_score: f64,
    pub trigger_score: f64,
    pub model_uncertainty: f64,
    pub key_risk_factors: KeyRiskFactors,
    pub top_factors: Map<String, Value>,
    pub shap_values: Map<String, Value>,
    pub model_version: String,
    pub calibration: String,
    pub index_note: String,
    pub training_data: String,
    pub confidence_note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimulationOutput {
    pub original_hazard_index: f64,
    pub simulated_hazard_index: f64,
    pub original_risk_category: String,
    pub simulated_risk_category: String,
    pub delta_index: f64,
    pub simulated_flood_index: Option<f64>,
    pub simulated_flood_category: Option<String>,
    pub simulated_key_factors: KeyRiskFactors,
    pub factor_changes: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractiveContribution {
    pub factor: String,
    pub value: String,
    pub contribution: f64,
    pub is_positive: bool,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InteractiveSimOutput {
    pub probability: f64,
    pub hazard_index: f64,
    pub risk_level: String,
    pub risk_category: String,
    pub calibration: String,
    pub index_note: String,
    pub shap_values: Value,
    pub contributions: Vec<InteractiveContribution>,
}

fn risk_category_from_index(idx: f64) -> &'static str {
    if idx >= 0.80 {
        "Critical"
    } else if idx >= 0.60 {
        "High"
    } else if idx >= 0.35 {
        "Moderate"
    } else {
        "Low"
    }
}

fn bar_pct(val: Option<f64>, scale: f64) -> Option<i64> {
    let v = val?;
    if !v.is_finite() || scale <= 0.0 {
        return None;
    }
    Some((((v / scale) * 100.0) as i64).clamp(0, 100))
}

pub fn predict_risk(
    engine: &MlEngine,
    input: &LandslideInput,
) -> Result<PredictionOutput, AppError> {
    let x_proc = engine.preprocessor.transform(input)?;

    let raw_prob = engine.model.predict_proba(&x_proc);
    if !raw_prob.is_finite() {
        return Err(AppError::internal(format!(
            "Landslide model returned non-finite hazard index: {raw_prob}"
        )));
    }
    let landslide_index = round_even(raw_prob.clamp(0.02, 0.98), 4);
    let risk_category = risk_category_from_index(landslide_index).to_string();

    let flood_index = engine.flood_model.as_ref().and_then(|rf| {
        let fp = rf.predict_proba(&x_proc);
        if fp.is_finite() {
            Some(round_even(fp.clamp(0.01, 0.98), 4))
        } else {
            None
        }
    });
    let flood_risk_category = flood_index.map(|f| risk_category_from_index(f).to_string());

    let contribs = tree_shap(&engine.model, &x_proc);
    let mut shap_pairs: Vec<(String, f64)> = Vec::new();
    let mut shap_values = Map::new();
    for (fname, val) in engine
        .preprocessor
        .transformed_feature_names
        .iter()
        .zip(contribs.iter())
    {
        if !val.is_finite() {
            continue;
        }
        let clean = fname
            .replace("cat__", "")
            .replace("num__", "")
            .replace("bool__", "");
        let rounded = round_even(*val, 4);
        shap_values.insert(clean.clone(), Value::from(rounded));
        shap_pairs.push((clean, rounded));
    }

    shap_pairs.sort_by(|a, b| {
        b.1.abs()
            .partial_cmp(&a.1.abs())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut top_factors = Map::new();
    for (k, v) in shap_pairs.into_iter().take(6) {
        top_factors.insert(k, Value::from(v));
    }

    let key_risk_factors = KeyRiskFactors {
        heavy_rainfall: bar_pct(input.rainfall_24h, 150.0),
        steep_slope: bar_pct(input.slope, 48.0),
        land_cover_change: bar_pct(input.bare_soil_pct, 65.0),
        historical_landslide: bar_pct(input.historical_landslides.map(|v| v as f64), 10.0),
    };

    let physics = compute_geotechnical_fos(input, landslide_index)?;

    Ok(PredictionOutput {
        hazard_index: landslide_index,
        risk_category,
        flood_index,
        flood_risk_category,
        factor_of_safety: physics.factor_of_safety,
        susceptibility_score: physics.susceptibility_score,
        trigger_score: physics.trigger_score,
        model_uncertainty: physics.model_uncertainty,
        key_risk_factors,
        top_factors,
        shap_values,
        model_version: "LANDSAFE-XGBoost-v1.0".to_string(),
        calibration: "UNCALIBRATED".to_string(),
        index_note: INDEX_NOTE.to_string(),
        training_data: "SYNTHETIC — see backend/ml/train_models.py".to_string(),
        confidence_note: CONFIDENCE_NOTE.to_string(),
    })
}

pub fn simulate_scenario(
    engine: &MlEngine,
    base_features: &LandslideInput,
    rainfall_24h_delta: f64,
    slope_override: Option<f64>,
    snowmelt_rate_override: Option<f64>,
    bare_soil_pct_override: Option<f64>,
    farm_change_flag_override: Option<bool>,
) -> Result<SimulationOutput, AppError> {
    let mut base_eval = base_features.clone();
    let base_r24 = base_features
        .rainfall_24h
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let base_r7d = base_features
        .rainfall_7d_cumulative
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    let base_r1h = base_features
        .rainfall_1h
        .filter(|v| v.is_finite())
        .unwrap_or(0.0);
    base_eval.rainfall_24h = Some(base_r24);
    base_eval.rainfall_7d_cumulative = Some(base_r7d);
    base_eval.rainfall_1h = Some(base_r1h);
    if base_eval.rainfall_intensity.is_none() {
        base_eval.rainfall_intensity = Some(base_r1h);
    }

    let mut sim_features = base_eval.clone();
    let delta = if rainfall_24h_delta.is_finite() {
        rainfall_24h_delta
    } else {
        0.0
    };
    sim_features.rainfall_24h = Some((base_r24 + delta).max(0.0));
    sim_features.rainfall_7d_cumulative = Some((base_r7d + delta).max(0.0));
    let new_r1h = (base_r1h + delta * 0.15).max(0.0);
    sim_features.rainfall_1h = Some(new_r1h);
    sim_features.rainfall_intensity = Some(new_r1h);

    if let Some(s) = slope_override {
        sim_features.slope = Some(s);
    }
    if let Some(sm) = snowmelt_rate_override {
        sim_features.snowmelt_rate = Some(sm);
    }
    if let Some(bs) = bare_soil_pct_override {
        sim_features.bare_soil_pct = Some(bs);
    }
    if let Some(fc) = farm_change_flag_override {
        sim_features.farm_change_flag = Some(fc);
    }

    let orig_res = predict_risk(engine, &base_eval)?;
    let sim_res = predict_risk(engine, &sim_features)?;
    let delta_index = round_even(sim_res.hazard_index - orig_res.hazard_index, 4);

    Ok(SimulationOutput {
        original_hazard_index: orig_res.hazard_index,
        simulated_hazard_index: sim_res.hazard_index,
        original_risk_category: orig_res.risk_category,
        simulated_risk_category: sim_res.risk_category,
        delta_index,
        simulated_flood_index: sim_res.flood_index,
        simulated_flood_category: sim_res.flood_risk_category,
        simulated_key_factors: sim_res.key_risk_factors,
        factor_changes: json!({
            "rainfall_24h": {"original": base_features.rainfall_24h, "simulated": sim_features.rainfall_24h},
            "slope": {"original": base_features.slope, "simulated": sim_features.slope},
            "snowmelt_rate": {"original": base_features.snowmelt_rate, "simulated": sim_features.snowmelt_rate},
            "bare_soil_pct": {"original": base_features.bare_soil_pct, "simulated": sim_features.bare_soil_pct},
        }),
    })
}

pub fn simulate_interactive(
    rainfall_intensity: f64,
    soil_moisture: f64,
    slope: f64,
    earthquake_magnitude: f64,
    vegetation_cover: f64,
    duration: f64,
) -> Result<InteractiveSimOutput, AppError> {
    let slope_factor = ((slope - 5.0) / 42.0).clamp(0.0, 1.0);
    let rain_load = ((rainfall_intensity * (duration / 24.0).powf(0.5)) / 260.0).min(1.0);
    let soil_factor = ((soil_moisture - 15.0) / 80.0).clamp(0.0, 1.0);

    let pore_pressure_coupling = (soil_factor * rain_load * slope_factor) * 0.45;
    let seismic_factor = if earthquake_magnitude >= 2.0 {
        ((earthquake_magnitude - 2.0) * 0.08).clamp(0.0, 0.35)
    } else {
        0.0
    };
    let veg_protection = (vegetation_cover / 100.0) * 0.22;

    let raw_hazard = (slope_factor * 0.32)
        + (rain_load * 0.30)
        + (soil_factor * 0.15)
        + pore_pressure_coupling
        + seismic_factor
        - veg_protection;
    if !raw_hazard.is_finite() {
        return Err(AppError::UnprocessableEntity(format!(
            "Non-finite interactive simulation input produced {raw_hazard}"
        )));
    }
    let hazard_index = round_even(raw_hazard.clamp(0.02, 0.98), 3);
    let risk_level = risk_category_from_index(hazard_index).to_string();

    let rain_contrib = round_even(rain_load * 0.30 + (pore_pressure_coupling * 0.5), 3);
    let soil_contrib = round_even(soil_factor * 0.15 + (pore_pressure_coupling * 0.5), 3);
    let slope_contrib = round_even(slope_factor * 0.32, 3);
    let eq_contrib = round_even(seismic_factor, 3);
    let veg_contrib = round_even(-veg_protection, 3);
    let dur_contrib = round_even(((duration / 72.0) * 0.12).min(0.12), 3);

    Ok(InteractiveSimOutput {
        probability: hazard_index,
        hazard_index,
        risk_level: risk_level.clone(),
        risk_category: risk_level,
        calibration: "UNCALIBRATED".to_string(),
        index_note:
            "Unitless heuristic hazard index on [0,1]. NOT a probability or validated forecast."
                .to_string(),
        shap_values: json!({
            "rainfall_intensity": rain_contrib,
            "soil_moisture": soil_contrib,
            "slope_angle": slope_contrib,
            "earthquake_magnitude": eq_contrib,
            "vegetation_cover": veg_contrib,
            "rainfall_duration": dur_contrib,
        }),
        contributions: vec![
            InteractiveContribution {
                factor: "Rainfall Intensity".to_string(),
                value: format!("{rainfall_intensity} mm"),
                contribution: rain_contrib,
                is_positive: rain_contrib > 0.0,
                description: "Precipitation volume saturation".to_string(),
            },
            InteractiveContribution {
                factor: "Slope Angle".to_string(),
                value: format!("{slope}°"),
                contribution: slope_contrib,
                is_positive: slope_contrib > 0.0,
                description: "Gravitational shear stress".to_string(),
            },
            InteractiveContribution {
                factor: "Soil Moisture".to_string(),
                value: format!("{soil_moisture}%"),
                contribution: soil_contrib,
                is_positive: soil_contrib > 0.0,
                description: "Pore water hydrostatic pressure".to_string(),
            },
            InteractiveContribution {
                factor: "Vegetation Cover".to_string(),
                value: format!("{vegetation_cover}%"),
                contribution: veg_contrib,
                is_positive: false,
                description: "Root cohesion & soil retention (Protective)".to_string(),
            },
            InteractiveContribution {
                factor: "Earthquake Magnitude".to_string(),
                value: format!("{earthquake_magnitude} M"),
                contribution: eq_contrib,
                is_positive: eq_contrib > 0.0,
                description: "Ground acceleration trigger".to_string(),
            },
            InteractiveContribution {
                factor: "Rainfall Duration".to_string(),
                value: format!("{duration} hrs"),
                contribution: dur_contrib,
                is_positive: dur_contrib > 0.0,
                description: "Cumulative infiltration exposure".to_string(),
            },
        ],
    })
}

pub fn get_model_info(engine: Option<&MlEngine>) -> Value {
    let mut base = match engine.and_then(|e| e.metadata.as_object()) {
        Some(obj) => obj.clone(),
        None => {
            let mut m = Map::new();
            m.insert(
                "model_name".to_string(),
                Value::String("LANDSAFE-NER XGBoost".to_string()),
            );
            m
        }
    };
    base.insert("calibration".to_string(), json!("UNCALIBRATED"));
    base.insert(
        "training_data".to_string(),
        json!("SYNTHETIC — labels generated by formula, not observed events"),
    );
    base.insert(
        "validated_against_observed_events".to_string(),
        json!(false),
    );
    base.insert(
        "output_units".to_string(),
        json!("unitless hazard index on [0,1]"),
    );
    base.insert(
        "supersedes".to_string(),
        json!("M6 replaces this with either a retrain on real labelled events (time-based splits, precision/recall by region) or a susceptibility x trigger index."),
    );
    Value::Object(base)
}

pub fn location_to_input(loc: &Value) -> LandslideInput {
    let get_f = |k: &str| loc.get(k).and_then(Value::as_f64);
    let get_s = |k: &str| loc.get(k).and_then(Value::as_str).map(|s| s.to_string());
    let get_i = |k: &str| loc.get(k).and_then(Value::as_i64);
    let get_b = |k: &str| loc.get(k).and_then(Value::as_bool);
    LandslideInput {
        rainfall_1h: get_f("rainfall_1h"),
        rainfall_24h: get_f("rainfall_24h"),
        rainfall_7d_cumulative: get_f("rainfall_7d_cumulative"),
        rainfall_intensity: get_f("rainfall_intensity"),
        slope: get_f("slope"),
        elevation: get_f("elevation"),
        distance_road: get_f("distance_road"),
        distance_river: get_f("distance_river"),
        historical_landslides: get_i("historical_landslides"),
        snow_cover_pct: get_f("snow_cover_pct"),
        snowmelt_rate: get_f("snowmelt_rate"),
        bare_soil_pct: get_f("bare_soil_pct"),
        vegetation_index: get_f("vegetation_index"),
        latitude: get_f("latitude"),
        longitude: get_f("longitude"),
        soil_type: get_s("soil_type"),
        land_cover: get_s("land_cover"),
        geology: get_s("geology"),
        aspect: get_s("aspect"),
        farm_change_flag: get_b("farm_change_flag"),
        is_1893_seismic_zone: get_i("is_1893_seismic_zone"),
    }
}

pub fn build_loc_with_weather_and_sat(
    loc: &Value,
    weather: &Value,
    satellite: &Value,
) -> Option<LandslideInput> {
    let observed = weather.get("observed")?.as_object()?;
    let rain_24h = observed.get("rainfall_24h").and_then(Value::as_f64)?;
    let mut input = location_to_input(loc);
    let rain_1h = observed
        .get("rainfall_1h")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let rain_7d = observed
        .get("rainfall_7d_cumulative")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    input.rainfall_1h = Some(rain_1h);
    input.rainfall_24h = Some(rain_24h);
    input.rainfall_7d_cumulative = Some(rain_7d);
    input.rainfall_intensity = Some(rain_1h);

    if let Some(v) = satellite.get("snow_cover_pct").and_then(Value::as_f64) {
        input.snow_cover_pct = Some(v);
    }
    if let Some(v) = satellite.get("snowmelt_rate").and_then(Value::as_f64) {
        input.snowmelt_rate = Some(v);
    }
    if let Some(v) = satellite.get("bare_soil_pct").and_then(Value::as_f64) {
        input.bare_soil_pct = Some(v);
    }
    if let Some(v) = satellite.get("vegetation_index").and_then(Value::as_f64) {
        input.vegetation_index = Some(v);
    }
    Some(input)
}
