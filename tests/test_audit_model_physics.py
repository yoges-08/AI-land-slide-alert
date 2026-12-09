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
