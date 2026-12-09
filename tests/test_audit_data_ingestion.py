"""Audit regression tests for data, weather, satellite, and ingestion subsystems."""
from __future__ import annotations

import math
from datetime import datetime, timedelta, timezone

import pytest
from sqlalchemy import create_engine
from sqlalchemy.orm import sessionmaker

from backend.app.models.db_models import Base, DataSource, District, State, WeatherObservation
from backend.app.services.weather_reconciliation import WeatherReconciliationService


@pytest.fixture
def isolated_db():
    """In-memory SQLite session with clean schema for deterministic unit tests."""
    engine = create_engine("sqlite:///:memory:", connect_args={"check_same_thread": False})
    Base.metadata.create_all(bind=engine)
    Session = sessionmaker(autocommit=False, autoflush=False, bind=engine)
    db = Session()
    try:
        st = State(id=1, name="TestState", lgd_code=1)
        db.add(st)
        for src_id in ("MOSDAC_INSAT3D_QPE", "NASA_GPM_IMERG", "OPEN_METEO", "NASA_FIRMS", "COPERNICUS_S2_OPTICAL", "COPERNICUS_S1_SAR", "USGS_FDSN"):
            db.add(DataSource(id=src_id, name=src_id, provider="Test", cadence_minutes=30, licence="Open"))
        # Colliding IDs mirroring real LGD collisions (id=12 vs id=20 lgd_code=12; id=28 lgd_code=20)
        db.add(District(id=12, state_id=1, name="Poonch", lgd_code=8, latitude=33.77, longitude=74.09))
        db.add(District(id=20, state_id=1, name="Udhampur", lgd_code=12, latitude=32.92, longitude=75.14))
        db.add(District(id=28, state_id=1, name="Mandi", lgd_code=20, latitude=31.71, longitude=76.93))
        # Row with lgd_code=400 inserted before PK id=400
        db.add(District(id=300, state_id=1, name="CollideEarly", lgd_code=400, latitude=27.0, longitude=88.0))
        db.add(District(id=400, state_id=1, name="CollideTarget", lgd_code=401, latitude=27.1, longitude=88.1))
        # Non-colliding LGD code (> 788)
        db.add(District(id=500, state_id=1, name="NonColliding", lgd_code=9501, latitude=27.3, longitude=88.6))
        db.commit()
        yield db
    finally:
        db.close()
        engine.dispose()


def test_district_id_vs_lgd_collision_and_asi_alignment(isolated_db):
    """PK lookup must take precedence over colliding lgd_code, and ASI must share the resolver."""
    now = datetime.now(timezone.utc)
    yesterday = now - timedelta(days=1)

    # Seed distinct weather for id=12 (Poonch), id=20 (Udhampur, lgd=12), id=28 (Mandi, lgd=20)
    # Insert id=28 BEFORE id=20 or test reverse order: note id=12 < id=20 < id=28.
    WeatherReconciliationService.store_observations([
        {"district_id": 12, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": yesterday, "rainfall_24h_mm": 10.0, "is_forecast": False},
        {"district_id": 20, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": yesterday, "rainfall_24h_mm": 40.0, "is_forecast": False},
        {"district_id": 28, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": yesterday, "rainfall_24h_mm": 70.0, "is_forecast": False},
        {"district_id": 300, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": yesterday, "rainfall_24h_mm": 30.0, "is_forecast": False},
        {"district_id": 400, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": yesterday, "rainfall_24h_mm": 60.0, "is_forecast": False},
        {"district_id": 500, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": yesterday, "rainfall_24h_mm": 100.0, "is_forecast": False},
    ], isolated_db)

    # PK id=400 must win over earlier row with lgd_code=400 (id=300)
    reconciled_pk400 = WeatherReconciliationService.get_reconciled_district_weather(400, isolated_db)
    assert reconciled_pk400["observed"]["rainfall_24h_mm"] == 60.0

    # Non-colliding LGD code 9501 -> district 500: get_reconciled_district_weather and compute_district_asi must agree!
    reconciled_lgd = WeatherReconciliationService.get_reconciled_district_weather(9501, isolated_db)
    asi_lgd = WeatherReconciliationService.compute_district_asi(9501, isolated_db, ref_time=now)
    assert reconciled_lgd["observed"]["rainfall_24h_mm"] == 100.0
    assert reconciled_lgd["antecedent_saturation_index"] == 85.0
    assert asi_lgd == reconciled_lgd["antecedent_saturation_index"]

    # Explicit by_lgd=True must resolve colliding lgd_code=12 to Udhampur (id=20), whereas default resolves PK id=12 (Poonch)
    reconciled_pk12 = WeatherReconciliationService.get_reconciled_district_weather(12, isolated_db)
    assert reconciled_pk12["observed"]["rainfall_24h_mm"] == 10.0

    reconciled_lgd12 = WeatherReconciliationService.get_reconciled_district_weather(12, isolated_db, by_lgd=True)
    assert reconciled_lgd12["observed"]["rainfall_24h_mm"] == 40.0


def test_asi_respects_source_priority_and_skips_null_rainfall_rows(isolated_db):
    """ASI day-slot lookup must arbitrate by MOSDAC > GPM > Open-Meteo and ignore null rainfall_24h_mm rows."""
    ref_time = datetime(2026, 9, 20, 18, 0, 0, tzinfo=timezone.utc)
    day1_early = datetime(2026, 9, 19, 10, 0, 0, tzinfo=timezone.utc)
    day1_late = datetime(2026, 9, 19, 14, 0, 0, tzinfo=timezone.utc)
    day2_early = datetime(2026, 9, 18, 10, 0, 0, tzinfo=timezone.utc)
    day2_late = datetime(2026, 9, 18, 15, 0, 0, tzinfo=timezone.utc)

    WeatherReconciliationService.store_observations([
        # Day 1: MOSDAC (40.0) earlier, OPEN_METEO (10.0) newer -> MOSDAC must win
        {"district_id": 12, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": day1_early, "rainfall_24h_mm": 40.0, "is_forecast": False},
        {"district_id": 12, "source_id": "OPEN_METEO", "observation_time": day1_late, "rainfall_24h_mm": 10.0, "is_forecast": False},
        # Day 2: MOSDAC (20.0) earlier, OPEN_METEO (rainfall_24h_mm=None) newer -> must not drop day 2 to None
        {"district_id": 12, "source_id": "MOSDAC_INSAT3D_QPE", "observation_time": day2_early, "rainfall_24h_mm": 20.0, "is_forecast": False},
        {"district_id": 12, "source_id": "OPEN_METEO", "observation_time": day2_late, "rainfall_24h_mm": None, "temperature_c": 22.0, "is_forecast": False},
    ], isolated_db)

    expected_asi = round(40.0 * 0.85 + 20.0 * (0.85 ** 2), 2)  # 34.0 + 14.45 = 48.45
    asi = WeatherReconciliationService.compute_district_asi(12, isolated_db, ref_time=ref_time)
    assert asi == expected_asi


def test_store_observations_batch_dedup_utc_normalization_and_asi_update(isolated_db):
    """Same-batch duplicate slots (including IST vs UTC) must merge without IntegrityError and update ASI."""
    ist = timezone(timedelta(hours=5, minutes=30))
    t_utc = datetime(2026, 9, 20, 12, 0, 0, tzinfo=timezone.utc)
    t_ist_same_instant = datetime(2026, 9, 20, 17, 30, 0, tzinfo=ist)

    count = WeatherReconciliationService.store_observations([
        {
            "district_id": 12,
            "source_id": "OPEN_METEO",
            "observation_time": t_utc,
            "rainfall_24h_mm": 10.0,
            "antecedent_saturation_index": 12.5,
            "is_forecast": False,
        },
        {
            "district_id": 12,
            "source_id": "OPEN_METEO",
            "observation_time": t_ist_same_instant,
            "rainfall_24h_mm": 25.0,
            "antecedent_saturation_index": 19.0,
            "is_forecast": False,
        },
    ], isolated_db)
    assert count == 2

    rows = (
        isolated_db.query(WeatherObservation)
        .filter(
            WeatherObservation.district_id == 12,
            WeatherObservation.source_id == "OPEN_METEO",
        )
        .all()
    )
    assert len(rows) == 1
    assert rows[0].rainfall_24h_mm == 25.0
    assert rows[0].antecedent_saturation_index == 19.0

    # Subsequent upsert on existing DB row must also update antecedent_saturation_index
    WeatherReconciliationService.store_observations([
        {
            "district_id": 12,
            "source_id": "OPEN_METEO",
            "observation_time": datetime(2026, 9, 20, 12, 0, 0),  # naive UTC
            "rainfall_24h_mm": 30.0,
            "antecedent_saturation_index": 24.5,
            "is_forecast": False,
        },
    ], isolated_db)
    isolated_db.expire_all()
    rows_after = (
        isolated_db.query(WeatherObservation)
        .filter(
            WeatherObservation.district_id == 12,
            WeatherObservation.source_id == "OPEN_METEO",
        )
        .all()
    )
    assert len(rows_after) == 1
    assert rows_after[0].rainfall_24h_mm == 30.0
    assert rows_after[0].antecedent_saturation_index == 24.5


@pytest.mark.asyncio
async def test_base_source_run_cycle_rolls_back_on_commit_error(isolated_db):
    """If store() fails during db.commit(), run_cycle() must rollback before update_health()."""
    from backend.app.ingestion.base import BaseSource, RateLimitExceededError
    from backend.app.models.db_models import SourceHealth

    class BrokenCommitSource(BaseSource):
        source_id = "BROKEN_COMMIT_SRC"
        name = "Broken Commit Source"
        provider = "Test"
        cadence_minutes = 60
        licence = "Test"

        async def fetch(self, **kwargs):
            return [{"district_id": 999999}]

        def normalize(self, raw_data):
            return raw_data

        def store(self, records, db):
            # Trigger IntegrityError by inserting duplicate PK on DataSource
            db.add(DataSource(id="OPEN_METEO", name="dup", provider="dup", cadence_minutes=1, licence="x"))
            db.commit()
            return 1

    src = BrokenCommitSource()
    res = await src.run_cycle(db=isolated_db)
    assert res["success"] is False
    assert res["status"] == "OFFLINE"

    health = isolated_db.query(SourceHealth).filter(SourceHealth.source_id == "BROKEN_COMMIT_SRC").first()
    assert health is not None
    assert health.consecutive_failures == 1

    class RateLimitedFetchSource(BaseSource):
        source_id = "RATE_LIMITED_FETCH_SRC"
        name = "RL Source"
        provider = "Test"
        cadence_minutes = 60
        licence = "Test"
        max_retries = 3
        retry_backoff_base_s = 0.01

        def __init__(self):
            super().__init__()
            self.attempts = 0

        async def fetch(self, **kwargs):
            self.attempts += 1
            raise RateLimitExceededError("HTTP 429 cooldown")

        def normalize(self, raw_data):
            return []

    rl_src = RateLimitedFetchSource()
    rl_res = await rl_src.run_cycle(db=isolated_db)
    assert rl_src.attempts == 1
    assert rl_res["success"] is False
    assert rl_res["status"] == "RATE_LIMITED"


def test_rate_limiter_keys_match_source_ids():
    """get_rate_limiter() for NASA_GPM_IMERG and NASA_FIRMS must resolve to configured limiters, not defaults."""
    from backend.app.ingestion.rate_limiter import get_rate_limiter

    gpm_upper = get_rate_limiter("NASA_GPM_IMERG")
    gpm_alias = get_rate_limiter("gpm_imerg")
    assert gpm_upper is gpm_alias
    assert gpm_upper.daily_budget == 20000

    firms_upper = get_rate_limiter("NASA_FIRMS")
    firms_alias = get_rate_limiter("firms")
    assert firms_upper is firms_alias
    assert firms_upper.min_interval_s == pytest.approx(1.0)


def test_mosdac_and_gpm_preserve_zero_rainfall_and_reject_invalid_timestamps():
    """0.0 mm rainfall must not be dropped to None, and invalid timestamps must fail validation."""
    from backend.app.ingestion.base import SourceValidationError
    from backend.app.ingestion.sources.weather.mosdac_insat3d import MosdacInsat3dSource
    from backend.app.ingestion.sources.weather.nasa_gpm import NasaGpmSource

    mosdac = MosdacInsat3dSource()
    m_records = mosdac.normalize({
        "observation_time": "2026-09-20T12:00:00Z",
        "records": [{"district_id": 266, "rainfall_1h_mm": 0.0, "rainfall_24h_mm": 0.0}],
    })
    assert len(m_records) == 1
    assert m_records[0]["rainfall_1h_mm"] == 0.0
    assert m_records[0]["rainfall_24h_mm"] == 0.0

    with pytest.raises(SourceValidationError):
        mosdac.normalize({
            "observation_time": "not-a-timestamp",
            "records": [{"district_id": 266, "rainfall_1h_mm": 1.0}],
        })

    gpm = NasaGpmSource()
    g_records = gpm.normalize({
        "timestamp": "2026-09-20T12:00:00Z",
        "measurements": [{"district_id": 266, "precipitation_cal": 0.0, "precipitation_24h_mm": 0.0}],
    })
    assert len(g_records) == 1
    assert g_records[0]["rainfall_1h_mm"] == 0.0
    assert g_records[0]["rainfall_24h_mm"] == 0.0

    with pytest.raises(SourceValidationError):
        gpm.normalize({
            "timestamp": "invalid-date",
            "measurements": [{"district_id": 266, "precipitation_cal": 2.0}],
        })


@pytest.mark.asyncio
async def test_weather_service_429_http_date_no_semaphore_sleep_and_charges_limiter(monkeypatch):
    """429 with HTTP-date Retry-After must set cooldown without sleeping inside semaphore, and 200 must charge open_meteo limiter."""
    import asyncio
    import httpx
    from backend.app.ingestion.rate_limiter import get_rate_limiter
    from backend.app.services import weather_service as ws

    ws._WEATHER_CACHE.clear()
    limiter = get_rate_limiter("open_meteo")
    limiter.reset_usage()

    sleeps: list[float] = []
    real_sleep = asyncio.sleep

    async def spy_sleep(delay, *args, **kwargs):
        sleeps.append(delay)
        if delay > 1.0:
            return None
        return await real_sleep(0)

    monkeypatch.setattr(asyncio, "sleep", spy_sleep)
    monkeypatch.setattr(ws.settings, "OPEN_METEO_RETRIES", 2)

    calls = 0

    class DummyResp:
        def __init__(self, status_code, headers=None, payload=None):
            self.status_code = status_code
            self.headers = headers or {}
            self._payload = payload or {}

        def json(self):
            return self._payload

    async def fake_get(self, url, **kwargs):
        nonlocal calls
        calls += 1
        return DummyResp(429, headers={"Retry-After": "Wed, 21 Oct 2026 07:28:00 GMT"})

    monkeypatch.setattr(httpx.AsyncClient, "get", fake_get)

    res = await ws.fetch_live_weather(27.3389, 88.6065)
    assert res["status"] == "OFFLINE"
    assert calls == 1  # Must not retry after 429 or fail parsing HTTP-date
    assert all(d <= 1.0 for d in sleeps)  # Must not sleep Retry-After inside semaphore
    assert limiter.calls_today == 1

    # Second call within cooldown must short-circuit without HTTP call
    res2 = await ws.fetch_live_weather(27.3389, 88.6065)
    assert res2["status"] == "OFFLINE"
    assert "cooldown" in res2["data_status"]["reason"].lower()
    assert calls == 1

    # Numeric Retry-After=120 must also not sleep inside semaphore
    ws._WEATHER_CACHE.clear()

    async def fake_get_num_429(self, url, **kwargs):
        nonlocal calls
        calls += 1
        return DummyResp(429, headers={"Retry-After": "120"})

    monkeypatch.setattr(httpx.AsyncClient, "get", fake_get_num_429)
    res3 = await ws.fetch_live_weather(26.14, 91.73)
    assert res3["status"] == "OFFLINE"
    assert all(d <= 1.0 for d in sleeps)
    ws._WEATHER_CACHE.clear()


def test_parse_open_meteo_response_uses_ist_fallback_when_current_time_missing(monkeypatch):
    """When current.time is absent on a UTC host, fallback must use IST, not host-local datetime.now()."""
    from backend.app.services import weather_service as ws

    class UtcHostFakeDatetime(datetime):
        @classmethod
        def now(cls, tz=None):
            utc_now_dt = datetime(2026, 9, 20, 6, 30, 0, tzinfo=timezone.utc)
            if tz is None:
                return utc_now_dt.replace(tzinfo=None)  # Simulates UTC host clock
            return utc_now_dt.astimezone(tz)

    monkeypatch.setattr(ws, "datetime", UtcHostFakeDatetime)

    # Hourly IST timestamps: 00:00..12:00 on 2026-09-20; rain falls 07:00..12:00 IST (6h * 10mm = 60mm)
    times = [f"2026-09-20T{h:02d}:00" for h in range(13)]
    precip = [0.0 if h < 7 else 10.0 for h in range(13)]
    payload = {
        "current": {"temperature_2m": 22.0},  # deliberately omit 'time'
        "hourly": {"time": times, "precipitation": precip},
        "daily": {"time": ["2026-09-20"], "precipitation_sum": [60.0], "weather_code": [61], "temperature_2m_max": [24.0], "temperature_2m_min": [18.0]},
    }
    parsed = ws.parse_open_meteo_response(payload, 27.3389, 88.6065)
    assert parsed["observed"]["rainfall_24h"] == pytest.approx(60.0)


@pytest.mark.asyncio
async def test_open_meteo_source_respects_offline_cooldown_and_normalizes_district_and_ist_dates(monkeypatch):
    """OpenMeteoSource must not bypass fetch_live_weather 429/OFFLINE, must default district_id=266, and must convert IST daily forecast dates to UTC."""
    import httpx
    from backend.app.ingestion.base import RateLimitExceededError
    from backend.app.ingestion.sources.weather.open_meteo import OpenMeteoSource
    from backend.app.services import weather_service as ws

    async def mock_offline_429(lat, lon):
        return ws.unavailable(lat, lon, "HTTP 429 (Rate-limited, retry after 60s)")

    http_calls = 0

    async def fail_if_called(*args, **kwargs):
        nonlocal http_calls
        http_calls += 1
        raise AssertionError("OpenMeteoSource bypassed fetch_live_weather OFFLINE/429 cooldown")

    monkeypatch.setattr(ws, "fetch_live_weather", mock_offline_429)
    monkeypatch.setattr(httpx.AsyncClient, "get", fail_if_called)

    src = OpenMeteoSource()
    with pytest.raises(RateLimitExceededError):
        await src.fetch(latitude=27.3389, longitude=88.6065, district_id=266)
    assert http_calls == 0

    # Normalize raw Open-Meteo payload without _meta.district_id -> must default to 266 and convert IST date to UTC
    raw_payload = {
        "latitude": 27.3389,
        "longitude": 88.6065,
        "current": {
            "time": "2026-09-20T12:00",
            "temperature_2m": 20.0,
            "relative_humidity_2m": 80,
            "precipitation": 1.0,
            "weather_code": 61,
            "wind_speed_10m": 5.0,
        },
        "hourly": {"time": ["2026-09-20T12:00"], "precipitation": [1.0]},
        "daily": {
            "time": ["2026-09-20", "2026-09-21"],
            "precipitation_sum": [10.0, 25.0],
            "weather_code": [61, 63],
            "temperature_2m_max": [22.0, 23.0],
            "temperature_2m_min": [15.0, 16.0],
        },
    }
    records = src.normalize(raw_payload)
    assert records[0]["district_id"] == 266
    forecast_recs = [r for r in records if r["is_forecast"]]
    assert len(forecast_recs) == 1
    assert forecast_recs[0]["district_id"] == 266
    # 2026-09-21T00:00:00+05:30 == 2026-09-20T18:30:00+00:00
    assert forecast_recs[0]["observation_time"] == datetime(2026, 9, 20, 18, 30, 0, tzinfo=timezone.utc)


def test_usgs_null_depth_and_batch_duplicate_event_id(isolated_db):
    """USGS null depth must normalize to None without TypeError, and batch duplicate IDs must not raise IntegrityError."""
    from backend.app.ingestion.sources.seismic.usgs_earthquake import UsgsEarthquakeSource
    from backend.app.models.db_models import HazardEvent

    src = UsgsEarthquakeSource()
    long_id_prefix = "usgs_" + "x" * 55
    payload = {
        "features": [
            {
                "id": long_id_prefix + "_1",
                "properties": {"mag": 4.8, "place": "Sikkim", "time": 1726833600000},
                "geometry": {"coordinates": [88.6, 27.3, None]},
            },
            {
                "id": long_id_prefix + "_2",  # Collides after [:50] truncation in store()
                "properties": {"mag": 5.1, "place": "Sikkim", "time": 1726833700000},
                "geometry": {"coordinates": [88.6, 27.3, 12.4]},
            },
        ]
    }

    records = src.normalize(payload)
    assert len(records) == 2
    assert records[0]["depth_km"] is None
    assert records[1]["depth_km"] == 12.4

    stored = src.store(records, isolated_db)
    assert stored == 2
    evt = isolated_db.query(HazardEvent).filter(HazardEvent.id == long_id_prefix[:50]).first()
    assert evt is not None
    assert evt.magnitude == 5.1
    assert evt.depth_km == 12.4


def test_nasa_firms_source_preserves_fire_detected_and_rejects_bad_timestamp(isolated_db):
    """NasaFirmsSource.normalize() must preserve fire_detected, store cleanly, and reject invalid timestamps."""
    from backend.app.ingestion.base import SourceValidationError
    from backend.app.ingestion.sources.satellite.copernicus_sentinel import NasaFirmsSource
    from backend.app.models.db_models import SatelliteObservation

    src = NasaFirmsSource()
    records = src.normalize({
        "district_id": 266,
        "fire_detected": True,
        "observed_at": "2026-09-20T12:00:00Z",
    })
    assert len(records) == 1
    assert records[0]["fire_detected"] is True

    stored = src.store(records, isolated_db)
    assert stored == 1
    row = isolated_db.query(SatelliteObservation).filter(SatelliteObservation.source_id == "NASA_FIRMS").first()
    assert row is not None
    assert row.quality_flag == "FIRE_DETECTED"

    with pytest.raises(SourceValidationError):
        src.normalize({
            "district_id": 266,
            "fire_detected": False,
            "observed_at": "not-a-valid-timestamp",
        })


@pytest.mark.asyncio
async def test_satellite_service_guards_cdse_nan_and_preserves_zero_vh(monkeypatch):
    """CDSE NaN values must become None (JSON-safe) and vh_mean == 0.0 must not be dropped to None."""
    import json
    import httpx
    from backend.app.services import satellite_service as ss

    monkeypatch.setattr(ss.settings, "CDSE_CLIENT_ID", "cid")
    monkeypatch.setattr(ss.settings, "CDSE_CLIENT_SECRET", "csec")
    monkeypatch.setattr(ss, "_CDSE_TOKEN", "tok")
    monkeypatch.setattr(ss, "_CDSE_TOKEN_EXPIRY", 9999999999.0)

    class DummyResp:
        def __init__(self, status_code, payload):
            self.status_code = status_code
            self._payload = payload

        def json(self):
            return self._payload

    async def fake_s2_nan(self, url, **kwargs):
        return DummyResp(200, {
            "data": [{
                "interval": {"to": "2026-09-20T00:00:00Z"},
                "outputs": {
                    "default": {
                        "bands": {
                            "B0": {"stats": {"mean": float("nan")}},
                            "B1": {"stats": {"mean": 0.25}},
                        }
                    }
                },
            }]
        })

    monkeypatch.setattr(httpx.AsyncClient, "post", fake_s2_nan)
    s2 = await ss._fetch_sentinel2_indices(27.3, 88.6)
    assert s2 is not None
    assert s2["vegetation_index"] is None
    assert s2["bare_soil_pct"] == 25.0
    json.dumps(s2, allow_nan=False)

    async def fake_s1_zero_vh(self, url, **kwargs):
        return DummyResp(200, {
            "data": [{
                "interval": {"to": "2026-09-20T00:00:00Z"},
                "outputs": {
                    "default": {
                        "bands": {
                            "B0": {"stats": {"mean": -10.5}},
                            "B1": {"stats": {"mean": 0.0}},
                        }
                    }
                },
            }]
        })

    monkeypatch.setattr(httpx.AsyncClient, "post", fake_s1_zero_vh)
    s1 = await ss._fetch_sentinel1_sar(27.3, 88.6)
    assert s1 is not None
    assert s1["vh_backscatter_db"] == 0.0


@pytest.mark.asyncio
async def test_nasa_firms_fire_validates_csv_header_instead_of_error_text(monkeypatch):
    """HTTP 200 error text or HTML from FIRMS must return None, not False/True."""
    import httpx
    from backend.app.services import satellite_service as ss

    monkeypatch.setattr(ss.settings, "NASA_FIRMS_MAP_KEY", "test_key")

    class TextResp:
        def __init__(self, text):
            self.status_code = 200
            self.text = text

    responses = iter([
        TextResp("Invalid MAP_KEY."),
        TextResp("<html>\n<body>Service Unavailable</body>\n</html>"),
        TextResp("latitude,longitude,bright_ti4,acq_date\n"),
        TextResp("latitude,longitude,bright_ti4,acq_date\n27.3,88.6,330.1,2026-09-20\n"),
    ])

    async def fake_get(self, url, **kwargs):
        return next(responses)

    monkeypatch.setattr(httpx.AsyncClient, "get", fake_get)

    assert await ss._fetch_nasa_firms_fire(27.3, 88.6) is None  # 1-line error text
    assert await ss._fetch_nasa_firms_fire(27.3, 88.6) is None  # multi-line HTML error
    assert await ss._fetch_nasa_firms_fire(27.3, 88.6) is False  # header only
    assert await ss._fetch_nasa_firms_fire(27.3, 88.6) is True  # header + fire row


@pytest.mark.asyncio
async def test_bhoonidhi_token_handles_null_expires_in(monkeypatch):
    """_fetch_bhoonidhi_token must handle expires_in: null without raising TypeError."""
    import httpx
    from backend.app.services import satellite_service as ss

    monkeypatch.setattr(ss.settings, "BHOONIDHI_API_KEY", "")
    monkeypatch.setattr(ss.settings, "BHOONIDHI_USER_ID", "user")
    monkeypatch.setattr(ss.settings, "BHOONIDHI_PASSWORD", "pass")
    monkeypatch.setattr(ss, "_BHOONIDHI_TOKEN", None)
    monkeypatch.setattr(ss, "_BHOONIDHI_TOKEN_EXPIRY", 0.0)

    class DummyResp:
        status_code = 200

        def json(self):
            return {"access_token": "bhoonidhi_jwt", "expires_in": None}

    async def fake_post(self, url, **kwargs):
        return DummyResp()

    monkeypatch.setattr(httpx.AsyncClient, "post", fake_post)
    token = await ss._fetch_bhoonidhi_token()
    assert token == "bhoonidhi_jwt"
    assert ss._BHOONIDHI_TOKEN_EXPIRY > 0.0


@pytest.mark.asyncio
async def test_satellite_primary_source_not_mislabeled(monkeypatch):
    """FIRMS-only must not claim Copernicus, and Bhoonidhi-only must not claim Copernicus."""
    from backend.app.services import satellite_service as ss

    ss._SAT_CACHE.clear()

    async def none_async(*args, **kwargs):
        return None

    async def firms_only(*args, **kwargs):
        return False

    monkeypatch.setattr(ss, "_fetch_sentinel2_indices", none_async)
    monkeypatch.setattr(ss, "_fetch_sentinel1_sar", none_async)
    monkeypatch.setattr(ss, "_fetch_bhoonidhi_scenes", none_async)
    monkeypatch.setattr(ss, "_fetch_nasa_firms_fire", firms_only)

    res_firms = await ss.get_satellite_observation({"latitude": 27.31, "longitude": 88.61})
    assert "Copernicus" not in res_firms["source"]
    assert res_firms["source"] == "NASA FIRMS"

    ss._SAT_CACHE.clear()

    async def bhoonidhi_only(*args, **kwargs):
        return {
            "satellite": "Resourcesat-2A",
            "sensor": "LISS-4",
            "acquisition_date": datetime.now(timezone.utc).isoformat(),
        }

    monkeypatch.setattr(ss, "_fetch_bhoonidhi_scenes", bhoonidhi_only)
    monkeypatch.setattr(ss, "_fetch_nasa_firms_fire", none_async)

    res_bhoonidhi = await ss.get_satellite_observation({"latitude": 27.32, "longitude": 88.62})
    assert "Copernicus" not in res_bhoonidhi["source"]
    assert "ISRO Bhoonidhi" in res_bhoonidhi["source"]
    ss._SAT_CACHE.clear()


@pytest.mark.asyncio
async def test_satellite_observation_computes_freshness_tier_instead_of_hardcoding_fresh(monkeypatch):
    """A 45-day-old Sentinel-2 scene must be marked STALE via freshness_tier, not hardcoded FRESH."""
    from backend.app.services import satellite_service as ss

    ss._SAT_CACHE.clear()
    stale_time = (datetime.now(timezone.utc) - timedelta(days=45)).isoformat()

    async def none_async(*args, **kwargs):
        return None

    async def stale_s2(*args, **kwargs):
        return {
            "vegetation_index": 0.42,
            "bare_soil_pct": 12.0,
            "source": "Copernicus Sentinel-2 L2A",
            "observed_at": stale_time,
        }

    monkeypatch.setattr(ss, "_fetch_sentinel2_indices", stale_s2)
    monkeypatch.setattr(ss, "_fetch_sentinel1_sar", none_async)
    monkeypatch.setattr(ss, "_fetch_bhoonidhi_scenes", none_async)
    monkeypatch.setattr(ss, "_fetch_nasa_firms_fire", none_async)

    res = await ss.get_satellite_observation({"latitude": 27.33, "longitude": 88.63})
    assert res["status"] == "STALE"
    assert res["data_status"]["status"] == "STALE"
    ss._SAT_CACHE.clear()


@pytest.mark.asyncio
async def test_ingestion_scheduler_can_restart_after_shutdown():
    """Restarting IngestionScheduler after shutdown() must leave it running cleanly."""
    import asyncio
    from backend.app.ingestion.scheduler import IngestionScheduler

    sched = IngestionScheduler()
    sched.start(autoconfigure_jobs=False)
    assert sched.is_running is True
    sched.shutdown(wait=False)
    assert sched.is_running is False

    sched.start(autoconfigure_jobs=False)
    await asyncio.sleep(0.05)
    assert sched.is_running is True
    sched.shutdown(wait=False)
