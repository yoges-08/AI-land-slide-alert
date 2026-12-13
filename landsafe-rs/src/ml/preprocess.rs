//! Pure-Rust feature preprocessor matching `preprocessor.json` (`StandardScaler` + `OneHotEncoder`).

use std::path::Path;

use serde::Deserialize;

use crate::error::AppError;
use crate::ml::LandslideInput;

#[derive(Debug, Clone, Deserialize)]
pub struct PreprocessorFile {
    pub numeric: NumericSection,
    pub categorical: CategoricalSection,
    pub transformed_feature_names: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NumericSection {
    pub columns: Vec<String>,
    pub scaler: ScalerSection,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ScalerSection {
    pub mean: Vec<f64>,
    pub scale: Vec<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CategoricalSection {
    pub ordered_encoders: Vec<OrderedEncoder>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct OrderedEncoder {
    pub column: String,
    pub categories: Vec<String>,
    pub output_start_index: usize,
    pub output_count: usize,
}

#[derive(Debug, Clone)]
pub struct Preprocessor {
    pub num_means: Vec<f64>,
    pub num_scales: Vec<f64>,
    pub encoders: Vec<OrderedEncoder>,
    pub transformed_feature_names: Vec<String>,
    pub clean_feature_names: Vec<String>,
}

impl Preprocessor {
    pub fn from_file(path: &Path) -> Result<Self, AppError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| AppError::internal(format!("Failed reading preprocessor.json: {e}")))?;
        let parsed: PreprocessorFile = serde_json::from_str(&raw)
            .map_err(|e| AppError::internal(format!("Invalid preprocessor.json: {e}")))?;

        if parsed.numeric.columns.len() != 15
            || parsed.numeric.scaler.mean.len() != 15
            || parsed.numeric.scaler.scale.len() != 15
        {
            return Err(AppError::internal(
                "Invalid numeric scaler dimensions in preprocessor.json",
            ));
        }

        let clean_feature_names = parsed
            .transformed_feature_names
            .iter()
            .map(|n| {
                n.replace("cat__", "")
                    .replace("num__", "")
                    .replace("bool__", "")
            })
            .collect();

        Ok(Self {
            num_means: parsed.numeric.scaler.mean,
            num_scales: parsed.numeric.scaler.scale,
            encoders: parsed.categorical.ordered_encoders,
            transformed_feature_names: parsed.transformed_feature_names,
            clean_feature_names,
        })
    }

    pub fn transform(&self, input: &LandslideInput) -> Result<Vec<f64>, AppError> {
        let mut missing = Vec::new();
        if input.rainfall_24h.is_none() {
            missing.push("rainfall_24h");
        }
        if input.slope.is_none() {
            missing.push("slope");
        }
        if input.elevation.is_none() {
            missing.push("elevation");
        }
        if !missing.is_empty() {
            return Err(AppError::UnprocessableEntity(format!(
                "Missing mandatory physical feature(s) for landslide inference: {}",
                missing.join(", ")
            )));
        }

        let r24 = require_finite(input.rainfall_24h, "rainfall_24h")?;
        let slope = require_finite(input.slope, "slope")?;
        let elev = require_finite(input.elevation, "elevation")?;

        let opt_f = |v: Option<f64>, default: f64| -> f64 {
            match v {
                Some(x) if x.is_finite() => x,
                _ => default,
            }
        };

        let raw_num = [
            opt_f(input.rainfall_1h, 0.0),
            r24,
            opt_f(input.rainfall_7d_cumulative, 0.0),
            opt_f(input.rainfall_intensity, 0.0),
            slope,
            elev,
            opt_f(input.distance_road, 200.0),
            opt_f(input.distance_river, 500.0),
            input.historical_landslides.unwrap_or(0) as f64,
            opt_f(input.snow_cover_pct, 0.0),
            opt_f(input.snowmelt_rate, 0.0),
            opt_f(input.bare_soil_pct, 15.0),
            opt_f(input.vegetation_index, 0.65),
            opt_f(input.latitude, 26.0),
            opt_f(input.longitude, 92.0),
        ];

        let mut out = vec![0.0_f64; self.transformed_feature_names.len()];
        for i in 0..15 {
            let scale = if self.num_scales[i] == 0.0 {
                1.0
            } else {
                self.num_scales[i]
            };
            out[i] = (raw_num[i] - self.num_means[i]) / scale;
        }

        let soil = non_empty_or(input.soil_type.as_deref(), "Loam");
        let lc = non_empty_or(input.land_cover.as_deref(), "Dense Forest");
        let geo = non_empty_or(input.geology.as_deref(), "Phyllite & Schist");
        let asp = non_empty_or(input.aspect.as_deref(), "N");

        for enc in &self.encoders {
            let val = match enc.column.as_str() {
                "soil_type" => soil,
                "land_cover" => lc,
                "geology" => geo,
                "aspect" => asp,
                _ => "",
            };
            if let Some(pos) = enc.categories.iter().position(|c| c == val) {
                let idx = enc.output_start_index + pos;
                if idx < out.len() && pos < enc.output_count {
                    out[idx] = 1.0;
                }
            }
        }

        if let Some(last) = out.last_mut() {
            *last = if input.farm_change_flag.unwrap_or(false) {
                1.0
            } else {
                0.0
            };
        }

        Ok(out)
    }
}

fn require_finite(opt: Option<f64>, name: &str) -> Result<f64, AppError> {
    let v = opt.ok_or_else(|| {
        AppError::UnprocessableEntity(format!("Missing mandatory feature '{name}'"))
    })?;
    if !v.is_finite() {
        return Err(AppError::UnprocessableEntity(format!(
            "Mandatory physical feature '{name}' must be a finite number"
        )));
    }
    Ok(v)
}

fn non_empty_or<'a>(opt: Option<&'a str>, default: &'a str) -> &'a str {
    match opt {
        Some(s) if !s.is_empty() => s,
        _ => default,
    }
}
