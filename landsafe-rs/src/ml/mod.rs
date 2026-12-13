pub mod fos;
pub mod preprocess;
pub mod shap;
pub mod tree;

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::Settings;
use crate::error::AppError;
use preprocess::Preprocessor;
use tree::{RandomForestModel, XGBoostModel};

#[derive(Debug, Clone)]
pub struct MlEngine {
    pub preprocessor: Preprocessor,
    pub model: XGBoostModel,
    pub flood_model: Option<RandomForestModel>,
    pub metadata: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
pub struct LandslideInput {
    pub rainfall_1h: Option<f64>,
    pub rainfall_24h: Option<f64>,
    pub rainfall_7d_cumulative: Option<f64>,
    pub rainfall_intensity: Option<f64>,
    pub slope: Option<f64>,
    pub elevation: Option<f64>,
    pub distance_road: Option<f64>,
    pub distance_river: Option<f64>,
    pub historical_landslides: Option<i64>,
    pub snow_cover_pct: Option<f64>,
    pub snowmelt_rate: Option<f64>,
    pub bare_soil_pct: Option<f64>,
    pub vegetation_index: Option<f64>,
    pub latitude: Option<f64>,
    pub longitude: Option<f64>,
    pub soil_type: Option<String>,
    pub land_cover: Option<String>,
    pub geology: Option<String>,
    pub aspect: Option<String>,
    pub farm_change_flag: Option<bool>,
    pub is_1893_seismic_zone: Option<i64>,
}

impl MlEngine {
    pub fn load_from_dir(models_dir: &Path) -> Result<Self, AppError> {
        let prep_path = models_dir.join("preprocessor.json");
        let model_path = models_dir.join("landslide_model.json");
        let flood_path = models_dir.join("flood_model.json");
        let meta_path = models_dir.join("model_metadata.json");

        let preprocessor = Preprocessor::from_file(&prep_path)?;
        let model = XGBoostModel::from_file(&model_path)?;
        let flood_model = if flood_path.exists() {
            Some(RandomForestModel::from_file(&flood_path)?)
        } else {
            None
        };
        let metadata = if meta_path.exists() {
            let txt = std::fs::read_to_string(&meta_path).map_err(|e| {
                AppError::internal(format!("Failed reading model_metadata.json: {e}"))
            })?;
            serde_json::from_str(&txt).unwrap_or_else(|_| serde_json::json!({}))
        } else {
            serde_json::json!({
                "model_name": "LANDSAFE-NER XGBoost",
                "transformed_feature_names": preprocessor.transformed_feature_names.clone()
            })
        };

        Ok(Self {
            preprocessor,
            model,
            flood_model,
            metadata,
        })
    }

    pub fn try_load(settings: &Settings) -> Option<Self> {
        Self::load_from_dir(&settings.models_dir).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use std::collections::HashMap;
    use std::path::PathBuf;

    #[derive(Debug, Deserialize)]
    struct GoldenFile {
        vectors: Vec<GoldenVector>,
    }

    #[derive(Debug, Deserialize)]
    struct GoldenVector {
        id: String,
        raw_input: LandslideInput,
        transformed_features: Vec<f64>,
        raw_margin: f64,
        predict_proba_class_1: f64,
        pred_contribs: Vec<f64>,
        geotechnical_fos: Option<HashMap<String, f64>>,
    }

    #[test]
    fn golden_vectors_match_python_within_tolerance() {
        let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let models_dir = manifest_dir.join("models");
        let engine = MlEngine::load_from_dir(&models_dir).expect("load ML assets");

        let golden_raw =
            std::fs::read_to_string(models_dir.join("golden_vectors.json")).expect("read golden");
        let golden: GoldenFile = serde_json::from_str(&golden_raw).expect("parse golden");
        assert!(golden.vectors.len() >= 60);

        let mut max_feat_diff = 0.0_f64;
        let mut max_margin_diff = 0.0_f64;
        let mut max_prob_diff = 0.0_f64;
        let mut max_shap_diff = 0.0_f64;
        let mut max_fos_diff = 0.0_f64;

        for vec in &golden.vectors {
            let x = engine
                .preprocessor
                .transform(&vec.raw_input)
                .unwrap_or_else(|e| panic!("{} transform failed: {e}", vec.id));
            assert_eq!(x.len(), vec.transformed_features.len(), "{}", vec.id);

            for (a, b) in x.iter().zip(&vec.transformed_features) {
                max_feat_diff = max_feat_diff.max((a - b).abs());
            }

            let margin = engine.model.predict_margin(&x);
            let prob = engine.model.predict_proba(&x);
            let margin_diff = (margin - vec.raw_margin).abs();
            let prob_diff = (prob - vec.predict_proba_class_1).abs();
            max_margin_diff = max_margin_diff.max(margin_diff);
            max_prob_diff = max_prob_diff.max(prob_diff);
            assert!(
                prob_diff <= 1e-5,
                "{}: prob_diff {prob_diff} > 1e-5 (rust={prob}, py={})",
                vec.id,
                vec.predict_proba_class_1
            );

            let contribs = shap::tree_shap(&engine.model, &x);
            assert_eq!(contribs.len(), vec.pred_contribs.len(), "{}", vec.id);
            for (i, (a, b)) in contribs.iter().zip(&vec.pred_contribs).enumerate() {
                let d = (a - b).abs();
                max_shap_diff = max_shap_diff.max(d);
                assert!(
                    d <= 1e-4,
                    "{} feat {i}: shap_diff {d} > 1e-4 (rust={a}, py={b})",
                    vec.id
                );
            }

            if let Some(expected_fos) = &vec.geotechnical_fos {
                let hazard_rounded = fos::round_even(prob.clamp(0.02, 0.98), 4);
                let fos_out = fos::compute_geotechnical_fos(&vec.raw_input, hazard_rounded)
                    .expect("compute fos");
                let pairs = [
                    ("factor_of_safety", fos_out.factor_of_safety),
                    ("susceptibility_score", fos_out.susceptibility_score),
                    ("trigger_score", fos_out.trigger_score),
                    ("model_uncertainty", fos_out.model_uncertainty),
                ];
                for (k, v) in pairs {
                    if let Some(&exp) = expected_fos.get(k) {
                        let d = (v - exp).abs();
                        max_fos_diff = max_fos_diff.max(d);
                        assert!(d <= 1e-4, "{} {k}: diff {d} (rust={v}, py={exp})", vec.id);
                    }
                }
            }
        }

        assert!(max_feat_diff <= 1e-10, "max_feat_diff={max_feat_diff}");
        assert!(max_margin_diff <= 1e-4, "max_margin_diff={max_margin_diff}");
        assert!(max_prob_diff <= 1e-5, "max_prob_diff={max_prob_diff}");
        assert!(max_shap_diff <= 1e-4, "max_shap_diff={max_shap_diff}");
        assert!(max_fos_diff <= 1e-4, "max_fos_diff={max_fos_diff}");

        // Verify exported flood RandomForest model matches all 72 golden checks
        #[derive(Debug, Deserialize)]
        struct FloodGoldenCheck {
            id: String,
            flood_proba_class_1: f64,
        }
        #[derive(Debug, Deserialize)]
        struct FloodFile {
            golden_checks: Vec<FloodGoldenCheck>,
        }
        let flood_raw =
            std::fs::read_to_string(models_dir.join("flood_model.json")).expect("read flood json");
        let flood_file: FloodFile = serde_json::from_str(&flood_raw).expect("parse flood json");
        let rf = engine.flood_model.as_ref().expect("flood model loaded");
        for (vec, chk) in golden.vectors.iter().zip(&flood_file.golden_checks) {
            assert_eq!(vec.id, chk.id);
            let p_rf = rf.predict_proba(&vec.transformed_features);
            let diff = (p_rf - chk.flood_proba_class_1).abs();
            assert!(
                diff <= 1e-6,
                "{}: flood diff {diff} > 1e-6 (rust={p_rf}, py={})",
                chk.id,
                chk.flood_proba_class_1
            );
        }
    }
}
