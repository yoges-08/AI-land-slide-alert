//! Pure-Rust XGBoost `gbtree` JSON loader and evaluator.

use std::path::Path;

use serde::Deserialize;

use crate::error::AppError;

#[derive(Debug, Deserialize)]
struct XgbModelJson {
    learner: XgbLearner,
}

#[derive(Debug, Deserialize)]
struct XgbLearner {
    gradient_booster: XgbGradientBooster,
    learner_model_param: XgbModelParam,
}

#[derive(Debug, Deserialize)]
struct XgbModelParam {
    base_score: String,
    num_feature: String,
}

#[derive(Debug, Deserialize)]
struct XgbGradientBooster {
    model: XgbTreeModel,
}

#[derive(Debug, Deserialize)]
struct XgbTreeModel {
    trees: Vec<XgbTree>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct XgbTree {
    pub base_weights: Vec<f64>,
    pub default_left: Vec<u8>,
    pub left_children: Vec<i32>,
    pub right_children: Vec<i32>,
    pub split_conditions: Vec<f64>,
    pub split_indices: Vec<usize>,
    pub sum_hessian: Vec<f64>,
}

#[derive(Debug, Clone)]
pub struct XGBoostModel {
    pub base_margin: f64,
    pub num_feature: usize,
    pub trees: Vec<XgbTree>,
}

impl XGBoostModel {
    pub fn from_file(path: &Path) -> Result<Self, AppError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| AppError::internal(format!("Failed reading landslide_model.json: {e}")))?;
        let parsed: XgbModelJson = serde_json::from_str(&raw)
            .map_err(|e| AppError::internal(format!("Invalid landslide_model.json: {e}")))?;

        let num_feature = parsed
            .learner
            .learner_model_param
            .num_feature
            .trim()
            .parse::<usize>()
            .map_err(|e| AppError::internal(format!("Invalid num_feature: {e}")))?;

        let raw_bs = parsed
            .learner
            .learner_model_param
            .base_score
            .trim()
            .trim_start_matches('[')
            .trim_end_matches(']');
        let base_prob = raw_bs
            .parse::<f64>()
            .map_err(|e| AppError::internal(format!("Invalid base_score '{raw_bs}': {e}")))?;
        let base_margin = if base_prob > 0.0 && base_prob < 1.0 {
            (base_prob / (1.0 - base_prob)).ln()
        } else {
            0.0
        };

        Ok(Self {
            base_margin,
            num_feature,
            trees: parsed.learner.gradient_booster.model.trees,
        })
    }

    pub fn predict_margin(&self, features: &[f64]) -> f64 {
        let mut margin = self.base_margin;
        for tree in &self.trees {
            margin += eval_tree(tree, features);
        }
        margin
    }

    pub fn predict_proba(&self, features: &[f64]) -> f64 {
        let margin = self.predict_margin(features);
        1.0 / (1.0 + (-margin).exp())
    }
}

fn eval_tree(tree: &XgbTree, features: &[f64]) -> f64 {
    let mut node: usize = 0;
    loop {
        let left = tree.left_children.get(node).copied().unwrap_or(-1);
        if left < 0 {
            return tree.base_weights.get(node).copied().unwrap_or(0.0);
        }
        let right = tree.right_children.get(node).copied().unwrap_or(-1);
        let feat_idx = tree.split_indices.get(node).copied().unwrap_or(0);
        let x_val = features.get(feat_idx).copied().unwrap_or(f64::NAN) as f32;
        let thresh = tree.split_conditions.get(node).copied().unwrap_or(0.0) as f32;

        let next = if x_val.is_nan() {
            if tree.default_left.get(node).copied().unwrap_or(0) != 0 {
                left
            } else {
                right
            }
        } else if x_val < thresh {
            left
        } else {
            right
        };
        if next < 0 {
            return tree.base_weights.get(node).copied().unwrap_or(0.0);
        }
        node = next as usize;
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct RfTree {
    pub children_left: Vec<i32>,
    pub children_right: Vec<i32>,
    pub feature: Vec<i32>,
    pub threshold: Vec<f64>,
    pub leaf_probs: Vec<f64>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct RandomForestModel {
    pub n_estimators: usize,
    pub n_features: usize,
    pub trees: Vec<RfTree>,
}

impl RandomForestModel {
    pub fn from_file(path: &Path) -> Result<Self, AppError> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| AppError::internal(format!("Failed reading flood_model.json: {e}")))?;
        serde_json::from_str(&raw)
            .map_err(|e| AppError::internal(format!("Invalid flood_model.json: {e}")))
    }

    pub fn predict_proba(&self, features: &[f64]) -> f64 {
        if self.trees.is_empty() {
            return 0.0;
        }
        let mut total = 0.0_f64;
        for tree in &self.trees {
            let mut node = 0_usize;
            loop {
                let left = tree.children_left.get(node).copied().unwrap_or(-1);
                if left < 0 {
                    total += tree.leaf_probs.get(node).copied().unwrap_or(0.0);
                    break;
                }
                let feat_idx = tree.feature.get(node).copied().unwrap_or(0) as usize;
                let x_val = features.get(feat_idx).copied().unwrap_or(0.0) as f32;
                let thresh = tree.threshold.get(node).copied().unwrap_or(0.0);
                let next = if (x_val as f64) <= thresh {
                    left
                } else {
                    tree.children_right.get(node).copied().unwrap_or(-1)
                };
                if next < 0 {
                    total += tree.leaf_probs.get(node).copied().unwrap_or(0.0);
                    break;
                }
                node = next as usize;
            }
        }
        total / (self.trees.len() as f64)
    }
}
