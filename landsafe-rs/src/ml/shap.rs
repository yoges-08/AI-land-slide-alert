//! Exact Lundberg path-dependent TreeSHAP matching XGBoost `pred_contribs=True`.

use crate::ml::tree::{XGBoostModel, XgbTree};

#[derive(Debug, Clone, Copy)]
struct PathElement {
    feature_index: i32,
    zero_fraction: f64,
    one_fraction: f64,
    pweight: f64,
}

fn extend_path(
    unique_path: &mut Vec<PathElement>,
    unique_depth: usize,
    zero_fraction: f64,
    one_fraction: f64,
    feature_index: i32,
) {
    let pweight = if unique_depth == 0 { 1.0 } else { 0.0 };
    unique_path.push(PathElement {
        feature_index,
        zero_fraction,
        one_fraction,
        pweight,
    });
    for i in (0..unique_depth).rev() {
        let prev = unique_path[i];
        unique_path[i + 1].pweight +=
            one_fraction * prev.pweight * ((i + 1) as f64) / ((unique_depth + 1) as f64);
        unique_path[i].pweight = zero_fraction * prev.pweight * ((unique_depth - i) as f64)
            / ((unique_depth + 1) as f64);
    }
}

fn unwind_path(unique_path: &mut Vec<PathElement>, unique_depth: usize, path_index: usize) {
    let one = unique_path[path_index].one_fraction;
    let zero = unique_path[path_index].zero_fraction;
    let mut next_one_portion = unique_path[unique_depth].pweight;

    for i in (0..unique_depth).rev() {
        let d = (unique_depth + 1) as f64;
        if one != 0.0 {
            let tmp = unique_path[i].pweight;
            unique_path[i].pweight = next_one_portion * d / ((i + 1) as f64 * one);
            next_one_portion =
                tmp - unique_path[i].pweight * zero * ((unique_depth - i) as f64) / d;
        } else {
            unique_path[i].pweight =
                (unique_path[i].pweight * d) / (zero * ((unique_depth - i) as f64));
        }
    }

    for i in path_index..unique_depth {
        unique_path[i].feature_index = unique_path[i + 1].feature_index;
        unique_path[i].zero_fraction = unique_path[i + 1].zero_fraction;
        unique_path[i].one_fraction = unique_path[i + 1].one_fraction;
    }
    unique_path.pop();
}

fn unwound_path_sum(unique_path: &[PathElement], unique_depth: usize, path_index: usize) -> f64 {
    let one = unique_path[path_index].one_fraction;
    let zero = unique_path[path_index].zero_fraction;
    let mut next_one_portion = unique_path[unique_depth].pweight;
    let mut total = 0.0;
    let d = (unique_depth + 1) as f64;

    if one != 0.0 {
        for i in (0..unique_depth).rev() {
            let tmp = next_one_portion * d / ((i + 1) as f64 * one);
            total += tmp;
            next_one_portion =
                unique_path[i].pweight - tmp * zero * ((unique_depth - i) as f64) / d;
        }
    } else {
        for i in (0..unique_depth).rev() {
            total += (unique_path[i].pweight * d) / (zero * ((unique_depth - i) as f64));
        }
    }
    total
}

struct ShapCtx<'a> {
    tree: &'a XgbTree,
    features: &'a [f64],
    phi: &'a mut [f64],
}

fn recurse(
    ctx: &mut ShapCtx<'_>,
    node: usize,
    unique_depth: usize,
    parent_unique_path: &[PathElement],
    parent_zero_fraction: f64,
    parent_one_fraction: f64,
    parent_feature_index: i32,
) {
    let mut unique_path = parent_unique_path.to_vec();
    extend_path(
        &mut unique_path,
        unique_depth,
        parent_zero_fraction,
        parent_one_fraction,
        parent_feature_index,
    );

    let left_idx = ctx.tree.left_children.get(node).copied().unwrap_or(-1);
    if left_idx < 0 {
        let leaf_val = ctx.tree.base_weights.get(node).copied().unwrap_or(0.0);
        for i in 1..=unique_depth {
            let w = unwound_path_sum(&unique_path, unique_depth, i);
            let el = unique_path[i];
            if el.feature_index >= 0 && (el.feature_index as usize) < ctx.phi.len() {
                ctx.phi[el.feature_index as usize] +=
                    w * (el.one_fraction - el.zero_fraction) * leaf_val;
            }
        }
        return;
    }

    let left = left_idx as usize;
    let right = ctx.tree.right_children.get(node).copied().unwrap_or(-1) as usize;
    let split_index = ctx.tree.split_indices.get(node).copied().unwrap_or(0);
    let x_val = ctx.features.get(split_index).copied().unwrap_or(f64::NAN) as f32;
    let thresh = ctx.tree.split_conditions.get(node).copied().unwrap_or(0.0) as f32;

    let go_left = if x_val.is_nan() {
        ctx.tree.default_left.get(node).copied().unwrap_or(0) != 0
    } else {
        x_val < thresh
    };
    let (hot, cold) = if go_left {
        (left, right)
    } else {
        (right, left)
    };

    let parent_hess = ctx
        .tree
        .sum_hessian
        .get(node)
        .copied()
        .unwrap_or(1.0)
        .max(1e-12);
    let hot_hess = ctx.tree.sum_hessian.get(hot).copied().unwrap_or(0.0);
    let cold_hess = ctx.tree.sum_hessian.get(cold).copied().unwrap_or(0.0);
    let hot_zero_fraction = hot_hess / parent_hess;
    let cold_zero_fraction = cold_hess / parent_hess;

    let mut incoming_zero_fraction = 1.0;
    let mut incoming_one_fraction = 1.0;

    if let Some(existing_idx) = unique_path[..=unique_depth]
        .iter()
        .position(|el| el.feature_index == split_index as i32)
    {
        incoming_zero_fraction = unique_path[existing_idx].zero_fraction;
        incoming_one_fraction = unique_path[existing_idx].one_fraction;
        unwind_path(&mut unique_path, unique_depth, existing_idx);
        let new_depth = unique_depth;
        recurse(
            ctx,
            hot,
            new_depth,
            &unique_path,
            hot_zero_fraction * incoming_zero_fraction,
            incoming_one_fraction,
            split_index as i32,
        );
        recurse(
            ctx,
            cold,
            new_depth,
            &unique_path,
            cold_zero_fraction * incoming_zero_fraction,
            0.0,
            split_index as i32,
        );
    } else {
        let new_depth = unique_depth + 1;
        recurse(
            ctx,
            hot,
            new_depth,
            &unique_path,
            hot_zero_fraction * incoming_zero_fraction,
            incoming_one_fraction,
            split_index as i32,
        );
        recurse(
            ctx,
            cold,
            new_depth,
            &unique_path,
            cold_zero_fraction * incoming_zero_fraction,
            0.0,
            split_index as i32,
        );
    }
}

/// Expected leaf margin of one tree weighted by training cover (`sum_hessian`).
fn tree_expected_value(tree: &XgbTree, node: usize) -> f64 {
    let left_idx = tree.left_children.get(node).copied().unwrap_or(-1);
    if left_idx < 0 {
        return tree.base_weights.get(node).copied().unwrap_or(0.0);
    }
    let left = left_idx as usize;
    let right = tree.right_children.get(node).copied().unwrap_or(-1) as usize;
    let parent_hess = tree.sum_hessian.get(node).copied().unwrap_or(0.0);
    let left_hess = tree.sum_hessian.get(left).copied().unwrap_or(0.0);
    let right_hess = tree.sum_hessian.get(right).copied().unwrap_or(0.0);
    let total_hess = if parent_hess > 0.0 {
        parent_hess
    } else {
        left_hess + right_hess
    };
    if total_hess <= 0.0 {
        return 0.0;
    }
    (left_hess * tree_expected_value(tree, left) + right_hess * tree_expected_value(tree, right))
        / total_hess
}

/// Compute `num_feature + 1` TreeSHAP contributions (final entry is `base_margin + E[trees]` bias).
pub fn tree_shap(model: &XGBoostModel, features: &[f64]) -> Vec<f64> {
    let mut phi = vec![0.0_f64; model.num_feature + 1];
    let n = model.num_feature;
    let mut expected_trees = 0.0_f64;
    for tree in &model.trees {
        expected_trees += tree_expected_value(tree, 0);
        let mut ctx = ShapCtx {
            tree,
            features,
            phi: &mut phi[..n],
        };
        recurse(&mut ctx, 0, 0, &[], 1.0, 1.0, -1);
    }
    phi[n] = model.base_margin + expected_trees;
    phi
}
