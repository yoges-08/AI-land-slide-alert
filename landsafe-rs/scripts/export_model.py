"""Export LANDSAFE-NER XGBoost landslide model, sklearn preprocessor, and golden test vectors.

Outputs written to ``landsafe-rs/models/``:
  - ``landslide_model.json``: XGBoost Booster JSON saved via ``booster.save_model(...)``.
  - ``preprocessor.json``: Full ColumnTransformer / StandardScaler / OneHotEncoder /
    passthrough parameters, input schema (including ``prepare_feature_dataframe`` defaults),
    and the ordered 47 ``transformed_feature_names``.
  - ``golden_vectors.json``: >= 60 diverse test vectors covering nominal districts,
    extreme rainfall/saturation, boundary slopes/elevations, IS 1893 seismic zones,
    unknown/rare categoricals, and zero inputs, including ``transformed_features``,
    ``raw_margin``, ``predict_proba_class_1``, ``ml_service`` output, TreeSHAP
    ``pred_contribs`` (+ bias), and ``compute_geotechnical_fos`` outputs.

Includes a standalone self-check that reloads ``preprocessor.json`` and
``landslide_model.json`` from disk WITHOUT ``sklearn.compose.ColumnTransformer`` or
``joblib`` and verifies every golden vector matches within ``1e-6``.
"""

from __future__ import annotations

import json
import math
import sys
from pathlib import Path
from typing import Any, Dict, List

import joblib
import numpy as np
import xgboost as xgb

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
if str(REPO_ROOT) not in sys.path:
    sys.path.insert(0, str(REPO_ROOT))

from backend.app.services import ml_service  # noqa: E402

SRC_MODELS_DIR = REPO_ROOT / "backend" / "ml" / "models"
OUT_MODELS_DIR = REPO_ROOT / "landsafe-rs" / "models"
LOCATIONS_JSON = REPO_ROOT / "landsafe-rs" / "data" / "ne_india_locations.json"
if not LOCATIONS_JSON.exists():
    LOCATIONS_JSON = REPO_ROOT / "backend" / "data" / "ne_india_locations.json"

SELF_CHECK_TOL = 1e-6


def _parse_base_score_prob(raw_base_score: Any) -> float:
    """Parse XGBoost JSON ``learner_model_param.base_score`` (e.g. ``'[3.695E-1]'``)."""
    text = str(raw_base_score).strip()
    if text.startswith("[") and text.endswith("]"):
        text = text[1:-1].strip()
    if "," in text:
        text = text.split(",")[0].strip()
    return float(text)


def inspect_booster_json(model_json_path: Path) -> Dict[str, Any]:
    """Inspect exported XGBoost JSON structure and verify tree invariants."""
    with open(model_json_path, "r", encoding="utf-8") as f:
        data = json.load(f)

    learner = data["learner"]
    lmp = learner["learner_model_param"]
    objective = learner["objective"]
    gbtree = learner["gradient_booster"]
    gb_model = gbtree["model"]
    trees = gb_model["trees"]

    base_score_prob = _parse_base_score_prob(lmp["base_score"])
    base_margin = math.log(base_score_prob / (1.0 - base_score_prob))
    num_feature = int(lmp["num_feature"])

    total_nodes = 0
    max_nodes = 0
    split_types_seen = set()
    default_left_values = set()
    min_split_idx = num_feature
    max_split_idx = -1
    any_deleted = False
    any_categorical_splits = False

    for tree in trees:
        lc = tree["left_children"]
        rc = tree["right_children"]
        si = tree["split_indices"]
        dl = tree["default_left"]
        st = tree.get("split_type", [])
        num_nodes = len(lc)
        total_nodes += num_nodes
        max_nodes = max(max_nodes, num_nodes)
        if int(tree["tree_param"]["num_deleted"]) != 0:
            any_deleted = True
        if tree.get("categories"):
            any_categorical_splits = True
        for i in range(num_nodes):
            if lc[i] != -1:
                min_split_idx = min(min_split_idx, int(si[i]))
                max_split_idx = max(max_split_idx, int(si[i]))
                default_left_values.add(int(dl[i]))
                if st:
                    split_types_seen.add(int(st[i]))
            else:
                assert rc[i] == -1, f"Leaf node {i} has non-leaf right child {rc[i]}"

    return {
        "xgboost_format_version": data.get("version"),
        "gradient_booster_name": gbtree.get("name"),
        "objective_name": objective.get("name"),
        "reg_loss_param": objective.get("reg_loss_param"),
        "base_score_raw": lmp["base_score"],
        "base_score_probability": base_score_prob,
        "base_margin_logit": base_margin,
        "boost_from_average": lmp.get("boost_from_average"),
        "num_feature": num_feature,
        "num_class": int(lmp["num_class"]),
        "num_target": int(lmp["num_target"]),
        "num_parallel_tree": int(gb_model["gbtree_model_param"]["num_parallel_tree"]),
        "num_trees": int(gb_model["gbtree_model_param"]["num_trees"]),
        "actual_tree_count": len(trees),
        "total_nodes": total_nodes,
        "max_nodes_per_tree": max_nodes,
        "split_index_range": [min_split_idx, max_split_idx],
        "default_left_values": sorted(default_left_values),
        "split_types_seen": sorted(split_types_seen),
        "any_deleted_nodes": any_deleted,
        "any_categorical_splits": any_categorical_splits,
        "leaf_sentinel": -1,
        "split_comparison_precision": "float32",
        "split_comparison_note": (
            "XGBoost C++ DMatrix casts float64 features to float32 and compares "
            "float32(feature) < float32(split_condition). Pure-Rust tree evaluation "
            "must cast feature values and split thresholds to f32 for exact branch parity."
        ),
    }


def export_preprocessor(
    prep: Any,
    metadata: Dict[str, Any],
    out_path: Path,
) -> Dict[str, Any]:
    """Export sklearn ColumnTransformer parameters and input schema to JSON."""
    transformer_steps: List[Dict[str, Any]] = []
    numeric_spec: Dict[str, Any] = {}
    categorical_spec: Dict[str, Any] = {}
    boolean_spec: Dict[str, Any] = {}

    sklearn_out_names = [str(x) for x in prep.get_feature_names_out().tolist()]
    expected_stripped = [str(x) for x in metadata["transformed_feature_names"]]

    offset = 0
    for name, transformer, cols in prep.transformers_:
        col_list = [str(c) for c in cols]
        if name == "num":
            # Handle either direct StandardScaler or Pipeline(imputer, scaler)
            imputer_info = None
            scaler = transformer
            steps_meta = []
            if hasattr(transformer, "steps"):
                for step_name, step_obj in transformer.steps:
                    steps_meta.append({"name": step_name, "type": type(step_obj).__name__})
                    if hasattr(step_obj, "statistics_"):
                        imputer_info = {
                            "type": type(step_obj).__name__,
                            "strategy": step_obj.strategy,
                            "statistics": [float(v) for v in step_obj.statistics_.tolist()],
                        }
                    if hasattr(step_obj, "mean_"):
                        scaler = step_obj
            else:
                steps_meta.append({"name": "scaler", "type": type(scaler).__name__})

            out_count = len(col_list)
            numeric_spec = {
                "transformer_name": name,
                "columns": col_list,
                "output_start_index": offset,
                "output_count": out_count,
                "imputer": imputer_info,
                "scaler": {
                    "type": type(scaler).__name__,
                    "with_mean": bool(scaler.with_mean),
                    "with_std": bool(scaler.with_std),
                    "mean": [float(v) for v in scaler.mean_.tolist()],
                    "scale": [float(v) for v in scaler.scale_.tolist()],
                    "var": [float(v) for v in scaler.var_.tolist()],
                    "n_features_in": int(scaler.n_features_in_),
                    "n_samples_seen": int(scaler.n_samples_seen_),
                },
            }
            transformer_steps.append(
                {
                    "name": name,
                    "type": type(transformer).__name__,
                    "columns": col_list,
                    "steps": steps_meta,
                    "output_slice": [offset, offset + out_count],
                }
            )
            offset += out_count

        elif name == "cat":
            ohe = transformer
            steps_meta = [{"name": "encoder", "type": type(ohe).__name__}]
            if hasattr(transformer, "steps"):
                steps_meta = [{"name": sn, "type": type(so).__name__} for sn, so in transformer.steps]
                ohe = transformer.steps[-1][1]

            cat_entries = []
            cat_map: Dict[str, List[str]] = {}
            cat_offset = offset
            for col_name, cats_arr in zip(col_list, ohe.categories_):
                cats = [str(c) for c in cats_arr.tolist()]
                cat_map[col_name] = cats
                cat_entries.append(
                    {
                        "column": col_name,
                        "categories": cats,
                        "output_start_index": cat_offset,
                        "output_count": len(cats),
                        "output_feature_names": [f"{col_name}_{c}" for c in cats],
                    }
                )
                cat_offset += len(cats)

            out_count = cat_offset - offset
            categorical_spec = {
                "transformer_name": name,
                "columns": col_list,
                "output_start_index": offset,
                "output_count": out_count,
                "handle_unknown": str(ohe.handle_unknown),
                "drop": None if ohe.drop is None else str(ohe.drop),
                "sparse_output": bool(getattr(ohe, "sparse_output", False)),
                "categories_by_column": cat_map,
                "ordered_encoders": cat_entries,
            }
            transformer_steps.append(
                {
                    "name": name,
                    "type": type(transformer).__name__,
                    "columns": col_list,
                    "steps": steps_meta,
                    "output_slice": [offset, offset + out_count],
                }
            )
            offset += out_count

        elif name == "bool":
            out_count = len(col_list)
            boolean_spec = {
                "transformer_name": name,
                "columns": col_list,
                "output_start_index": offset,
                "output_count": out_count,
                "mode": "passthrough_int_float",
                "transformer_type": type(transformer).__name__,
            }
            transformer_steps.append(
                {
                    "name": name,
                    "type": type(transformer).__name__,
                    "columns": col_list,
                    "steps": [{"name": "passthrough", "type": type(transformer).__name__}],
                    "output_slice": [offset, offset + out_count],
                }
            )
            offset += out_count

        else:
            raise ValueError(f"Unexpected transformer '{name}' in preprocessor.joblib")

    stripped_sklearn_names = [
        n.replace("num__", "").replace("cat__", "").replace("bool__", "")
        for n in sklearn_out_names
    ]
    assert offset == len(sklearn_out_names) == 47, f"Expected 47 features, got {offset}"
    assert stripped_sklearn_names == expected_stripped, (
        "Mismatch between preprocessor output feature names and model_metadata.json"
    )

    # Exact input schema mirroring ml_service.prepare_feature_dataframe
    input_feature_schema = {
        "mandatory_features": ["rainfall_24h", "slope", "elevation"],
        "ordered_training_columns": (
            numeric_spec["columns"] + categorical_spec["columns"] + boolean_spec["columns"]
        ),
        "fields": {
            "rainfall_1h": {"type": "float", "required": False, "default": 0.0, "falsy_fallback": False},
            "rainfall_24h": {"type": "float", "required": True, "default": None, "falsy_fallback": False},
            "rainfall_7d_cumulative": {"type": "float", "required": False, "default": 0.0, "falsy_fallback": False},
            "rainfall_intensity": {"type": "float", "required": False, "default": 0.0, "falsy_fallback": False},
            "slope": {"type": "float", "required": True, "default": None, "falsy_fallback": False},
            "elevation": {"type": "float", "required": True, "default": None, "falsy_fallback": False},
            "distance_road": {"type": "float", "required": False, "default": 200.0, "falsy_fallback": False},
            "distance_river": {"type": "float", "required": False, "default": 500.0, "falsy_fallback": False},
            "historical_landslides": {"type": "int", "required": False, "default": 0, "falsy_fallback": False},
            "snow_cover_pct": {"type": "float", "required": False, "default": 0.0, "falsy_fallback": False},
            "snowmelt_rate": {"type": "float", "required": False, "default": 0.0, "falsy_fallback": False},
            "bare_soil_pct": {"type": "float", "required": False, "default": 15.0, "falsy_fallback": False},
            "vegetation_index": {"type": "float", "required": False, "default": 0.65, "falsy_fallback": False},
            "latitude": {"type": "float", "required": False, "default": 26.0, "falsy_fallback": False},
            "longitude": {"type": "float", "required": False, "default": 92.0, "falsy_fallback": False},
            "soil_type": {"type": "string", "required": False, "default": "Loam", "falsy_fallback": True},
            "land_cover": {"type": "string", "required": False, "default": "Dense Forest", "falsy_fallback": True},
            "geology": {"type": "string", "required": False, "default": "Phyllite & Schist", "falsy_fallback": True},
            "aspect": {"type": "string", "required": False, "default": "N", "falsy_fallback": True},
            "farm_change_flag": {"type": "bool", "required": False, "default": False, "falsy_fallback": False},
        },
        "geotechnical_extra_fields": {
            "is_1893_seismic_zone": {"type": "int", "required": False, "default": 4, "pga_map": {"2": 0.10, "3": 0.16, "4": 0.24, "5": 0.36}, "pga_default": 0.20}
        },
    }

    payload = {
        "schema_version": 1,
        "column_transformer_remainder": str(prep.remainder),
        "n_features_in": int(prep.n_features_in_),
        "n_features_out": len(expected_stripped),
        "transformer_steps": transformer_steps,
        "numeric": numeric_spec,
        "categorical": categorical_spec,
        "boolean": boolean_spec,
        "sklearn_feature_names_out": sklearn_out_names,
        "transformed_feature_names": expected_stripped,
        "input_feature_schema": input_feature_schema,
    }

    with open(out_path, "w", encoding="utf-8") as f:
        json.dump(payload, f, indent=2)
    return payload


def _build_test_cases() -> List[Dict[str, Any]]:
    """Build >= 60 diverse input cases covering all physical, categorical, and boundary regimes."""
    cases: List[Dict[str, Any]] = []

    def add_case(case_id: str, category: str, description: str, raw: Dict[str, Any]) -> None:
        cases.append(
            {
                "id": case_id,
                "category": category,
                "description": description,
                "raw_input": raw,
            }
        )

    # 1. Nominal districts from ne_india_locations.json (20 diverse locations across NE states)
    locations = []
    if LOCATIONS_JSON.exists():
        with open(LOCATIONS_JSON, "r", encoding="utf-8") as f:
            locations = json.load(f)

    # Pick spread across indices so we cover Sikkim, Arunachal, Assam, Meghalaya, Manipur, Mizoram, Nagaland, Tripura
    seen_states = set()
    picked_locs = []
    for loc in locations:
        st = loc.get("state")
        if st not in seen_states:
            picked_locs.append(loc)
            seen_states.add(st)
    for loc in locations:
        if len(picked_locs) >= 20:
            break
        if loc not in picked_locs and (loc.get("id", 0) % 7 == 0 or loc.get("soil_type") == "Coarse Sandy Loam"):
            picked_locs.append(loc)

    rain_profiles = [
        (12.5, 85.0, 210.0, 12.5, 4),
        (2.0, 18.0, 45.0, 2.0, 4),
        (28.0, 165.0, 410.0, 28.0, 5),
        (0.5, 5.0, 14.0, 0.5, 3),
        (19.0, 118.0, 295.0, 19.0, 4),
    ]
    for idx, loc in enumerate(picked_locs[:20]):
        r1, r24, r7d, rint, sz = rain_profiles[idx % len(rain_profiles)]
        add_case(
            f"nominal_district_{idx + 1:02d}",
            "nominal_district",
            f"{loc.get('name')} ({loc.get('district')}, {loc.get('state')})",
            {
                "rainfall_1h": r1,
                "rainfall_24h": r24,
                "rainfall_7d_cumulative": r7d,
                "rainfall_intensity": rint,
                "slope": float(loc["slope"]),
                "elevation": float(loc["elevation"]),
                "distance_road": float(loc["distance_road"]),
                "distance_river": float(loc["distance_river"]),
                "historical_landslides": int(loc["historical_landslides"]),
                "snow_cover_pct": float(loc["snow_cover_pct"]),
                "snowmelt_rate": float(loc["snowmelt_rate"]),
                "bare_soil_pct": float(loc["bare_soil_pct"]),
                "vegetation_index": float(loc["vegetation_index"]),
                "latitude": float(loc["latitude"]),
                "longitude": float(loc["longitude"]),
                "soil_type": str(loc["soil_type"]),
                "land_cover": str(loc["land_cover"]),
                "geology": str(loc["geology"]),
                "aspect": str(loc["aspect"]),
                "farm_change_flag": bool(loc["farm_change_flag"]),
                "is_1893_seismic_zone": sz,
            },
        )

    # 2. Extreme rainfall & saturation cases (10 cases)
    extreme_rain_specs = [
        ("extreme_cloudburst_shale", "Cloudburst 350mm/24h on Disang Shale steep slope", 78.0, 350.0, 780.0, 78.0, 41.0, 1450.0, "Clay Loam", "Slope Agriculture", "Disang Shale", "S", True, 5),
        ("extreme_monsoon_saturation", "Prolonged 7d monsoon 950mm saturation", 42.0, 240.0, 950.0, 42.0, 33.5, 980.0, "Silty Loam", "Open Forest", "Phyllite & Schist", "SW", True, 4),
        ("extreme_snowmelt_monsoon", "High-elevation snowmelt + heavy rain", 31.0, 175.0, 460.0, 31.0, 36.0, 3400.0, "Glacial Till", "Barren Rocky", "Quartzite & Phyllite", "NE", False, 4),
        ("extreme_flash_intensity", "Short-duration extreme 1h intensity 110mm/h", 110.0, 130.0, 180.0, 110.0, 29.0, 720.0, "Lateritic Clay", "Settlement", "Barail Sandstone", "E", True, 5),
        ("extreme_dry_spell_steep", "Zero rainfall dry season on steep slope", 0.0, 0.0, 0.0, 0.0, 44.0, 2100.0, "Rocky Loam", "Dense Forest", "Granitic Gneiss", "N", False, 4),
        ("extreme_saturated_low_slope", "Extreme saturation on gentle 6-deg valley", 55.0, 280.0, 620.0, 55.0, 6.0, 120.0, "Alluvial Loam", "Settlement", "Sub-Himalayan Sandstone", "SE", False, 3),
        ("extreme_road_cut_toe_erosion", "Heavy rain near road (12m) and river (25m)", 35.0, 195.0, 520.0, 35.0, 31.0, 650.0, "Loam", "Slope Agriculture", "Phyllite & Schist", "W", True, 5),
        ("extreme_deforested_bare_soil", "85% bare soil, low NDVI 0.12, heavy rain", 40.0, 210.0, 480.0, 40.0, 37.0, 1150.0, "Sandy Loam", "Barren Rocky", "Disang Shale", "NW", True, 4),
        ("extreme_moderate_threshold", "Threshold-borderline 100mm/24h", 18.0, 100.0, 260.0, 18.0, 24.0, 880.0, "Humus Rich Loam", "Shrubland", "Gneissic Complex", "S", False, 4),
        ("extreme_catastrophic_all", "All-driver simultaneous stress", 95.0, 420.0, 1100.0, 95.0, 52.0, 2650.0, "Clay Loam", "Barren Rocky", "Disang Shale", "SW", True, 5),
    ]
    for cid, desc, r1, r24, r7d, rint, slp, elev, soil, lc, geo, asp, fc, sz in extreme_rain_specs:
        add_case(
            cid,
            "extreme_rainfall",
            desc,
            {
                "rainfall_1h": r1,
                "rainfall_24h": r24,
                "rainfall_7d_cumulative": r7d,
                "rainfall_intensity": rint,
                "slope": slp,
                "elevation": elev,
                "distance_road": 12.0 if "road_cut" in cid else 85.0,
                "distance_river": 25.0 if "road_cut" in cid else 140.0,
                "historical_landslides": 8 if "catastrophic" in cid else 3,
                "snow_cover_pct": 72.0 if "snowmelt" in cid else 0.0,
                "snowmelt_rate": 8.5 if "snowmelt" in cid else 0.0,
                "bare_soil_pct": 85.0 if "bare_soil" in cid else 42.0,
                "vegetation_index": 0.12 if "bare_soil" in cid else 0.41,
                "latitude": 27.15,
                "longitude": 92.85,
                "soil_type": soil,
                "land_cover": lc,
                "geology": geo,
                "aspect": asp,
                "farm_change_flag": fc,
                "is_1893_seismic_zone": sz,
            },
        )

    # 3. Boundary slopes & elevations (10 cases)
    boundary_specs = [
        ("boundary_slope_0_deg", "Slope 0.0 deg (clamped to 1.0 in FoS)", 45.0, 0.0, 100.0, 4),
        ("boundary_slope_1_deg", "Slope 1.0 deg lower FoS clamp", 45.0, 1.0, 150.0, 4),
        ("boundary_slope_5_deg", "Slope 5.0 deg susceptibility zero threshold", 60.0, 5.0, 250.0, 4),
        ("boundary_slope_45_deg", "Slope 45.0 deg susceptibility max threshold", 90.0, 45.0, 1800.0, 4),
        ("boundary_slope_85_deg", "Slope 85.0 deg upper FoS clamp", 75.0, 85.0, 2800.0, 4),
        ("boundary_slope_90_deg", "Slope 90.0 deg vertical cliff (clamped 85 in FoS)", 75.0, 90.0, 3200.0, 4),
        ("boundary_elev_0_m", "Sea-level elevation 0m", 110.0, 12.0, 0.0, 3),
        ("boundary_elev_2200_m", "Snowline elevation threshold 2200m", 50.0, 28.0, 2200.0, 4),
        ("boundary_elev_4200_m", "Training max elevation 4200m", 25.0, 39.0, 4200.0, 4),
        ("boundary_elev_5500_m", "Extrapolated high alpine elevation 5500m", 15.0, 48.0, 5500.0, 4),
    ]
    for cid, desc, r24, slp, elev, sz in boundary_specs:
        add_case(
            cid,
            "boundary_slope_elevation",
            desc,
            {
                "rainfall_1h": round(r24 * 0.15, 2),
                "rainfall_24h": r24,
                "rainfall_7d_cumulative": round(r24 * 2.4, 2),
                "rainfall_intensity": round(r24 * 0.15, 2),
                "slope": slp,
                "elevation": elev,
                "distance_road": 250.0,
                "distance_river": 400.0,
                "historical_landslides": 2,
                "snow_cover_pct": 55.0 if elev >= 2200.0 else 0.0,
                "snowmelt_rate": 4.2 if elev >= 2200.0 else 0.0,
                "bare_soil_pct": 30.0,
                "vegetation_index": 0.52,
                "latitude": 27.4,
                "longitude": 88.6,
                "soil_type": "Rocky Loam",
                "land_cover": "Open Forest",
                "geology": "Gneissic Complex",
                "aspect": "NE",
                "farm_change_flag": False,
                "is_1893_seismic_zone": sz,
            },
        )

    # 4. Different IS 1893 seismic zones & geotechnical geology branches (8 cases)
    seismic_specs = [
        ("seismic_zone_2_gneiss", "IS 1893 Zone II on Gneissic Complex", 2, "Gneissic Complex"),
        ("seismic_zone_3_sandstone", "IS 1893 Zone III on Barail Sandstone", 3, "Barail Sandstone"),
        ("seismic_zone_4_phyllite", "IS 1893 Zone IV on Phyllite & Schist (weak rock)", 4, "Phyllite & Schist"),
        ("seismic_zone_5_shale", "IS 1893 Zone V on Disang Shale (weak rock)", 5, "Disang Shale"),
        ("seismic_zone_5_siwalik", "IS 1893 Zone V on Siwalik sandstone (c_eff=4.5, phi=33)", 5, "Siwalik Conglomerate"),
        ("seismic_zone_5_trap", "IS 1893 Zone V on Sylhet Trap & Limestone", 5, "Sylhet Trap & Limestone"),
        ("seismic_zone_missing_default", "Missing seismic zone defaults to Zone IV", None, "Quartzite & Phyllite"),
        ("seismic_zone_unmapped_1", "Unmapped seismic zone 1 uses PGA fallback 0.20", 1, "Granitic Gneiss"),
    ]
    for cid, desc, sz, geo in seismic_specs:
        raw = {
            "rainfall_1h": 20.0,
            "rainfall_24h": 135.0,
            "rainfall_7d_cumulative": 310.0,
            "rainfall_intensity": 20.0,
            "slope": 32.0,
            "elevation": 1400.0,
            "distance_road": 120.0,
            "distance_river": 260.0,
            "historical_landslides": 4,
            "snow_cover_pct": 0.0,
            "snowmelt_rate": 0.0,
            "bare_soil_pct": 38.0,
            "vegetation_index": 0.45,
            "latitude": 25.6,
            "longitude": 91.9,
            "soil_type": "Loam",
            "land_cover": "Open Forest",
            "geology": geo,
            "aspect": "SE",
            "farm_change_flag": True,
        }
        if sz is not None:
            raw["is_1893_seismic_zone"] = sz
        add_case(cid, "seismic_geotechnical", desc, raw)

    # 5. Unknown/rare categoricals, all categories coverage, and partial/default inputs (12 cases)
    add_case(
        "cat_unknown_soil",
        "unknown_categorical",
        "Unknown soil_type handled as all-zero one-hot",
        {"rainfall_24h": 80.0, "slope": 28.0, "elevation": 1100.0, "soil_type": "Volcanic Ash", "land_cover": "Dense Forest", "geology": "Phyllite & Schist", "aspect": "N"},
    )
    add_case(
        "cat_unknown_land_cover",
        "unknown_categorical",
        "Unknown land_cover handled as all-zero one-hot",
        {"rainfall_24h": 80.0, "slope": 28.0, "elevation": 1100.0, "soil_type": "Loam", "land_cover": "Alpine Meadow", "geology": "Phyllite & Schist", "aspect": "N"},
    )
    add_case(
        "cat_unknown_geology",
        "unknown_categorical",
        "Unknown geology handled as all-zero one-hot",
        {"rainfall_24h": 80.0, "slope": 28.0, "elevation": 1100.0, "soil_type": "Loam", "land_cover": "Dense Forest", "geology": "Unknown Precambrian", "aspect": "N"},
    )
    add_case(
        "cat_unknown_aspect",
        "unknown_categorical",
        "Unknown aspect handled as all-zero one-hot",
        {"rainfall_24h": 80.0, "slope": 28.0, "elevation": 1100.0, "soil_type": "Loam", "land_cover": "Dense Forest", "geology": "Phyllite & Schist", "aspect": "FLAT"},
    )
    add_case(
        "cat_all_unknown",
        "unknown_categorical",
        "All 4 categorical features unknown simultaneously",
        {
            "rainfall_1h": 15.0,
            "rainfall_24h": 95.0,
            "rainfall_7d_cumulative": 220.0,
            "rainfall_intensity": 15.0,
            "slope": 30.0,
            "elevation": 1500.0,
            "soil_type": "Peat",
            "land_cover": "Glacier",
            "geology": "Basalt",
            "aspect": "NNE",
            "farm_change_flag": True,
        },
    )
    add_case(
        "cat_empty_strings_fallback",
        "unknown_categorical",
        "Empty strings fall back to prepare_feature_dataframe defaults",
        {
            "rainfall_24h": 65.0,
            "slope": 22.0,
            "elevation": 850.0,
            "soil_type": "",
            "land_cover": "",
            "geology": "",
            "aspect": "",
        },
    )
    add_case(
        "partial_mandatory_only",
        "partial_defaults",
        "Only mandatory fields rainfall_24h, slope, elevation supplied",
        {"rainfall_24h": 75.0, "slope": 26.5, "elevation": 1200.0},
    )
    add_case(
        "partial_mandatory_farm_true",
        "partial_defaults",
        "Mandatory fields + farm_change_flag=True",
        {"rainfall_24h": 75.0, "slope": 26.5, "elevation": 1200.0, "farm_change_flag": True},
    )
    # Extra known categories to ensure every single category value across all 4 OHE columns appears at least once
    extra_cat_combos = [
        ("cat_combo_1", "Humus Rich Loam", "Shrubland", "Sub-Himalayan Sandstone", "E", False),
        ("cat_combo_2", "Glacial Till", "Slope Agriculture", "Granitic Gneiss", "NW", True),
        ("cat_combo_3", "Lateritic Clay", "Settlement", "Quartzite & Phyllite", "SW", False),
        ("cat_combo_4", "Silty Loam", "Barren Rocky", "Sylhet Trap & Limestone", "SE", True),
    ]
    for cid, soil, lc, geo, asp, fc in extra_cat_combos:
        add_case(
            cid,
            "categorical_coverage",
            f"Known category combination ({soil}, {lc}, {geo}, {asp})",
            {
                "rainfall_1h": 11.0,
                "rainfall_24h": 88.0,
                "rainfall_7d_cumulative": 195.0,
                "rainfall_intensity": 11.0,
                "slope": 27.5,
                "elevation": 1350.0,
                "distance_road": 175.0,
                "distance_river": 420.0,
                "historical_landslides": 2,
                "snow_cover_pct": 0.0,
                "snowmelt_rate": 0.0,
                "bare_soil_pct": 28.0,
                "vegetation_index": 0.55,
                "latitude": 26.4,
                "longitude": 93.2,
                "soil_type": soil,
                "land_cover": lc,
                "geology": geo,
                "aspect": asp,
                "farm_change_flag": fc,
                "is_1893_seismic_zone": 4,
            },
        )

    # 6. Zero & near-zero inputs + edge numeric cases (12 cases)
    zero_and_edge_specs = [
        (
            "zero_all_numeric",
            "All numeric values explicitly 0.0 (exercises falsy fallback in prepare_feature_dataframe vs FoS)",
            {
                "rainfall_1h": 0.0,
                "rainfall_24h": 0.0,
                "rainfall_7d_cumulative": 0.0,
                "rainfall_intensity": 0.0,
                "slope": 0.0,
                "elevation": 0.0,
                "distance_road": 0.0,
                "distance_river": 0.0,
                "historical_landslides": 0,
                "snow_cover_pct": 0.0,
                "snowmelt_rate": 0.0,
                "bare_soil_pct": 0.0,
                "vegetation_index": 0.0,
                "latitude": 0.0,
                "longitude": 0.0,
                "soil_type": "Loam",
                "land_cover": "Dense Forest",
                "geology": "Phyllite & Schist",
                "aspect": "N",
                "farm_change_flag": False,
                "is_1893_seismic_zone": 4,
            },
        ),
        (
            "zero_rainfall_only",
            "Zero rainfall with non-zero physical location features",
            {
                "rainfall_1h": 0.0,
                "rainfall_24h": 0.0,
                "rainfall_7d_cumulative": 0.0,
                "rainfall_intensity": 0.0,
                "slope": 18.0,
                "elevation": 750.0,
                "distance_road": 350.0,
                "distance_river": 900.0,
                "historical_landslides": 0,
                "snow_cover_pct": 0.0,
                "snowmelt_rate": 0.0,
                "bare_soil_pct": 12.0,
                "vegetation_index": 0.72,
                "latitude": 25.8,
                "longitude": 91.5,
                "soil_type": "Alluvial Loam",
                "land_cover": "Dense Forest",
                "geology": "Gneissic Complex",
                "aspect": "E",
                "farm_change_flag": False,
                "is_1893_seismic_zone": 3,
            },
        ),
        (
            "near_zero_epsilons",
            "Tiny positive epsilons avoiding falsy 0.0 fallback",
            {
                "rainfall_1h": 0.01,
                "rainfall_24h": 0.01,
                "rainfall_7d_cumulative": 0.01,
                "rainfall_intensity": 0.01,
                "slope": 1.5,
                "elevation": 10.0,
                "distance_road": 1.0,
                "distance_river": 1.0,
                "historical_landslides": 0,
                "snow_cover_pct": 0.01,
                "snowmelt_rate": 0.01,
                "bare_soil_pct": 0.01,
                "vegetation_index": 0.01,
                "latitude": 22.1,
                "longitude": 88.1,
                "soil_type": "Sandy Loam",
                "land_cover": "Open Forest",
                "geology": "Barail Sandstone",
                "aspect": "S",
                "farm_change_flag": False,
                "is_1893_seismic_zone": 2,
            },
        ),
        (
            "edge_vegetation_1_0",
            "Maximum vegetation_index 1.0 (c_root capped at 6.0 kPa)",
            {
                "rainfall_1h": 14.0,
                "rainfall_24h": 92.0,
                "rainfall_7d_cumulative": 240.0,
                "rainfall_intensity": 14.0,
                "slope": 29.0,
                "elevation": 1100.0,
                "distance_road": 220.0,
                "distance_river": 480.0,
                "historical_landslides": 1,
                "snow_cover_pct": 0.0,
                "snowmelt_rate": 0.0,
                "bare_soil_pct": 5.0,
                "vegetation_index": 1.0,
                "latitude": 24.5,
                "longitude": 92.7,
                "soil_type": "Humus Rich Loam",
                "land_cover": "Dense Forest",
                "geology": "Granitic Gneiss",
                "aspect": "N",
                "farm_change_flag": False,
                "is_1893_seismic_zone": 4,
            },
        ),
        (
            "edge_vegetation_above_1",
            "Out-of-range vegetation_index 1.5 (c_root still clamped to 6.0 kPa)",
            {
                "rainfall_1h": 14.0,
                "rainfall_24h": 92.0,
                "rainfall_7d_cumulative": 240.0,
                "rainfall_intensity": 14.0,
                "slope": 29.0,
                "elevation": 1100.0,
                "vegetation_index": 1.5,
                "is_1893_seismic_zone": 4,
            },
        ),
        (
            "edge_bare_soil_100",
            "100% bare soil exposure",
            {
                "rainfall_1h": 22.0,
                "rainfall_24h": 130.0,
                "rainfall_7d_cumulative": 310.0,
                "rainfall_intensity": 22.0,
                "slope": 34.0,
                "elevation": 1450.0,
                "bare_soil_pct": 100.0,
                "vegetation_index": 0.05,
                "land_cover": "Barren Rocky",
                "is_1893_seismic_zone": 5,
            },
        ),
        (
            "edge_snow_cover_100",
            "100% snow cover with high snowmelt rate",
            {
                "rainfall_1h": 8.0,
                "rainfall_24h": 55.0,
                "rainfall_7d_cumulative": 160.0,
                "rainfall_intensity": 8.0,
                "slope": 38.0,
                "elevation": 3950.0,
                "snow_cover_pct": 100.0,
                "snowmelt_rate": 10.0,
                "soil_type": "Glacial Till",
                "geology": "Quartzite & Phyllite",
                "is_1893_seismic_zone": 4,
            },
        ),
        (
            "edge_historical_landslides_25",
            "Very high historical_landslides=25",
            {
                "rainfall_1h": 18.0,
                "rainfall_24h": 110.0,
                "rainfall_7d_cumulative": 280.0,
                "rainfall_intensity": 18.0,
                "slope": 36.0,
                "elevation": 1750.0,
                "historical_landslides": 25,
                "distance_road": 35.0,
                "distance_river": 90.0,
                "is_1893_seismic_zone": 5,
            },
        ),
        (
            "edge_low_clamp_0_02",
            "Ultra-benign input hitting 0.02 lower hazard clamp",
            {
                "rainfall_1h": 0.1,
                "rainfall_24h": 0.5,
                "rainfall_7d_cumulative": 1.0,
                "rainfall_intensity": 0.1,
                "slope": 2.5,
                "elevation": 60.0,
                "distance_road": 2500.0,
                "distance_river": 3500.0,
                "historical_landslides": 0,
                "bare_soil_pct": 5.0,
                "vegetation_index": 0.92,
                "soil_type": "Alluvial Loam",
                "land_cover": "Dense Forest",
                "geology": "Gneissic Complex",
                "aspect": "N",
                "farm_change_flag": False,
                "is_1893_seismic_zone": 2,
            },
        ),
        (
            "edge_high_clamp_0_98",
            "Severe multi-factor input approaching/hitting 0.98 upper hazard clamp",
            {
                "rainfall_1h": 85.0,
                "rainfall_24h": 390.0,
                "rainfall_7d_cumulative": 980.0,
                "rainfall_intensity": 85.0,
                "slope": 49.0,
                "elevation": 2400.0,
                "distance_road": 15.0,
                "distance_river": 30.0,
                "historical_landslides": 18,
                "snow_cover_pct": 45.0,
                "snowmelt_rate": 7.5,
                "bare_soil_pct": 88.0,
                "vegetation_index": 0.10,
                "latitude": 27.6,
                "longitude": 88.7,
                "soil_type": "Clay Loam",
                "land_cover": "Barren Rocky",
                "geology": "Disang Shale",
                "aspect": "S",
                "farm_change_flag": True,
                "is_1893_seismic_zone": 5,
            },
        ),
        (
            "edge_far_distances",
            "Very large distance_road=5000m and distance_river=10000m",
            {
                "rainfall_1h": 6.0,
                "rainfall_24h": 42.0,
                "rainfall_7d_cumulative": 110.0,
                "rainfall_intensity": 6.0,
                "slope": 16.0,
                "elevation": 540.0,
                "distance_road": 5000.0,
                "distance_river": 10000.0,
                "is_1893_seismic_zone": 3,
            },
        ),
        (
            "edge_negative_lat_lon_boundary",
            "Outside NE India bounding box (lat 20.0, lon 98.5)",
            {
                "rainfall_1h": 16.0,
                "rainfall_24h": 95.0,
                "rainfall_7d_cumulative": 250.0,
                "rainfall_intensity": 16.0,
                "slope": 25.0,
                "elevation": 900.0,
                "latitude": 20.0,
                "longitude": 98.5,
                "is_1893_seismic_zone": 4,
            },
        ),
    ]
    for cid, desc, raw in zero_and_edge_specs:
        add_case(cid, "zero_and_edge", desc, raw)

    assert len(cases) >= 60, f"Expected >= 60 test cases, got {len(cases)}"
    return cases


def preprocess_from_json(raw_input: Dict[str, Any], prep_cfg: Dict[str, Any]) -> np.ndarray:
    """Replicate sklearn ColumnTransformer strictly from ``preprocessor.json`` without sklearn."""
    schema = prep_cfg["input_feature_schema"]["fields"]
    resolved: Dict[str, Any] = {}

    for field_name, spec in schema.items():
        val = raw_input.get(field_name)
        ftype = spec["type"]
        default = spec["default"]
        falsy_fallback = spec["falsy_fallback"]

        if ftype == "float":
            if spec["required"]:
                resolved[field_name] = float(val)
            else:
                if falsy_fallback:
                    resolved[field_name] = float(val if val is not None else default) or float(default)
                else:
                    resolved[field_name] = float(default if val is None else val)
        elif ftype == "int":
            if falsy_fallback:
                resolved[field_name] = int(val if val is not None else default) or int(default)
            else:
                resolved[field_name] = int(default if val is None else val)
        elif ftype == "string":
            sval = default if val is None else str(val)
            if falsy_fallback and not sval:
                sval = str(default)
            resolved[field_name] = sval
        elif ftype == "bool":
            resolved[field_name] = int(bool(default if val is None else val))
        else:
            raise ValueError(f"Unsupported schema type {ftype}")

    out: List[float] = []

    # 1. Numeric StandardScaler
    num_cfg = prep_cfg["numeric"]
    means = num_cfg["scaler"]["mean"]
    scales = num_cfg["scaler"]["scale"]
    for col, mean, scale in zip(num_cfg["columns"], means, scales):
        x = float(resolved[col])
        out.append((x - mean) / scale)

    # 2. Categorical OneHotEncoder
    cat_cfg = prep_cfg["categorical"]
    handle_unknown = cat_cfg["handle_unknown"]
    for enc in cat_cfg["ordered_encoders"]:
        val = str(resolved[enc["column"]])
        cats = enc["categories"]
        matched = False
        for c in cats:
            if val == c:
                out.append(1.0)
                matched = True
            else:
                out.append(0.0)
        if not matched and handle_unknown != "ignore":
            raise ValueError(f"Unknown category '{val}' for column '{enc['column']}'")

    # 3. Boolean passthrough
    for col in prep_cfg["boolean"]["columns"]:
        out.append(float(resolved[col]))

    return np.array(out, dtype=np.float64)


def predict_margin_pure_json(features_vec: List[float], model_json: Dict[str, Any]) -> float:
    """Evaluate raw XGBoost margin directly from ``landslide_model.json`` trees using float32 split comparisons."""
    learner = model_json["learner"]
    base_prob = _parse_base_score_prob(learner["learner_model_param"]["base_score"])
    margin = math.log(base_prob / (1.0 - base_prob))
    trees = learner["gradient_booster"]["model"]["trees"]
    vec_f32 = [np.float32(v) for v in features_vec]

    for tree in trees:
        lc = tree["left_children"]
        rc = tree["right_children"]
        si = tree["split_indices"]
        sc = tree["split_conditions"]
        dl = tree["default_left"]
        node = 0
        while lc[node] != -1:
            fidx = si[node]
            val = vec_f32[fidx]
            if np.isnan(val):
                node = lc[node] if dl[node] else rc[node]
            elif val < np.float32(sc[node]):
                node = lc[node]
            else:
                node = rc[node]
        margin += float(sc[node])
    return margin


def run_self_check(
    prep_json_path: Path,
    model_json_path: Path,
    golden_json_path: Path,
) -> Dict[str, float]:
    """Reload JSON artifacts without sklearn/joblib and verify all golden vectors."""
    with open(prep_json_path, "r", encoding="utf-8") as f:
        prep_cfg = json.load(f)
    with open(model_json_path, "r", encoding="utf-8") as f:
        model_json = json.load(f)
    with open(golden_json_path, "r", encoding="utf-8") as f:
        golden_doc = json.load(f)

    booster = xgb.Booster()
    booster.load_model(str(model_json_path))

    max_feat_diff = 0.0
    max_margin_diff = 0.0
    max_prob_diff = 0.0
    max_contribs_diff = 0.0
    max_pure_tree_margin_diff = 0.0

    for vec in golden_doc["vectors"]:
        x_reconstructed = preprocess_from_json(vec["raw_input"], prep_cfg)
        x_expected = np.array(vec["transformed_features"], dtype=np.float64)
        feat_diff = float(np.max(np.abs(x_reconstructed - x_expected)))
        max_feat_diff = max(max_feat_diff, feat_diff)
        assert feat_diff < SELF_CHECK_TOL, (
            f"Feature diff {feat_diff} >= {SELF_CHECK_TOL} on case {vec['id']}"
        )

        dmat = xgb.DMatrix(x_reconstructed.reshape(1, -1))
        margin = float(booster.predict(dmat, output_margin=True)[0])
        prob = float(booster.predict(dmat)[0])
        contribs = booster.predict(dmat, pred_contribs=True)[0]

        margin_diff = abs(margin - float(vec["raw_margin"]))
        prob_diff = abs(prob - float(vec["predict_proba_class_1"]))
        contribs_diff = float(
            np.max(np.abs(contribs - np.array(vec["pred_contribs"], dtype=np.float64)))
        )

        max_margin_diff = max(max_margin_diff, margin_diff)
        max_prob_diff = max(max_prob_diff, prob_diff)
        max_contribs_diff = max(max_contribs_diff, contribs_diff)

        assert margin_diff < SELF_CHECK_TOL, (
            f"Margin diff {margin_diff} >= {SELF_CHECK_TOL} on case {vec['id']}"
        )
        assert prob_diff < SELF_CHECK_TOL, (
            f"Prob diff {prob_diff} >= {SELF_CHECK_TOL} on case {vec['id']}"
        )
        assert contribs_diff < SELF_CHECK_TOL, (
            f"Contribs diff {contribs_diff} >= {SELF_CHECK_TOL} on case {vec['id']}"
        )

        # Also verify pure-Python tree traversal against XGBoost C++ output_margin
        pure_margin = predict_margin_pure_json(x_reconstructed.tolist(), model_json)
        pure_diff = abs(pure_margin - float(vec["raw_margin"]))
        max_pure_tree_margin_diff = max(max_pure_tree_margin_diff, pure_diff)
        assert pure_diff < 1e-5, (
            f"Pure tree margin diff {pure_diff} >= 1e-5 on case {vec['id']}"
        )

    return {
        "max_feature_diff": max_feat_diff,
        "max_margin_diff": max_margin_diff,
        "max_prob_diff": max_prob_diff,
        "max_contribs_diff": max_contribs_diff,
        "max_pure_tree_margin_diff": max_pure_tree_margin_diff,
    }


def main() -> None:
    OUT_MODELS_DIR.mkdir(parents=True, exist_ok=True)

    model_joblib_path = SRC_MODELS_DIR / "best_landslide_model.joblib"
    prep_joblib_path = SRC_MODELS_DIR / "preprocessor.joblib"
    metadata_path = SRC_MODELS_DIR / "model_metadata.json"

    landslide_model = joblib.load(model_joblib_path)
    preprocessor = joblib.load(prep_joblib_path)
    with open(metadata_path, "r", encoding="utf-8") as f:
        metadata = json.load(f)

    # 1. Save XGBoost booster as JSON and inspect its learner structure
    model_json_path = OUT_MODELS_DIR / "landslide_model.json"
    booster = landslide_model.get_booster()
    booster.save_model(str(model_json_path))
    booster_inspection = inspect_booster_json(model_json_path)

    # 2. Export preprocessor parameters
    prep_json_path = OUT_MODELS_DIR / "preprocessor.json"
    prep_payload = export_preprocessor(preprocessor, metadata, prep_json_path)

    # 3. Generate golden test vectors
    cases = _build_test_cases()
    vectors: List[Dict[str, Any]] = []
    max_contribs_sum_diff = 0.0

    for case in cases:
        raw = case["raw_input"]
        df_in = ml_service.prepare_feature_dataframe(raw)
        resolved_input = df_in.iloc[0].to_dict()
        # Normalize numpy scalars to native Python types
        resolved_clean = {
            k: (int(v) if k in ("historical_landslides", "farm_change_flag") else (str(v) if isinstance(v, str) else float(v)))
            for k, v in resolved_input.items()
        }

        X_proc = preprocessor.transform(df_in)
        dmat = xgb.DMatrix(X_proc)

        raw_margin = float(booster.predict(dmat, output_margin=True)[0])
        prob_class_1 = float(landslide_model.predict_proba(X_proc)[0, 1])
        prob_booster = float(booster.predict(dmat)[0])
        assert abs(prob_class_1 - prob_booster) < 1e-6, (
            f"XGBClassifier predict_proba ({prob_class_1}) != booster.predict ({prob_booster})"
        )

        contribs = [float(x) for x in booster.predict(dmat, pred_contribs=True)[0].tolist()]
        contribs_sum = float(sum(contribs))
        contribs_margin_diff = abs(contribs_sum - raw_margin)
        max_contribs_sum_diff = max(max_contribs_sum_diff, contribs_margin_diff)
        assert contribs_margin_diff < 1e-5, (
            f"sum(pred_contribs)={contribs_sum} != raw_margin={raw_margin} on {case['id']}"
        )

        ml_out = ml_service.predict_risk(raw)
        fos_out = ml_service.compute_geotechnical_fos(raw, ml_out["hazard_index"])

        vectors.append(
            {
                "id": case["id"],
                "category": case["category"],
                "description": case["description"],
                "raw_input": raw,
                "resolved_input": resolved_clean,
                "transformed_features": [float(x) for x in X_proc[0].tolist()],
                "raw_margin": raw_margin,
                "predict_proba_class_1": prob_class_1,
                "ml_service_output": {
                    "hazard_index": ml_out["hazard_index"],
                    "risk_category": ml_out["risk_category"],
                    "factor_of_safety": ml_out["factor_of_safety"],
                    "susceptibility_score": ml_out["susceptibility_score"],
                    "trigger_score": ml_out["trigger_score"],
                    "model_uncertainty": ml_out["model_uncertainty"],
                    "key_risk_factors": ml_out["key_risk_factors"],
                    "top_factors": ml_out["top_factors"],
                    "shap_values": ml_out["shap_values"],
                },
                "pred_contribs": contribs,
                "pred_contribs_feature_values": contribs[:-1],
                "pred_contribs_bias": contribs[-1],
                "pred_contribs_sum": contribs_sum,
                "contribs_margin_abs_diff": contribs_margin_diff,
                "geotechnical_fos": fos_out,
            }
        )

    golden_json_path = OUT_MODELS_DIR / "golden_vectors.json"
    golden_payload = {
        "metadata": {
            "schema_version": 1,
            "vector_count": len(vectors),
            "feature_count": prep_payload["n_features_out"],
            "transformed_feature_names": prep_payload["transformed_feature_names"],
            "max_contribs_margin_abs_diff": max_contribs_sum_diff,
            "booster_inspection": booster_inspection,
            "model_metadata_summary": {
                "best_model": metadata.get("best_model"),
                "calibration": metadata.get("calibration", "UNCALIBRATED"),
                "prototype_disclaimer": metadata.get("prototype_disclaimer"),
            },
        },
        "vectors": vectors,
    }
    with open(golden_json_path, "w", encoding="utf-8") as f:
        json.dump(golden_payload, f, indent=2)

    # 4. Internal standalone self-check without sklearn ColumnTransformer
    diffs = run_self_check(prep_json_path, model_json_path, golden_json_path)

    print("Export completed successfully:")
    print(f"  landslide_model.json : {model_json_path} ({booster_inspection['actual_tree_count']} trees, {booster_inspection['total_nodes']} nodes)")
    print(f"  preprocessor.json    : {prep_json_path} ({prep_payload['n_features_in']} raw -> {prep_payload['n_features_out']} transformed features)")
    print(f"  golden_vectors.json  : {golden_json_path} ({len(vectors)} golden vectors)")
    print(f"  max |sum(pred_contribs) - raw_margin| : {max_contribs_sum_diff:.3e}")
    print("Standalone self-check (no sklearn ColumnTransformer, tolerance < 1e-6):")
    for k, v in diffs.items():
        print(f"  {k}: {v:.3e}")


if __name__ == "__main__":
    main()
