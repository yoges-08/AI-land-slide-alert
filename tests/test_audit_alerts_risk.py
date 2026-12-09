"""Regression tests for alerts, risk, freshness, and simulation audit fixes."""
from datetime import datetime, timedelta, timezone

import pytest

from backend.app.core import freshness
from backend.app.services import alert_service


def test_severity_rank_includes_severe_and_extreme_escalation():
    """SEVERE and EXTREME must rank above HIGH/WARNING and not be suppressed by ADVISORY."""
    alert_service.reset_alerts()
    try:
        a1 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory", "Moderate rain"
        )
        # SEVERE must escalate over ADVISORY (not be suppressed as rank 1 <= 2)
        a2 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "SEVERE", "Severe Alert", "Heavy rain"
        )
        assert a2["id"] != a1["id"]
        assert a2["severity"] == "SEVERE"

        # EXTREME must escalate over SEVERE
        a3 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "EXTREME", "Extreme Alert", "Extreme rain"
        )
        assert a3["id"] != a2["id"]
        assert a3["severity"] == "EXTREME"

        # ADVISORY must NOT escalate over active EXTREME
        a4 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory 2", "Should suppress"
        )
        assert a4["id"] == a3["id"]
        assert a4["severity"] == "EXTREME"
    finally:
        alert_service.reset_alerts()


def test_memory_alerts_merge_with_db_and_filter_expired():
    """Memory fallback alerts (e.g. Sector- sites id>=789) must merge with DB alerts and exclude expired/inactive ones."""
    alert_service.reset_alerts()
    try:
        # DB alert (district_id=266 exists in districts table)
        db_alert = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "High", "Gangtok High", "Heavy rain"
        )
        # Memory fallback alert (id=789 is a Sector site not in districts table)
        mem_alert = alert_service.create_alert(
            789, "Sector-1", "Sikkim", "Landslide", "High", "Sector-1 High", "Slope saturation"
        )
        assert mem_alert["severity"] == "HIGH"
        assert mem_alert["district"] == "Sector-1"
        assert mem_alert["id"] != db_alert["id"]

        recent = alert_service.get_recent_alerts(limit=10)
        ids = {a["id"] for a in recent}
        assert db_alert["id"] in ids
        assert mem_alert["id"] in ids

        # Inject an expired alert and an inactive alert directly into memory store
        expired_time = (datetime.now(timezone.utc) - timedelta(hours=1)).isoformat()
        with alert_service._LOCK:
            alert_service._ALERTS.append({
                "id": 999901,
                "location_id": 790,
                "location_name": "Sector-2",
                "state": "Sikkim",
                "district": "Sector-2",
                "hazard_type": "Landslide",
                "severity": "HIGH",
                "title": "Expired Alert",
                "message": "Old",
                "created_at": (datetime.now(timezone.utc) - timedelta(hours=13)).isoformat(),
                "expires_at": expired_time,
                "is_active": True,
                "is_read": False,
            })
            alert_service._ALERTS.append({
                "id": 999902,
                "location_id": 791,
                "location_name": "Sector-3",
                "state": "Sikkim",
                "district": "Sector-3",
                "hazard_type": "Landslide",
                "severity": "HIGH",
                "title": "Inactive Alert",
                "message": "Closed",
                "created_at": datetime.now(timezone.utc).isoformat(),
                "expires_at": (datetime.now(timezone.utc) + timedelta(hours=11)).isoformat(),
                "is_active": False,
                "is_read": False,
            })

        recent_after = alert_service.get_recent_alerts(limit=10)
        ids_after = {a["id"] for a in recent_after}
        assert 999901 not in ids_after
        assert 999902 not in ids_after
    finally:
        alert_service.reset_alerts()


def test_memory_alerts_dedupe_and_escalate_within_cooldown():
    """Memory fallback alerts must deduplicate same/lower severity and escalate higher severity."""
    alert_service.reset_alerts()
    try:
        a1 = alert_service.create_alert(
            789, "Sector-1", "Sikkim", "Landslide", "advisory", "Advisory", "Rain 65mm"
        )
        assert a1["severity"] == "ADVISORY"
        # Same/lower severity inside cooldown is deduplicated
        a2 = alert_service.create_alert(
            789, "Sector-1", "Sikkim", "Landslide", "LOW", "Low", "Rain 50mm"
        )
        assert a2["id"] == a1["id"]

        # Higher severity escalates and deactivates previous
        a3 = alert_service.create_alert(
            789, "Sector-1", "Sikkim", "Landslide", "CRITICAL", "Critical", "Rain 140mm"
        )
        assert a3["id"] != a1["id"]
        assert a3["severity"] == "CRITICAL"
        active = alert_service.get_recent_alerts(limit=10)
        assert len(active) == 1
        assert active[0]["id"] == a3["id"]
    finally:
        alert_service.reset_alerts()


def test_db_alert_after_cooldown_deactivates_superseded_active_alert():
    """Creating a new DB alert after cooldown expires must deactivate the prior unexpired alert."""
    from backend.app.core.database import SessionLocal
    from backend.app.models.db_models import Alert

    alert_service.reset_alerts()
    try:
        a1 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory 1", "Initial rain"
        )
        # Simulate 5 hours elapsed: cooldown expired, but alert itself has not expired yet
        now = datetime.now(timezone.utc)
        with SessionLocal() as db:
            row = db.query(Alert).filter(Alert.id == a1["id"]).first()
            row.cooldown_until = now - timedelta(hours=1)
            row.expires_at = now + timedelta(hours=7)
            db.commit()

        a2 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory 2", "Continued rain"
        )
        assert a2["id"] != a1["id"]
        active = alert_service.get_recent_alerts(limit=10)
        assert len(active) == 1
        assert active[0]["id"] == a2["id"]
    finally:
        alert_service.reset_alerts()


@pytest.mark.parametrize("bad_status", ["STALE", "OFFLINE", "NO_DATA"])
def test_evaluate_threshold_breach_refuses_stale_offline_nodata_weather(bad_status):
    """Stale/offline/no_data telemetry with cached rainfall must NOT trigger threshold alerts."""
    res_top = alert_service.evaluate_threshold_breach(
        {"id": 266, "name": "Gangtok", "state": "Sikkim"},
        {
            "status": bad_status,
            "source": "Open-Meteo",
            "observed": {"rainfall_24h": 150.0, "observed_at": "2026-12-01T00:00:00+00:00"},
        },
        {"hazard_index": 0.90},
    )
    assert res_top["evaluated"] is False
    assert res_top["breach"] is False

    res_nested = alert_service.evaluate_threshold_breach(
        {"id": 266, "name": "Gangtok", "state": "Sikkim"},
        {
            "data_status": {"status": bad_status},
            "observed": {"rainfall_24h_mm": 150.0, "observation_time": "2026-12-01T00:00:00+00:00"},
        },
        {"hazard_index": 0.90},
    )
    assert res_nested["evaluated"] is False
    assert res_nested["breach"] is False


def test_evaluate_threshold_breach_handles_none_risk_and_reconciled_keys():
    """risk_result=None must not crash, and reconciled rainfall_24h_mm/observation_time keys must work."""
    res_none = alert_service.evaluate_threshold_breach(
        {"name": "Gangtok"},
        {"status": "FRESH", "observed": {"rainfall_24h": 130.0}},
        None,
    )
    assert res_none["evaluated"] is False
    assert res_none["breach"] is False

    res_reconciled = alert_service.evaluate_threshold_breach(
        {"name": "Gangtok"},
        {
            "status": "FRESH",
            "source": "MOSDAC_INSAT3D_QPE",
            "observed": {"rainfall_24h_mm": 130.0, "observation_time": "2026-12-09T06:00:00+00:00"},
        },
        {"hazard_index": 0.85},
    )
    assert res_reconciled["evaluated"] is True
    assert res_reconciled["breach"] is True
    assert res_reconciled["alert_level"] == "CRITICAL"
    assert res_reconciled["inputs"]["observed_rainfall_24h_mm"] == 130.0
    assert res_reconciled["inputs"]["observed_at"] == "2026-12-09T06:00:00+00:00"

    res_zero = alert_service.evaluate_threshold_breach(
        {"name": "Gangtok"},
        {"status": "FRESH", "observed": {"rainfall_24h_mm": 0.0, "observation_time": "2026-12-09T06:00:00+00:00"}},
        {"hazard_index": 0.85},
    )
    assert res_zero["evaluated"] is True
    assert res_zero["breach"] is False

    res_nan = alert_service.evaluate_threshold_breach(
        {"name": "Gangtok"},
        {"status": "FRESH", "observed": {"rainfall_24h": float("nan")}},
        {"hazard_index": 0.85},
    )
    assert res_nan["evaluated"] is False
    assert res_nan["breach"] is False


def test_freshness_tier_handles_naive_now_and_open_meteo_alias():
    """freshness_tier must not crash when `now` is naive and must resolve 'Open-Meteo'."""
    obs_aware = datetime(2026, 9, 19, 11, 30, tzinfo=timezone.utc)
    now_naive = datetime(2026, 9, 19, 12, 0)
    assert freshness.freshness_tier("open_meteo", obs_aware, now=now_naive) == freshness.FRESH
    assert freshness.freshness_tier("Open-Meteo", obs_aware, now=now_naive) == freshness.FRESH

    # Unknown sources still yield NO_DATA
    assert freshness.freshness_tier("unknown_source", obs_aware, now=now_naive) == freshness.NO_DATA


def test_risk_route_withholds_score_on_offline_status_even_with_stale_observed(client, monkeypatch):
    """GET /api/risk/{id} must withhold risk if weather status is OFFLINE or NO_DATA."""
    async def mock_offline_with_observed(lat, lon):
        return {
            "status": "OFFLINE",
            "data_status": {"status": "OFFLINE", "source": "open_meteo"},
            "observed": {"rainfall_24h": 95.0, "rainfall_1h": 10.0, "rainfall_7d_cumulative": 150.0},
        }

    async def mock_sat(loc):
        return {"data_status": {"status": "NO_DATA"}, "status": "NO_DATA"}

    monkeypatch.setattr("backend.app.api.routes.fetch_live_weather", mock_offline_with_observed)
    monkeypatch.setattr("backend.app.api.routes.get_satellite_observation", mock_sat)

    res = client.get("/api/risk/1")
    assert res.status_code == 200
    body = res.json()
    assert body["hazard_index"] is None
    assert body["risk_category"] is None
    assert body["status"] == "NO_DATA"


def test_predict_and_simulation_reject_non_finite_inputs_with_422(client):
    """Non-finite floats (NaN/Inf) in /api/predict or /api/simulation must return 422, not 500."""
    import json
    from tests.test_contract_api import PREDICT_BODY

    bad_predict = dict(PREDICT_BODY)
    bad_predict["bare_soil_pct"] = float("nan")
    # Send raw JSON with NaN (Python json.dumps emits NaN, which FastAPI parses)
    r_pred = client.post(
        "/api/predict",
        content=json.dumps(bad_predict),
        headers={"Content-Type": "application/json"},
    )
    assert r_pred.status_code == 422

    r_sim = client.post(
        "/api/simulation",
        content=json.dumps({"location_id": 1, "rainfall_24h_delta": float("inf")}),
        headers={"Content-Type": "application/json"},
    )
    assert r_sim.status_code == 422





