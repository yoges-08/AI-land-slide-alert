"""Model inference and SHAP attribution.

M0, confirmed defect 6: the shipped model was trained on synthetic data whose
labels were computed from a hand-weighted sigmoid of the same features
(train_models.py). Its outputs are not probabilities of anything observable, so
every "probability"/"confidence %" word is removed here and the output is named
what it is: an uncalibrated hazard index.

The SHAP explainer wiring and the main.py startup hook are real, working
infrastructure and are kept untouched. Only the meaning of the number changed.
M6 either retrains on real labelled events with time-based splits, or replaces
this with a susceptibility x trigger index.
"""
import gc
import json
import math
import os
from pathlib import Path
from typing import Dict, Any
import numpy as np
import pandas as pd
import joblib
import xgboost as xgb

MODELS_DIR = Path(__file__).resolve().parent.parent.parent / "ml" / "models"

# Global lazy loaded models
_LANDSLIDE_MODEL = None
_PREPROCESSOR = None
_FLOOD_MODEL = None
_METADATA = None
_SHAP_EXPLAINER = None

class _NativeXGBShapExplainer:
    """Compute exact TreeSHAP values via XGBoost C++ pred_contribs without loading shap/numba (~70 MB saved)."""

    def __init__(self, model):
        self._model = model
        self._fallback = None
        if not hasattr(model, "get_booster"):
            import shap
            self._fallback = shap.TreeExplainer(model)

    def shap_values(self, X):
        if self._fallback is not None:
            return self._fallback.shap_values(X)
        dmat = xgb.DMatrix(X)
        contribs = self._model.get_booster().predict(dmat, pred_contribs=True)
        return contribs[:, :-1]


def _limit_model_threads(model) -> None:
    """Force single-threaded inference so multi-core Render hosts do not spawn thread pools."""
    if model is None:
        return
    try:
        if hasattr(model, "n_jobs"):
            model.n_jobs = 1
        if hasattr(model, "set_params"):
            params = model.get_params(deep=False)
            if "n_jobs" in params:
                model.set_params(n_jobs=1)
        if hasattr(model, "get_booster"):
            model.get_booster().set_param({"nthread": 1})
    except Exception:
        pass


def load_ml_assets():
    global _LANDSLIDE_MODEL, _PREPROCESSOR, _FLOOD_MODEL, _METADATA, _SHAP_EXPLAINER
    if _LANDSLIDE_MODEL is None:
        model_path = MODELS_DIR / "best_landslide_model.joblib"
        prep_path = MODELS_DIR / "preprocessor.joblib"
        meta_path = MODELS_DIR / "model_metadata.json"

        if model_path.exists() and prep_path.exists():
            _LANDSLIDE_MODEL = joblib.load(model_path)
            _limit_model_threads(_LANDSLIDE_MODEL)
            _PREPROCESSOR = joblib.load(prep_path)
            _FLOOD_MODEL = None
            if meta_path.exists():
                with open(meta_path, "r", encoding="utf-8") as f:
                    _METADATA = json.load(f)
            _SHAP_EXPLAINER = None
            gc.collect()


def _get_shap_explainer():
    """Get or lazily construct the lightweight native TreeSHAP explainer."""
    global _SHAP_EXPLAINER
    if _LANDSLIDE_MODEL is not None and (
        _SHAP_EXPLAINER is None
        or getattr(_SHAP_EXPLAINER, "_model", None) is not _LANDSLIDE_MODEL
    ):
        try:
            _SHAP_EXPLAINER = _NativeXGBShapExplainer(_LANDSLIDE_MODEL)
        except Exception as e:
            print(f"Warning initializing SHAP explainer lazily: {e}")
            _SHAP_EXPLAINER = None
    return _SHAP_EXPLAINER


def _opt_float(features: Dict[str, Any], key: str, default: float, *, finite_fallback: bool = False) -> float:
    """Return float(features[key]) when present and non-None, else default (preserves 0.0)."""
    val = features.get(key)
    if val is None:
        return default
    num = float(val)
    if finite_fallback and not math.isfinite(num):
        return default
    return num


def _opt_int(features: Dict[str, Any], key: str, default: int) -> int:
    """Return int(features[key]) when present and non-None, else default (preserves 0)."""
    val = features.get(key)
    if val is None:
        return default
    num = float(val)
    if not math.isfinite(num):
        return default
    return int(num)


def prepare_feature_dataframe(features: Dict[str, Any]) -> pd.DataFrame:
    """
    Constructs a single-row DataFrame aligned with training columns.
    Enforces validation of mandatory physical parameters.
    """
    mandatory = ["rainfall_24h", "slope", "elevation"]
    missing = [k for k in mandatory if features.get(k) is None]
    if missing:
        raise ValueError(f"Missing mandatory physical feature(s) for landslide inference: {', '.join(missing)}")
    for k in mandatory:
        if not math.isfinite(float(features[k])):
            raise ValueError(f"Mandatory physical feature '{k}' must be a finite number, got {features[k]!r}")

    row = {
        "rainfall_1h": _opt_float(features, "rainfall_1h", 0.0, finite_fallback=True),
        "rainfall_24h": float(features["rainfall_24h"]),
        "rainfall_7d_cumulative": _opt_float(features, "rainfall_7d_cumulative", 0.0, finite_fallback=True),
        "rainfall_intensity": _opt_float(features, "rainfall_intensity", 0.0, finite_fallback=True),
        "slope": float(features["slope"]),
        "elevation": float(features["elevation"]),
        "distance_road": _opt_float(features, "distance_road", 200.0, finite_fallback=True),
        "distance_river": _opt_float(features, "distance_river", 500.0, finite_fallback=True),
        "historical_landslides": _opt_int(features, "historical_landslides", 0),
        "snow_cover_pct": _opt_float(features, "snow_cover_pct", 0.0, finite_fallback=True),
        "snowmelt_rate": _opt_float(features, "snowmelt_rate", 0.0, finite_fallback=True),
        "bare_soil_pct": _opt_float(features, "bare_soil_pct", 15.0, finite_fallback=True),
        "vegetation_index": _opt_float(features, "vegetation_index", 0.65, finite_fallback=True),
        "latitude": _opt_float(features, "latitude", 26.0, finite_fallback=True),
        "longitude": _opt_float(features, "longitude", 92.0, finite_fallback=True),
        "soil_type": str(features.get("soil_type") or "Loam"),
        "land_cover": str(features.get("land_cover") or "Dense Forest"),
        "geology": str(features.get("geology") or "Phyllite & Schist"),
        "aspect": str(features.get("aspect") or "N"),
        "farm_change_flag": int(bool(features.get("farm_change_flag", False))),
    }
    return pd.DataFrame([row])

def compute_geotechnical_fos(features: Dict[str, Any], ml_hazard_index: float) -> Dict[str, Any]:
    """Infinite-slope geotechnical Factor of Safety (FoS) with IS 1893 seismicity.

    Follows ARCHITECTURE.md Section 5:
      FoS = (c' + c_r + (gamma*z - gamma_w*h_w)*cos^2(theta)*tan(phi')) /
            (gamma*z*sin(theta)*cos(theta) + k_h*gamma*z*cos(theta))
    """
    slope_raw = _opt_float(features, "slope", 15.0)
    ml_idx = float(ml_hazard_index)
    rain_24h_raw = _opt_float(features, "rainfall_24h", 0.0)
    rain_7d_raw = _opt_float(features, "rainfall_7d_cumulative", 0.0)
    veg_raw = _opt_float(features, "vegetation_index", 0.5)
    for name, val in (
        ("slope", slope_raw),
        ("ml_hazard_index", ml_idx),
        ("rainfall_24h", rain_24h_raw),
        ("rainfall_7d_cumulative", rain_7d_raw),
        ("vegetation_index", veg_raw),
    ):
        if not math.isfinite(val):
            raise ValueError(f"Non-finite input '{name}' in compute_geotechnical_fos: {val!r}")

    rain_24h = max(0.0, rain_24h_raw)
    rain_7d = max(0.0, rain_7d_raw)
    veg = veg_raw
    geo = str(features.get("geology", "") or "").lower()

    # Saturation height ratio h_w / z driven by 24h & 7d rainfall
    sat_ratio = min(1.0, (rain_24h / 180.0) * 0.65 + (rain_7d / 450.0) * 0.35)

    if slope_raw <= 0.0:
        # Flat or non-sloping terrain has no downslope gravitational shear plane.
        slope_deg = 0.0
        fos = 5.0
    elif slope_raw >= 90.0:
        # Vertical/overhanging cliff exceeds infinite-slope assumptions (cos(90)=0); mark unstable.
        slope_deg = 90.0
        fos = 0.15
    else:
        slope_deg = min(85.0, slope_raw)
        theta = math.radians(slope_deg)

        # Geotechnical parameters (kPa, kN/m^3, degrees)
        gamma = 18.5
        gamma_w = 9.81
        z = 2.5
        c_eff = 4.5 if ("shale" in geo or "phyllite" in geo or "siwalik" in geo) else 8.0
        phi_deg = 29.0 if ("shale" in geo or "phyllite" in geo) else 33.0
        c_root = max(0.0, min(6.0, veg * 6.0))

        h_w = z * sat_ratio

        # Pseudo-static seismic coefficient k_h from IS 1893 zone or state belt
        seismic_zone = _opt_int(features, "is_1893_seismic_zone", 4)
        pga = {2: 0.10, 3: 0.16, 4: 0.24, 5: 0.36}.get(seismic_zone, 0.20)
        k_h = 0.5 * pga * 0.35  # Operational pseudo-static fraction

        cos_t = math.cos(theta)
        sin_t = math.sin(theta)
        normal_eff = max(0.0, (gamma * z - gamma_w * h_w)) * (cos_t ** 2)
        resisting = c_eff + c_root + normal_eff * math.tan(math.radians(phi_deg))
        driving = gamma * z * sin_t * cos_t + k_h * gamma * z * cos_t
        if driving <= 1e-9:
            fos = 5.0
        else:
            fos = round(min(5.0, max(0.15, resisting / driving)), 3)

    susceptibility_score = round(min(1.0, max(0.0, (slope_deg - 5.0) / 40.0)), 3)
    trigger_score = round(min(1.0, max(0.0, sat_ratio)), 3)
    phys_index = min(1.0, max(0.0, 1.0 - (fos / 1.5)))
    uncertainty = round(abs(phys_index - ml_idx), 4)

    return {
        "factor_of_safety": fos,
        "susceptibility_score": susceptibility_score,
        "trigger_score": trigger_score,
        "model_uncertainty": uncertainty,
    }


def predict_risk(features: Dict[str, Any]) -> Dict[str, Any]:
    """
    Executes uncalibrated hazard-index inference pipeline and computes SHAP feature attribution breakdown.
    """
    global _FLOOD_MODEL
    load_ml_assets()
    if _LANDSLIDE_MODEL is None or _PREPROCESSOR is None:
        raise RuntimeError("ML model or preprocessor not loaded.")

    df_in = prepare_feature_dataframe(features)
    X_proc = _PREPROCESSOR.transform(df_in)

    # Landslide prediction
    landslide_index = float(_LANDSLIDE_MODEL.predict_proba(X_proc)[0, 1])
    if not math.isfinite(landslide_index):
        raise ValueError(f"Landslide model returned non-finite hazard index: {landslide_index!r}")
    landslide_index = round(min(0.98, max(0.02, landslide_index)), 4)

    if landslide_index >= 0.80:
        risk_category = "Critical"
    elif landslide_index >= 0.60:
        risk_category = "High"
    elif landslide_index >= 0.35:
        risk_category = "Moderate"
    else:
        risk_category = "Low"

    # Flood prediction (lazy-loaded to save memory)
    flood_index = None
    if _FLOOD_MODEL is None:
        flood_path = MODELS_DIR / "flood_model.joblib"
        if flood_path.exists():
            try:
                _FLOOD_MODEL = joblib.load(flood_path)
                _limit_model_threads(_FLOOD_MODEL)
                gc.collect()
            except Exception:
                pass
    if _FLOOD_MODEL is not None:
        try:
            flood_index = float(_FLOOD_MODEL.predict_proba(X_proc)[0, 1])
            if not math.isfinite(flood_index):
                raise ValueError(f"Flood model returned non-finite hazard index: {flood_index!r}")
            flood_index = round(min(0.98, max(0.01, flood_index)), 4)
        except Exception as exc:
            print(f"Flood model inference failed: {exc}")
            flood_index = None
    flood_category = (None if flood_index is None else
                      ("Critical" if flood_index >= 0.80 else
                       ("High" if flood_index >= 0.60 else
                        ("Moderate" if flood_index >= 0.35 else "Low"))))

    # SHAP feature attributions
    shap_factors = {}
    top_factors_summary = {}

    explainer = _get_shap_explainer()
    if explainer is not None and _METADATA is not None:
        try:
            shap_values = explainer.shap_values(X_proc)
            if isinstance(shap_values, list):
                cls_arr = np.asarray(shap_values[1] if len(shap_values) > 1 else shap_values[0])
                shap_arr = cls_arr[0] if cls_arr.ndim >= 2 else cls_arr
            else:
                arr = np.asarray(shap_values)
                if arr.ndim == 3:
                    # Newer shap versions return (n_samples, n_features, n_classes)
                    cls_idx = 1 if arr.shape[2] > 1 else 0
                    shap_arr = arr[0, :, cls_idx]
                elif arr.ndim == 2:
                    shap_arr = arr[0]
                elif arr.ndim == 1:
                    shap_arr = arr
                else:
                    raise ValueError(f"Unexpected SHAP output shape: {arr.shape}")

            feat_names = _METADATA.get("transformed_feature_names", [])
            for f_name, s_val in zip(feat_names, shap_arr):
                val = float(s_val)
                if not math.isfinite(val):
                    continue
                # Clean up one-hot encoded naming for display
                clean_name = f_name.replace("cat__", "").replace("num__", "").replace("bool__", "")
                shap_factors[clean_name] = round(val, 4)

            # Sort top drivers by absolute attribution magnitude
            sorted_shap = sorted(shap_factors.items(), key=lambda x: abs(x[1]), reverse=True)
            top_factors_summary = {k: v for k, v in sorted_shap[:6]}
        except Exception as e:
            print(f"SHAP computation warning: {e}")

    # Calculate normalized key factor percentage bars matching UI specs
    # Key-factor bars are display normalisations of the inputs actually supplied.
    # A factor whose input is absent is None, not a default-derived number.
    def _bar(value, scale, floor=0, cap=100):
        if value is None:
            return None
        num = float(value)
        if not math.isfinite(num) or scale <= 0:
            return None
        return min(cap, max(floor, int((num / scale) * 100)))

    key_factors_pct = {
        "heavy_rainfall": _bar(features.get("rainfall_24h"), 150.0),
        "steep_slope": _bar(features.get("slope"), 48.0),
        "land_cover_change": _bar(features.get("bare_soil_pct"), 65.0),
        "historical_landslide": _bar(features.get("historical_landslides"), 10.0),
    }

    physics = compute_geotechnical_fos(features, landslide_index)

    return {
        "hazard_index": landslide_index,
        "risk_category": risk_category,
        "flood_index": flood_index,
        "flood_risk_category": flood_category,
        "factor_of_safety": physics["factor_of_safety"],
        "susceptibility_score": physics["susceptibility_score"],
        "trigger_score": physics["trigger_score"],
        "model_uncertainty": physics["model_uncertainty"],
        "key_risk_factors": key_factors_pct,
        "top_factors": top_factors_summary,
        "shap_values": shap_factors,
        "model_version": "LANDSAFE-XGBoost-v1.0",
        "calibration": "UNCALIBRATED",
        "index_note": (
            "Unitless hazard index on [0,1]. NOT a probability, likelihood or "
            "confidence. The model was trained on synthetic, formula-derived "
            "labels and has never been validated against observed landslide "
            "events. Superseded in M6."
        ),
        "training_data": "SYNTHETIC — see backend/ml/train_models.py",
        "confidence_note": "This hazard index has not been validated against observed landslides. Use IMD/NDMA guidance as the authoritative source.",
    }

def simulate_scenario(base_features: Dict[str, Any], sim_params: Dict[str, Any]) -> Dict[str, Any]:
    """
    Performs 'What-If' scenario simulation.
    Adjusts rainfall delta, slope, snowmelt rate, bare soil %, and re-evaluates risk.
    """
    base_eval = dict(base_features)
    base_r24 = _opt_float(base_features, "rainfall_24h", 0.0, finite_fallback=True)
    base_r7d = _opt_float(base_features, "rainfall_7d_cumulative", 0.0, finite_fallback=True)
    base_r1h = _opt_float(base_features, "rainfall_1h", 0.0, finite_fallback=True)
    base_eval["rainfall_24h"] = base_r24
    base_eval["rainfall_7d_cumulative"] = base_r7d
    base_eval["rainfall_1h"] = base_r1h
    if base_eval.get("rainfall_intensity") is None:
        base_eval["rainfall_intensity"] = base_r1h

    sim_features = dict(base_eval)

    # Apply rainfall delta
    rain_delta = _opt_float(sim_params, "rainfall_24h_delta", 0.0, finite_fallback=True)
    sim_features["rainfall_24h"] = max(0.0, base_r24 + rain_delta)
    sim_features["rainfall_7d_cumulative"] = max(0.0, base_r7d + rain_delta)
    sim_features["rainfall_1h"] = max(0.0, base_r1h + (rain_delta * 0.15))
    sim_features["rainfall_intensity"] = sim_features["rainfall_1h"]

    # Overrides
    if sim_params.get("slope_override") is not None:
        sim_features["slope"] = float(sim_params["slope_override"])
    if sim_params.get("snowmelt_rate_override") is not None:
        sim_features["snowmelt_rate"] = float(sim_params["snowmelt_rate_override"])
    if sim_params.get("bare_soil_pct_override") is not None:
        sim_features["bare_soil_pct"] = float(sim_params["bare_soil_pct_override"])
    if sim_params.get("farm_change_flag_override") is not None:
        sim_features["farm_change_flag"] = bool(sim_params["farm_change_flag_override"])

    original_res = predict_risk(base_eval)
    simulated_res = predict_risk(sim_features)

    delta_risk = round(simulated_res["hazard_index"] - original_res["hazard_index"], 4)

    return {
        "original_hazard_index": original_res["hazard_index"],
        "simulated_hazard_index": simulated_res["hazard_index"],
        "original_risk_category": original_res["risk_category"],
        "simulated_risk_category": simulated_res["risk_category"],
        "delta_index": delta_risk,
        "simulated_flood_index": simulated_res["flood_index"],
        "simulated_flood_category": simulated_res["flood_risk_category"],
        "simulated_key_factors": simulated_res["key_risk_factors"],
        "factor_changes": {
            "rainfall_24h": {"original": base_features.get("rainfall_24h"), "simulated": sim_features.get("rainfall_24h")},
            "slope": {"original": base_features.get("slope"), "simulated": sim_features.get("slope")},
            "snowmelt_rate": {"original": base_features.get("snowmelt_rate"), "simulated": sim_features.get("snowmelt_rate")},
            "bare_soil_pct": {"original": base_features.get("bare_soil_pct"), "simulated": sim_features.get("bare_soil_pct")},
        }
    }


def simulate_interactive(
    rainfall_intensity: float,
    soil_moisture: float,
    slope: float,
    earthquake_magnitude: float,
    vegetation_cover: float,
    duration: float,
    base_location: Dict[str, Any] = None
) -> Dict[str, Any]:
    """
    Evaluates a hypothetical what-if scenario across 6 multi-hazard sliders.
    Returns an uncalibrated unitless hazard index on [0, 1] (retained under the
    legacy 'probability' key for API contract compatibility) and term-level
    heuristic contributions.
    """
    # Geotechnical multi-hazard heuristic formulation
    slope_factor = min(1.0, max(0.0, (slope - 5.0) / 42.0))
    rain_load = min(1.0, (rainfall_intensity * ((duration / 24.0) ** 0.5)) / 260.0)
    soil_factor = min(1.0, max(0.0, (soil_moisture - 15.0) / 80.0))
    
    # Non-linear pore-water pressure & steep slope destabilization coupling
    pore_pressure_coupling = (soil_factor * rain_load * slope_factor) * 0.45
    seismic_factor = min(0.35, max(0.0, (earthquake_magnitude - 2.0) * 0.08)) if earthquake_magnitude >= 2.0 else 0.0
    veg_protection = (vegetation_cover / 100.0) * 0.22

    raw_hazard = (slope_factor * 0.32) + (rain_load * 0.30) + (soil_factor * 0.15) + pore_pressure_coupling + seismic_factor - veg_protection
    if not math.isfinite(raw_hazard):
        raise ValueError(f"Non-finite interactive simulation input produced {raw_hazard!r}")
    hazard_index = round(min(0.98, max(0.02, raw_hazard)), 3)

    if hazard_index >= 0.80:
        risk_level = "Critical"
    elif hazard_index >= 0.60:
        risk_level = "High"
    elif hazard_index >= 0.35:
        risk_level = "Moderate"
    else:
        risk_level = "Low"

    # Heuristic term contribution breakdown (legacy 'shap_values' key; not TreeSHAP)
    rain_contrib = round(rain_load * 0.30 + (pore_pressure_coupling * 0.5), 3)
    soil_contrib = round(soil_factor * 0.15 + (pore_pressure_coupling * 0.5), 3)
    slope_contrib = round(slope_factor * 0.32, 3)
    eq_contrib = round(seismic_factor, 3)
    veg_contrib = round(-veg_protection, 3)
    dur_contrib = round(min(0.12, (duration / 72.0) * 0.12), 3)

    shap_values = {
        "rainfall_intensity": rain_contrib,
        "soil_moisture": soil_contrib,
        "slope_angle": slope_contrib,
        "earthquake_magnitude": eq_contrib,
        "vegetation_cover": veg_contrib,
        "rainfall_duration": dur_contrib,
    }

    contributions = [
        {
            "factor": "Rainfall Intensity",
            "value": f"{rainfall_intensity} mm",
            "contribution": rain_contrib,
            "is_positive": rain_contrib > 0,
            "description": "Precipitation volume saturation"
        },
        {
            "factor": "Slope Angle",
            "value": f"{slope}°",
            "contribution": slope_contrib,
            "is_positive": slope_contrib > 0,
            "description": "Gravitational shear stress"
        },
        {
            "factor": "Soil Moisture",
            "value": f"{soil_moisture}%",
            "contribution": soil_contrib,
            "is_positive": soil_contrib > 0,
            "description": "Pore water hydrostatic pressure"
        },
        {
            "factor": "Vegetation Cover",
            "value": f"{vegetation_cover}%",
            "contribution": veg_contrib,
            "is_positive": False,
            "description": "Root cohesion & soil retention (Protective)"
        },
        {
            "factor": "Earthquake Magnitude",
            "value": f"{earthquake_magnitude} M",
            "contribution": eq_contrib,
            "is_positive": eq_contrib > 0,
            "description": "Ground acceleration trigger"
        },
        {
            "factor": "Rainfall Duration",
            "value": f"{duration} hrs",
            "contribution": dur_contrib,
            "is_positive": dur_contrib > 0,
            "description": "Cumulative infiltration exposure"
        }
    ]

    return {
        "probability": hazard_index,
        "hazard_index": hazard_index,
        "risk_level": risk_level,
        "risk_category": risk_level,
        "calibration": "UNCALIBRATED",
        "index_note": "Unitless heuristic hazard index on [0,1]. NOT a probability or validated forecast.",
        "shap_values": shap_values,
        "contributions": contributions
    }

def get_model_info():
    load_ml_assets()
    base = dict(_METADATA or {"model_name": "LANDSAFE-NER XGBoost"})
    base.update({
        "calibration": "UNCALIBRATED",
        "training_data": "SYNTHETIC — labels generated by formula, not observed events",
        "validated_against_observed_events": False,
        "output_units": "unitless hazard index on [0,1]",
        "supersedes": "M6 replaces this with either a retrain on real labelled "
                      "events (time-based splits, precision/recall by region) or "
                      "a susceptibility x trigger index.",
    })
    return base
