//! Infinite-slope geotechnical Factor of Safety (FoS) with IS 1893 seismicity.

use serde::Serialize;

use crate::error::AppError;
use crate::ml::LandslideInput;

#[derive(Debug, Clone, Serialize)]
pub struct GeotechnicalFosResult {
    pub factor_of_safety: f64,
    pub susceptibility_score: f64,
    pub trigger_score: f64,
    pub model_uncertainty: f64,
}

pub fn round_even(val: f64, digits: i32) -> f64 {
    if !val.is_finite() {
        return val;
    }
    let precision = digits.max(0) as usize;
    format!("{val:.precision$}")
        .parse::<f64>()
        .unwrap_or_else(|_| {
            let factor = 10_f64.powi(digits);
            (val * factor).round_ties_even() / factor
        })
}

pub fn compute_geotechnical_fos(
    features: &LandslideInput,
    ml_hazard_index: f64,
) -> Result<GeotechnicalFosResult, AppError> {
    let slope_raw = features.slope.unwrap_or(15.0);
    let rain_24h_raw = features.rainfall_24h.unwrap_or(0.0);
    let rain_7d_raw = features.rainfall_7d_cumulative.unwrap_or(0.0);
    let veg_raw = features.vegetation_index.unwrap_or(0.5);

    for (name, val) in [
        ("slope", slope_raw),
        ("ml_hazard_index", ml_hazard_index),
        ("rainfall_24h", rain_24h_raw),
        ("rainfall_7d_cumulative", rain_7d_raw),
        ("vegetation_index", veg_raw),
    ] {
        if !val.is_finite() {
            return Err(AppError::UnprocessableEntity(format!(
                "Non-finite input '{name}' in compute_geotechnical_fos"
            )));
        }
    }

    let rain_24h = rain_24h_raw.max(0.0);
    let rain_7d = rain_7d_raw.max(0.0);
    let geo = features
        .geology
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();

    let sat_ratio = ((rain_24h / 180.0) * 0.65 + (rain_7d / 450.0) * 0.35).min(1.0);

    let (slope_deg, fos) = if slope_raw <= 0.0 {
        (0.0, 5.0)
    } else if slope_raw >= 90.0 {
        (90.0, 0.15)
    } else {
        let slope_deg = slope_raw.min(85.0);
        let theta = slope_deg.to_radians();

        let gamma = 18.5_f64;
        let gamma_w = 9.81_f64;
        let z = 2.5_f64;
        let c_eff = if geo.contains("shale") || geo.contains("phyllite") || geo.contains("siwalik")
        {
            4.5
        } else {
            8.0
        };
        let phi_deg: f64 = if geo.contains("shale") || geo.contains("phyllite") {
            29.0
        } else {
            33.0
        };
        let c_root = (veg_raw * 6.0).clamp(0.0, 6.0);
        let h_w = z * sat_ratio;

        let seismic_zone = features.is_1893_seismic_zone.unwrap_or(4);
        let pga = match seismic_zone {
            2 => 0.10,
            3 => 0.16,
            4 => 0.24,
            5 => 0.36,
            _ => 0.20,
        };
        let k_h = 0.5 * pga * 0.35;

        let cos_t = theta.cos();
        let sin_t = theta.sin();
        let normal_eff = (gamma * z - gamma_w * h_w).max(0.0) * cos_t * cos_t;
        let resisting = c_eff + c_root + normal_eff * phi_deg.to_radians().tan();
        let driving = gamma * z * sin_t * cos_t + k_h * gamma * z * cos_t;
        let fos = if driving <= 1e-9 {
            5.0
        } else {
            round_even((resisting / driving).clamp(0.15, 5.0), 3)
        };
        (slope_deg, fos)
    };

    let susceptibility_score = round_even(((slope_deg - 5.0) / 40.0).clamp(0.0, 1.0), 3);
    let trigger_score = round_even(sat_ratio.clamp(0.0, 1.0), 3);
    let phys_index = (1.0 - (fos / 1.5)).clamp(0.0, 1.0);
    let uncertainty = round_even((phys_index - ml_hazard_index).abs(), 4);

    Ok(GeotechnicalFosResult {
        factor_of_safety: fos,
        susceptibility_score,
        trigger_score,
        model_uncertainty: uncertainty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_zero_and_vertical_slopes_and_rejects_nan() {
        let zero_slope = LandslideInput {
            slope: Some(0.0),
            rainfall_24h: Some(10.0),
            elevation: Some(500.0),
            ..Default::default()
        };
        let res0 = compute_geotechnical_fos(&zero_slope, 0.2).expect("fos");
        assert_eq!(res0.factor_of_safety, 5.0);
        assert_eq!(res0.susceptibility_score, 0.0);

        let cliff = LandslideInput {
            slope: Some(90.0),
            ..zero_slope.clone()
        };
        let res90 = compute_geotechnical_fos(&cliff, 0.8).expect("fos");
        assert_eq!(res90.factor_of_safety, 0.15);

        let nan_slope = LandslideInput {
            slope: Some(f64::NAN),
            ..zero_slope
        };
        assert!(compute_geotechnical_fos(&nan_slope, 0.2).is_err());
    }
}
