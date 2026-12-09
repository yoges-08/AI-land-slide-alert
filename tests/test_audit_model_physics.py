"""Regression tests for ML model, geotechnical physics, and evacuation bugs."""
import math
import pytest

from backend.app.services import evacuation_service, ml_service


# ---------------------------------------------------------------------------
# Bug 1: 0.0 falsy `or default` overwrites valid zero observations
# ---------------------------------------------------------------------------


def test_prepare_feature_dataframe_preserves_explicit_zero_values():
    features = {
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
    }
    df = ml_service.prepare_feature_dataframe(features)
    row = df.iloc[0]
    assert row["distance_road"] == 0.0
    assert row["distance_river"] == 0.0
    assert row["bare_soil_pct"] == 0.0
    assert row["vegetation_index"] == 0.0
    assert row["latitude"] == 0.0
    assert row["longitude"] == 0.0
    assert row["rainfall_24h"] == 0.0
    assert row["slope"] == 0.0


def test_compute_geotechnical_fos_preserves_zero_slope():
    res = ml_service.compute_geotechnical_fos(
        {
            "slope": 0.0,
            "rainfall_24h": 120.0,
            "rainfall_7d_cumulative": 400.0,
            "vegetation_index": 0.0,
            "geology": "Phyllite & Schist",
        },
        ml_hazard_index=0.1,
    )
    assert res["susceptibility_score"] == 0.0
    assert res["factor_of_safety"] == 5.0


# ---------------------------------------------------------------------------
# Bug 2: FoS edge cases (slope <= 0, slope >= 90, div-by-zero, non-finite)
# ---------------------------------------------------------------------------


@pytest.mark.parametrize("vertical_slope", [90.0, 95.0])
def test_compute_geotechnical_fos_vertical_or_overhanging_slope_is_unstable(vertical_slope):
    res = ml_service.compute_geotechnical_fos(
        {
            "slope": vertical_slope,
            "rainfall_24h": 120.0,
            "rainfall_7d_cumulative": 400.0,
            "vegetation_index": 0.5,
            "geology": "Phyllite & Schist",
        },
        ml_hazard_index=0.9,
    )
    assert res["factor_of_safety"] == 0.15
    assert res["susceptibility_score"] == 1.0


def test_compute_geotechnical_fos_rejects_nan_inputs():
    with pytest.raises(ValueError):
        ml_service.compute_geotechnical_fos(
            {"slope": float("nan"), "rainfall_24h": 10.0},
            ml_hazard_index=0.5,
        )
    with pytest.raises(ValueError):
        ml_service.compute_geotechnical_fos(
            {"slope": 30.0, "rainfall_24h": 10.0},
            ml_hazard_index=float("nan"),
        )


# ---------------------------------------------------------------------------
# Bug 3: NaN model outputs masked as 0.02 Low risk & _bar(NaN) crash
# ---------------------------------------------------------------------------


def test_predict_risk_rejects_nan_landslide_model_output(monkeypatch):
    import numpy as np

    ml_service.load_ml_assets()

    class _NaNModel:
        def predict_proba(self, X):
            return np.array([[float("nan"), float("nan")]])

    monkeypatch.setattr(ml_service, "_LANDSLIDE_MODEL", _NaNModel())
    monkeypatch.setattr(ml_service, "_SHAP_EXPLAINER", None)
    with pytest.raises(ValueError, match="non-finite"):
        ml_service.predict_risk({"rainfall_24h": 100.0, "slope": 30.0, "elevation": 1000.0})


def test_predict_risk_sets_flood_index_none_when_flood_model_returns_nan(monkeypatch):
    import numpy as np

    ml_service.load_ml_assets()

    class _NaNFloodModel:
        def predict_proba(self, X):
            return np.array([[float("nan"), float("nan")]])

    monkeypatch.setattr(ml_service, "_FLOOD_MODEL", _NaNFloodModel())
    res = ml_service.predict_risk({"rainfall_24h": 100.0, "slope": 30.0, "elevation": 1000.0})
    assert res["flood_index"] is None
    assert res["flood_risk_category"] is None


def test_predict_risk_handles_nan_optional_feature_in_key_risk_factors():
    res = ml_service.predict_risk(
        {
            "rainfall_24h": 100.0,
            "slope": 30.0,
            "elevation": 1000.0,
            "bare_soil_pct": float("nan"),
        }
    )
    assert res["key_risk_factors"]["land_cover_change"] is None
    assert math.isfinite(res["hazard_index"])


def test_prepare_feature_dataframe_rejects_nan_mandatory_feature():
    with pytest.raises(ValueError, match="finite"):
        ml_service.prepare_feature_dataframe(
            {"rainfall_24h": float("nan"), "slope": 30.0, "elevation": 1000.0}
        )


# ---------------------------------------------------------------------------
# Bug 4: simulate_scenario None rainfall / delta crashes
# ---------------------------------------------------------------------------


def test_simulate_scenario_handles_none_rainfall_and_none_delta():
    base = {
        "slope": 32.0,
        "elevation": 1400.0,
        "rainfall_1h": None,
        "rainfall_24h": None,
        "rainfall_7d_cumulative": None,
    }
    res = ml_service.simulate_scenario(base, {"rainfall_24h_delta": 50.0})
    assert math.isfinite(res["original_hazard_index"])
    assert math.isfinite(res["simulated_hazard_index"])
    assert res["factor_changes"]["rainfall_24h"]["simulated"] == 50.0

    res_none_delta = ml_service.simulate_scenario(
        {"slope": 32.0, "elevation": 1400.0, "rainfall_24h": 20.0},
        {"rainfall_24h_delta": None},
    )
    assert res_none_delta["delta_index"] == 0.0
    assert res_none_delta["factor_changes"]["rainfall_24h"]["simulated"] == 20.0


# ---------------------------------------------------------------------------
# Bug 5: SHAP handling (3D/1D arrays, NaN attributions, stale cached explainer)
# ---------------------------------------------------------------------------


def test_predict_risk_handles_3d_1d_and_nan_shap_values(monkeypatch):
    import numpy as np

    ml_service.load_ml_assets()
    n_feats = len(ml_service._METADATA["transformed_feature_names"])

    class _Shap3D:
        _model = ml_service._LANDSLIDE_MODEL

        def shap_values(self, X):
            arr = np.zeros((1, n_feats, 2), dtype=float)
            arr[0, 0, 1] = 0.42
            arr[0, 1, 1] = float("nan")
            return arr

    monkeypatch.setattr(ml_service, "_SHAP_EXPLAINER", _Shap3D())
    res3d = ml_service.predict_risk({"rainfall_24h": 100.0, "slope": 30.0, "elevation": 1000.0})
    assert res3d["shap_values"]["rainfall_1h"] == 0.42
    assert "rainfall_24h" not in res3d["shap_values"]
    assert all(math.isfinite(v) for v in res3d["shap_values"].values())

    class _Shap1D:
        _model = ml_service._LANDSLIDE_MODEL

        def shap_values(self, X):
            arr = np.zeros(n_feats, dtype=float)
            arr[1] = 0.77
            return arr

    monkeypatch.setattr(ml_service, "_SHAP_EXPLAINER", _Shap1D())
    res1d = ml_service.predict_risk({"rainfall_24h": 100.0, "slope": 30.0, "elevation": 1000.0})
    assert res1d["shap_values"]["rainfall_24h"] == 0.77


# ---------------------------------------------------------------------------
# Bug 6: Uncalibrated hazard index wording in simulate_interactive & ml_service
# ---------------------------------------------------------------------------


def test_simulate_interactive_marks_output_uncalibrated_while_keeping_contract_keys():
    res = ml_service.simulate_interactive(
        rainfall_intensity=120.0,
        soil_moisture=75.0,
        slope=35.0,
        earthquake_magnitude=2.5,
        vegetation_cover=30.0,
        duration=24.0,
    )
    assert res["probability"] == res["hazard_index"]
    assert res["calibration"] == "UNCALIBRATED"
    assert "not a probability" in res["index_note"].lower()


# ---------------------------------------------------------------------------
# Bug 7: evacuation_service crashes when location["district"] / name / state is None
# ---------------------------------------------------------------------------


def test_plan_evacuation_route_handles_none_district_and_metadata():
    plan = evacuation_service.plan_evacuation_route(
        {
            "id": 999,
            "name": "Remote Ridge Sector",
            "district": None,
            "state": None,
            "latitude": 26.0,
            "longitude": 92.0,
        }
    )
    assert plan["location"]["district"] == "Remote Ridge Sector"
    assert plan["location"]["state"] == "India"
    assert plan["target_shelter"]["district"] == "Remote Ridge Sector"
    assert "none" not in plan["target_shelter"]["id"].lower()


# ---------------------------------------------------------------------------
# Bug 8: _haversine_distance_km math domain error near antipodal coordinates
# ---------------------------------------------------------------------------


def test_haversine_distance_km_antipodal_rounding_does_not_raise():
    dist = evacuation_service._haversine_distance_km(11.507, 22.981, -11.507, -157.019)
    assert dist == pytest.approx(20015.09, abs=0.5)


# ---------------------------------------------------------------------------
# Bug 9: hardcoded wrong local_shelters distances & ordering
# ---------------------------------------------------------------------------


def test_local_fallback_shelters_use_haversine_distances_and_sorted_order():
    orig_lat, orig_lon = 26.0, 92.0
    plan = evacuation_service.plan_evacuation_route(
        {
            "id": 998,
            "name": "Fallback Test Site",
            "district": "Fallback District",
            "state": "Assam",
            "latitude": orig_lat,
            "longitude": orig_lon,
        }
    )
    shelters = plan["available_shelters"]
    assert len(shelters) >= 3
    distances = [s["distance_km"] for s in shelters]
    assert distances == sorted(distances)
    for s in shelters:
        expected = evacuation_service._haversine_distance_km(orig_lat, orig_lon, s["lat"], s["lng"])
        assert s["distance_km"] == expected
        assert s["estimated_minutes"] == int(max(8, expected * 2.8))
    assert plan["target_shelter"]["distance_km"] == distances[0]
    assert plan["target_shelter"].get("verified") is False








