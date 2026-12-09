"""Regression tests verifying all audit bug fixes and new capabilities."""
import pytest
from datetime import datetime, timezone
from fastapi.testclient import TestClient

from backend.app.main import app
from backend.app.services import alert_service, notification_service
from backend.app.services.assistant_service import (
    generate_assistant_response,
    resolve_location,
    tool_get_district_asi,
)
from backend.app.ingestion.registry import source_registry
from backend.app.ingestion.sources.weather.open_meteo import OpenMeteoSource
from backend.app.services.weather_reconciliation import WeatherReconciliationService
from backend.app.core.database import SessionLocal
from backend.app.models.db_models import District


@pytest.fixture
def client():
    with TestClient(app) as c:
        yield c


def test_resolve_location_lgd_aliases():
    mumbai = resolve_location("Weather in Mumbai")
    assert "mumbai" in mumbai["name"].lower()

    sikkim = resolve_location("Landslide risk in East Sikkim")
    assert sikkim["name"] == "Gangtok"

    leh = resolve_location("Rain in Leh")
    assert leh["name"] == "Leh"


@pytest.mark.asyncio
async def test_assistant_no_fabrication_when_offline(no_network):
    res = await generate_assistant_response("What is the landslide risk in Gangtok?")
    assert "NO DATA" in res["reply"]
    assert "LOW HAZARD / PLAINS" not in res["reply"]
    assert "Open-Meteo Telemetry" not in res["sources"]


@pytest.mark.asyncio
async def test_assistant_compare_rainfall_routes_to_weather(no_network):
    res = await generate_assistant_response("Compare rainfall in Kerala vs Uttarakhand")
    assert "get_current_weather" in res["tools_used"]
    assert "rank_districts_by_risk" not in res["tools_used"]
    assert "Kerala" in res["reply"] and "Uttarakhand" in res["reply"]


@pytest.mark.asyncio
async def test_assistant_forecast_reads_rainfall_mm(monkeypatch):
    async def mock_weather(lat, lon):
        return {
            "status": "FRESH",
            "source": "Open-Meteo",
            "temperature": 21.0,
            "humidity": 82,
            "wind_speed": 10.0,
            "condition_text": "Moderate rain",
            "data_status": {"status": "FRESH"},
            "observed": {
                "rainfall_1h": 3.5,
                "rainfall_24h": 42.0,
                "rainfall_7d_cumulative": 120.0,
            },
            "forecast_5d": [
                {"day": "Today", "date": "2026-12-05", "condition": "Moderate rain", "temp_max": 22, "temp_min": 15, "rainfall_mm": 38.5},
                {"day": "Tomorrow", "date": "2026-12-06", "condition": "Heavy rain", "temp_max": 20, "temp_min": 14, "rainfall_mm": 64.2},
            ],
            "rainfall_trend_7d": [],
        }

    monkeypatch.setattr("backend.app.services.assistant_service.fetch_live_weather", mock_weather)
    res = await generate_assistant_response("Rain in Wayanad tomorrow?")
    assert "64.2 mm" in res["reply"]


def test_tool_district_asi_with_no_rainfall_returns_none():
    asi = tool_get_district_asi({"name": "UnknownTest", "state": "Test", "district": "UnknownTest"})
    assert asi["antecedent_saturation_index_mm"] is None
    assert "Unavailable" in asi["saturation_status"]


@pytest.mark.asyncio
async def test_open_meteo_source_cache_hit_and_gangtok_id(monkeypatch):
    async def mock_live(lat, lon):
        return {
            "status": "FRESH",
            "observed": {
                "observed_at": "2026-12-05T12:00:00+00:00",
                "temperature": 18.5,
                "humidity": 75,
                "wind_speed": 8.0,
                "rainfall_1h": 1.0,
                "rainfall_24h": 12.0,
                "rainfall_7d_cumulative": 35.0,
            },
            "data_status": {"provenance": {"quality_flag": "GOOD"}},
        }

    monkeypatch.setattr("backend.app.services.weather_service.fetch_live_weather", mock_live)
    src = OpenMeteoSource()
    raw = await src.fetch()
    records = src.normalize(raw)
    assert len(records) == 1
    assert records[0]["district_id"] == 266  # Gangtok, NOT 1 (Anantnag)
    assert records[0]["rainfall_24h_mm"] == 12.0


def test_predict_includes_fos_and_key_risk_factors(client):
    from tests.test_contract_api import PREDICT_BODY
    r = client.post("/api/predict", json=PREDICT_BODY)
    assert r.status_code == 200
    body = r.json()
    assert body["factor_of_safety"] is not None
    assert body["model_uncertainty"] is not None
    assert body["key_risk_factors"] is not None
    assert "heavy_rainfall" in body["key_risk_factors"]


def test_alert_db_persistence_dedup_and_escalation():
    alert_service.reset_alerts()
    a1 = alert_service.create_alert(266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory", "Rain 65mm")
    # Same/lower severity inside cooldown is deduplicated
    a2 = alert_service.create_alert(266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory 2", "Rain 70mm")
    assert a1["id"] == a2["id"]
    # Higher severity escalates
    a3 = alert_service.create_alert(266, "Gangtok", "Sikkim", "Landslide", "CRITICAL", "Critical Alert", "Rain 150mm")
    assert a3["id"] != a1["id"]
    active = alert_service.get_recent_alerts(limit=10)
    assert len(active) == 1
    assert active[0]["severity"] == "CRITICAL"
    alert_service.reset_alerts()


def test_notification_unsubscribe_endpoint(client):
    client.post("/api/notifications/subscribe", json={"phone_number": "9876500001", "district": "Gangtok", "name": "Test"})
    r = client.post("/api/notifications/unsubscribe", json={"phone_number": "9876500001"})
    assert r.status_code == 200
    assert r.json()["success"] is True


def test_pdf_export_and_evacuation_404(client, no_network):
    r_pdf = client.get("/api/export/report/266/pdf")
    assert r_pdf.status_code == 200
    assert r_pdf.headers["content-type"] == "application/pdf"
    assert r_pdf.content.startswith(b"%PDF-1.4")

    r_evac = client.get("/api/evacuation/999999")
    assert r_evac.status_code == 404


def test_satellite_registry_and_pending_verification():
    assert source_registry.get("COPERNICUS_S1_SAR") is not None
    assert source_registry.get("COPERNICUS_S2_OPTICAL") is not None
    assert source_registry.get("NASA_FIRMS") is not None
    assert source_registry.is_verified("COPERNICUS_DEM_GLO30") is False
    assert source_registry.is_verified("NASA_COOLR") is False


def test_reconciliation_lgd_code_asi_lookup():
    with SessionLocal() as db:
        dist = db.query(District).filter(District.id == 20, District.lgd_code.isnot(None)).first()
        if dist and dist.lgd_code != dist.id:
            res_by_id = WeatherReconciliationService.get_reconciled_district_weather(dist.id, db)
            res_by_lgd = WeatherReconciliationService.get_reconciled_district_weather(dist.lgd_code, db)
            assert res_by_id["antecedent_saturation_index"] == res_by_lgd["antecedent_saturation_index"]


def test_keep_alive_disabled_by_default_even_with_self_ping_url(monkeypatch):
    from backend.app import main as app_main
    from backend.app.core.config import settings

    called = []

    def fake_keep_alive(url):
        called.append(url)
        async def _noop():
            return None
        return _noop()

    monkeypatch.setattr(app_main, "_keep_alive", fake_keep_alive)
    monkeypatch.setattr(settings, "SELF_PING_URL", "https://example.onrender.com")
    monkeypatch.setattr(settings, "ENABLE_KEEP_ALIVE", False)

    with TestClient(app):
        assert called == []


@pytest.mark.parametrize(
    "raw_url,expected_url",
    [
        (
            "postgresql://user:pass@ep-cool-rain.us-east-2.aws.neon.tech/neondb?sslmode=require&channel_binding=require",
            "postgresql+psycopg2://user:pass@ep-cool-rain.us-east-2.aws.neon.tech/neondb?sslmode=require&channel_binding=require",
        ),
        (
            "postgres://user:pass@host:5432/landsafe?sslmode=require",
            "postgresql+psycopg2://user:pass@host:5432/landsafe?sslmode=require",
        ),
        (
            "  postgresql://user:pass@host:5432/landsafe?sslmode=require  ",
            "postgresql+psycopg2://user:pass@host:5432/landsafe?sslmode=require",
        ),
        (
            "postgresql+psycopg2://user:pass@host:5432/landsafe?sslmode=require",
            "postgresql+psycopg2://user:pass@host:5432/landsafe?sslmode=require",
        ),
        (
            "postgresql+asyncpg://user:pass@host:5432/landsafe",
            "postgresql+asyncpg://user:pass@host:5432/landsafe",
        ),
        (
            "sqlite:///./landsafe.db",
            "sqlite:///./landsafe.db",
        ),
    ],
)
def test_settings_normalizes_postgres_database_url(raw_url, expected_url):
    from backend.app.core.config import Settings

    cfg = Settings(_env_file=None, DATABASE_URL=raw_url)
    assert cfg.DATABASE_URL == expected_url


def test_settings_normalizes_database_url_from_env_for_sqlalchemy(monkeypatch):
    from sqlalchemy import create_engine
    from backend.app.core.config import Settings

    neon_url = "postgresql://user:pass@ep-cool-rain.us-east-2.aws.neon.tech/neondb?sslmode=require&channel_binding=require"
    monkeypatch.setenv("DATABASE_URL", neon_url)

    cfg = Settings(_env_file=None)
    assert cfg.DATABASE_URL == (
        "postgresql+psycopg2://user:pass@ep-cool-rain.us-east-2.aws.neon.tech/neondb"
        "?sslmode=require&channel_binding=require"
    )

    engine = create_engine(cfg.DATABASE_URL)
    try:
        assert engine.dialect.driver == "psycopg2"
    finally:
        engine.dispose()


def test_postgres_queries_do_not_emit_postgis_st_asewkb_by_default():
    import os
    import subprocess
    import sys

    env = os.environ.copy()
    env["DATABASE_URL"] = "postgresql://user:pass@host/db?sslmode=require&channel_binding=require"
    env.pop("ENABLE_POSTGIS", None)

    code = (
        "from sqlalchemy import select; "
        "from sqlalchemy.dialects import postgresql; "
        "from backend.app.core.config import settings; "
        "from backend.app.models.db_models import HAS_GEOALCHEMY, State, District, HazardEvent; "
        "assert settings.DATABASE_URL.startswith('postgresql+psycopg2://'); "
        "assert settings.ENABLE_POSTGIS is False; "
        "assert HAS_GEOALCHEMY is False; "
        "dialect = postgresql.dialect(); "
        "sqls = [str(select(m).compile(dialect=dialect)) for m in (State, District, HazardEvent)]; "
        "assert all('ST_AsEWKB' not in s for s in sqls), sqls"
    )
    proc = subprocess.run(
        [sys.executable, "-c", code],
        env=env,
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        check=False,
    )
    assert proc.returncode == 0, f"stderr: {proc.stderr}\nstdout: {proc.stdout}"


def test_alembic_upgrade_head_then_seed_database_on_fresh_sqlite(monkeypatch, tmp_path):
    from alembic import command
    from alembic.config import Config
    from sqlalchemy import create_engine
    from sqlalchemy.orm import sessionmaker

    from backend.app.core.config import settings
    from backend.app.models.db_models import DataSource, ModelVersion, SourceHealth, State
    from backend.app.services.db_seeder import seed_database

    db_path = tmp_path / "alembic_fresh.db"
    db_url = f"sqlite:///{db_path}"
    monkeypatch.setattr(settings, "DATABASE_URL", db_url)

    alembic_cfg = Config("alembic.ini")
    command.upgrade(alembic_cfg, "head")

    engine = create_engine(db_url, connect_args={"check_same_thread": False})
    Session = sessionmaker(autocommit=False, autoflush=False, bind=engine)
    try:
        with Session() as db:
            assert seed_database(db=db) is True
            assert db.query(ModelVersion).count() >= 2
            assert db.query(State).count() >= 1
            assert db.query(District).count() >= 1
            assert db.query(DataSource).count() >= 1
            assert db.query(SourceHealth).count() >= 1
    finally:
        engine.dispose()
        if db_path.exists():
            db_path.unlink()
