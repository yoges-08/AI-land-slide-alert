"""Regression tests for API, notification, report, assistant, and security audit fixes."""
import concurrent.futures
import pytest


# ---------------------------------------------------------------------------
# 1. Notification service & /notifications/* routes
# ---------------------------------------------------------------------------

def test_broadcast_critical_alert_exact_district_and_none_safety(monkeypatch):
    from backend.app.services import notification_service

    fake_subs = [
        {"phone_number": "+919800000001", "district": "Doda", "name": "A", "is_active": True},
        {"phone_number": "+919800000002", "district": "Una", "name": "B", "is_active": True},
        {"phone_number": "+919800000003", "district": "Vadodara", "name": "C", "is_active": True},
        {"phone_number": "+919800000004", "district": "all districts", "name": "D", "is_active": True},
        {"phone_number": "+919800000005", "district": None, "name": "E", "is_active": True},
    ]
    monkeypatch.setattr(notification_service, "get_subscribers", lambda: fake_subs)

    sent = []

    def fake_send(phone_number, district_name, risk_level, risk_score, recommended_action=None):
        sent.append((phone_number, district_name))
        return {"phone_number": phone_number, "district": district_name, "status": "DEMO_DELIVERED"}

    monkeypatch.setattr(notification_service, "send_sms_alert", fake_send)

    results = notification_service.broadcast_critical_alert("Vadodara", 85, "Critical")
    phones = {r["phone_number"] for r in results}

    # Exact district match + case-insensitive All Districts (incl. None fallback)
    assert "+919800000003" in phones
    assert "+919800000004" in phones
    assert "+919800000005" in phones
    # Substring collision must NOT match "Doda" in "Vadodara"
    assert "+919800000001" not in phones
    assert "+919800000002" not in phones

    # Verify "Una" does not collide with "Guna"
    sent.clear()
    results_guna = notification_service.broadcast_critical_alert("Guna", 80, "High")
    phones_guna = {r["phone_number"] for r in results_guna}
    assert "+919800000002" not in phones_guna


def test_notification_log_unique_ids_and_thread_safety():
    from backend.app.services import notification_service

    entries = [
        notification_service.send_sms_alert("+919876543210", "Gangtok", "High", 75)
        for _ in range(15)
    ]
    ids = [e["id"] for e in entries]
    assert len(ids) == len(set(ids)), f"Duplicate notification log IDs generated: {ids}"

    def worker(i: int):
        res = notification_service.send_sms_alert(f"+9198765432{i:02d}", "Gangtok", "High", 70)
        _ = notification_service.get_notification_log(limit=20, masked=True)
        return res["id"]

    with concurrent.futures.ThreadPoolExecutor(max_workers=6) as pool:
        concurrent_ids = list(pool.map(worker, range(24)))
    assert len(concurrent_ids) == len(set(concurrent_ids))


def test_sms_alert_uses_uncalibrated_index_not_percentage():
    from backend.app.services import notification_service

    entry = notification_service.send_sms_alert("+919876543210", "Gangtok", "High", 72)
    assert "(72%)" not in entry["message"]
    assert "72/100" in entry["message"]
    assert "uncalibrated" in entry["message"].lower()


def test_notifications_demo_mode_matches_is_demo_delivery(client, monkeypatch):
    from backend.app.core.config import settings

    monkeypatch.setattr(settings, "NOTIFICATION_DEMO_MODE", False)
    monkeypatch.setattr(settings, "TWILIO_ACCOUNT_SID", "AC_ONLY_SID_SET")
    monkeypatch.setattr(settings, "TWILIO_AUTH_TOKEN", "")
    monkeypatch.setattr(settings, "TWILIO_PHONE_NUMBER", "")

    r_log = client.get("/api/notifications/log")
    assert r_log.status_code == 200
    assert r_log.json()["demo_mode"] is True

    r_test = client.post("/api/notifications/test", json={"phone_number": "+919876543210", "district": "Gangtok"})
    assert r_test.status_code == 200
    assert r_test.json()["demo_mode"] is True


# ---------------------------------------------------------------------------
# 2. PDF Report service & /export/report/*
# ---------------------------------------------------------------------------

def _extract_pdf_tj_lines(pdf_bytes: bytes):
    import re
    text = pdf_bytes.decode("latin-1")
    raw_lines = re.findall(r"\(((?:\\.|[^()\\])*)\) Tj", text)
    return [
        ln.replace("\\(", "(").replace("\\)", ")").replace("\\\\", "\\")
        for ln in raw_lines
    ]


def test_generate_hazard_pdf_renders_na_and_no_data_not_literal_none(client, no_network):
    from backend.app.services.report_service import generate_hazard_pdf

    # Direct service test with explicit None fields (matching _build_report_payload when offline)
    report = {
        "title": "LANDSAFE-NER Hazard Assessment - Gangtok, Gangtok, Sikkim",
        "generated_at": "2026-12-09T00:00:00+00:00",
        "advisory_notice": "ADVISORY ONLY. IMD, NDMA and NCS are the official authorities.",
        "location_metadata": {
            "name": "Gangtok",
            "district": "Gangtok",
            "state": "Sikkim",
            "latitude": 27.33,
            "longitude": 88.61,
            "elevation": 1650.0,
            "slope": 0.0,  # valid zero must stay 0.0, not become '--'
            "coverage_tier": "FULL_HAZARD_MONITORING",
            "provenance": "CURATED_SEED",
            "terrain_provenance": "ESTIMATED",
        },
        "sources": {
            "weather": {"status": "OFFLINE"},
            "satellite": {"status": "NO_DATA"},
            "model": None,
        },
        "observed_weather": {
            "temperature": None,
            "humidity": None,
            "wind_speed": None,
            "rainfall_1h": None,
            "rainfall_24h": None,
            "rainfall_7d_cumulative": None,
        },
        "satellite_observations": {
            "vegetation_index": None,
            "bare_soil_pct": None,
            "snow_cover_pct": None,
            "flood_extent_flag": None,
        },
        "hazard_assessment": {
            "hazard_index": None,
            "risk_category": None,
            "flood_index": None,
            "factor_of_safety": None,
            "calibration": None,
        },
    }
    pdf_bytes = generate_hazard_pdf(report)
    tj_lines = _extract_pdf_tj_lines(pdf_bytes)
    joined = "\n".join(tj_lines)
    assert "None" not in joined, f"Literal 'None' rendered in PDF:\n{joined}"
    assert "Slope: 0.0 deg" in joined
    assert "Hazard Index:    NO_DATA" in joined
    assert "Temperature:     N/A C" in joined

    # Also verify live /api/export/report/266/pdf endpoint when offline
    r_pdf = client.get("/api/export/report/266/pdf")
    assert r_pdf.status_code == 200
    api_joined = "\n".join(_extract_pdf_tj_lines(r_pdf.content))
    assert "None" not in api_joined


def test_generate_hazard_pdf_replaces_em_dash_and_wraps_long_lines():
    from backend.app.services.report_service import generate_hazard_pdf

    report = {
        "title": "LANDSAFE-NER Hazard Assessment \u2014 Gangtok, Gangtok, Sikkim, India (Extended Title)",
        "generated_at": "2026-12-09T00:00:00+00:00",
        "advisory_notice": "ADVISORY ONLY. IMD, NDMA and NCS are the official authorities.",
        "location_metadata": {
            "name": "Gangtok",
            "district": "Gangtok",
            "state": "Sikkim",
            "latitude": 27.33,
            "longitude": 88.61,
            "elevation": 1650.0,
            "slope": 34.5,
            "coverage_tier": "FULL_HAZARD_MONITORING",
            "provenance": "CURATED_SEED",
            "terrain_provenance": "ESTIMATED / HEURISTIC \u2014 pending Copernicus GLO-30 DEM ingestion (see ARCHITECTURE.md)",
        },
        "sources": {"weather": {"status": "OFFLINE"}, "satellite": {"status": "NO_DATA"}, "model": "UNCALIBRATED"},
        "observed_weather": {},
        "satellite_observations": {},
        "hazard_assessment": {},
    }
    pdf_bytes = generate_hazard_pdf(report)
    tj_lines = _extract_pdf_tj_lines(pdf_bytes)
    joined = "\n".join(tj_lines)
    assert "?" not in joined, f"Em-dash replaced with '?' in PDF:\n{joined}"
    assert "Assessment - Gangtok" in joined
    assert "HEURISTIC - pending" in joined
    long_lines = [ln for ln in tj_lines if len(ln) > 84]
    assert not long_lines, f"Lines exceed page width (84 chars): {long_lines}"


# ---------------------------------------------------------------------------
# 3. Assistant service & /assistant/chat
# ---------------------------------------------------------------------------

@pytest.mark.asyncio
@pytest.mark.parametrize("query,expected_state", [
    ("Top 5 highest risk districts in Himachal Pradesh", "Himachal Pradesh"),
    ("Top 5 highest risk districts in Himachal", "Himachal Pradesh"),
    ("Top 5 highest risk districts in Arunachal", "Arunachal Pradesh"),
    ("Top 5 highest risk districts in Jammu and Kashmir", "Jammu and Kashmir"),
    ("Top 5 highest risk districts in Mizoram", "Mizoram"),
])
async def test_assistant_state_ranking_matches_full_state_names_and_all_states(query, expected_state):
    from backend.app.services.assistant_service import generate_assistant_response

    res = await generate_assistant_response(query)
    assert f"in **{expected_state}**" in res["reply"]
    # Must contain actual ranked rows (pipe table rows with rank numbers)
    assert "| 1 |" in res["reply"], f"Expected non-empty ranking table for {expected_state}, got:\n{res['reply']}"


@pytest.mark.asyncio
async def test_assistant_earthquake_handles_none_magnitude_and_depth(monkeypatch):
    from backend.app.services import assistant_service

    async def fake_eqs(min_magnitude: float = 2.5, limit: int = 5):
        return [{
            "place": "20 km NE of Kohima",
            "magnitude": None,
            "magnitude_type": "ml",
            "depth_km": None,
            "latitude": 25.67,
            "longitude": 94.11,
            "time_ist": "09 Dec 2026, 10:00 AM IST",
            "is_regional_trigger": True,
        }]

    monkeypatch.setattr(assistant_service, "tool_get_recent_earthquakes", fake_eqs)
    res = await assistant_service.generate_assistant_response("Any recent earthquake activity?")
    assert "Kohima" in res["reply"]
    assert "M?" in res["reply"] or "N/A" in res["reply"]


@pytest.mark.asyncio
async def test_assistant_missing_lat_lon_does_not_crash(no_network):
    from backend.app.services.assistant_service import generate_assistant_response

    for loc in (
        {"name": "UnknownSpot"},
        {"name": "UnknownSpot", "latitude": None, "longitude": None},
    ):
        res1 = await generate_assistant_response("What is the landslide risk here?", current_location=loc)
        assert "reply" in res1
        res2 = await generate_assistant_response("Compare rainfall here vs Gangtok", current_location=loc)
        assert "reply" in res2


@pytest.mark.asyncio
async def test_assistant_gemini_executes_tool_calls_and_no_fabricated_sources_when_offline(monkeypatch, no_network):
    import httpx
    from backend.app.core.config import settings
    from backend.app.services import assistant_service

    monkeypatch.setattr(settings, "LLM_PROVIDER", "gemini")
    monkeypatch.setattr(settings, "LLM_API_KEY", "fake-gemini-key")

    # Case A: Gemini requests a functionCall first, then answers with text
    call_count = {"n": 0}
    seen_payloads = []

    async def fake_post_tool_loop(self, url, **kwargs):
        call_count["n"] += 1
        seen_payloads.append(kwargs.get("json"))
        req = httpx.Request("POST", url)
        if call_count["n"] == 1:
            return httpx.Response(200, request=req, json={
                "candidates": [{
                    "content": {
                        "role": "model",
                        "parts": [{"functionCall": {"name": "get_safety_guidelines", "args": {"hazard_type": "landslide"}}}]
                    }
                }]
            })
        return httpx.Response(200, request=req, json={
            "candidates": [{
                "content": {
                    "role": "model",
                    "parts": [{"text": "Follow NDMA landslide safety protocols immediately."}]
                }
            }]
        })

    monkeypatch.setattr(httpx.AsyncClient, "post", fake_post_tool_loop)
    res_tool = await assistant_service.generate_assistant_response("What should I do during a landslide in Gangtok?")
    assert res_tool["reply"] == "Follow NDMA landslide safety protocols immediately."
    assert "get_safety_guidelines" in res_tool["tools_used"]
    assert call_count["n"] == 2
    # Must NOT fabricate live/offline sources when weather is offline and satellite/hazard are NO_DATA
    for bad_src in ("Open-Meteo Reconciled Live Feed", "XGBoost Hazard Model", "Copernicus Sentinel-2", "NASA FIRMS"):
        assert bad_src not in res_tool["sources"], f"Fabricated offline source {bad_src} in {res_tool['sources']}"


@pytest.mark.asyncio
async def test_assistant_llm_prefetches_multi_region_and_ranking_context(monkeypatch, no_network):
    import httpx
    from backend.app.core.config import settings
    from backend.app.services import assistant_service

    captured = []

    async def fake_post(self, url, **kwargs):
        captured.append(kwargs.get("json"))
        req = httpx.Request("POST", url)
        if "generativelanguage" in url:
            return httpx.Response(200, request=req, json={
                "candidates": [{"content": {"role": "model", "parts": [{"text": "Grounded LLM answer."}]}}]
            })
        return httpx.Response(200, request=req, json={
            "choices": [{"message": {"content": "Grounded OpenAI answer."}}]
        })

    monkeypatch.setattr(httpx.AsyncClient, "post", fake_post)

    # Gemini multi-region comparison: must pre-fetch telemetry for BOTH regions, not just one
    monkeypatch.setattr(settings, "LLM_PROVIDER", "gemini")
    monkeypatch.setattr(settings, "LLM_API_KEY", "fake-key")
    await assistant_service.generate_assistant_response("Compare rainfall in Kerala vs Uttarakhand")
    gemini_prompt = captured[-1]["contents"][-1]["parts"][0]["text"]
    assert gemini_prompt.count("WEATHER") >= 2 or gemini_prompt.count("TELEMETRY") >= 2, (
        f"Expected dual-region weather telemetry in Gemini prompt, got:\n{gemini_prompt}"
    )

    # OpenAI ranking query for Himachal Pradesh: must pre-fetch susceptibility ranking
    monkeypatch.setattr(settings, "LLM_PROVIDER", "openai")
    await assistant_service.generate_assistant_response("Top 5 highest risk districts in Himachal Pradesh")
    openai_prompt = captured[-1]["messages"][-1]["content"]
    assert "susceptibility_score" in openai_prompt, (
        f"Expected ranked district susceptibility context in OpenAI prompt, got:\n{openai_prompt}"
    )


# ---------------------------------------------------------------------------
# 4. Remaining routes, rate limiting, and schema validation
# ---------------------------------------------------------------------------

def test_history_sector_site_resolves_parent_district_observations_and_asi(client, no_network):
    from datetime import timedelta
    from backend.app.api.routes import get_all_cached_locations
    from backend.app.core.database import SessionLocal
    from backend.app.core.freshness import utcnow
    from backend.app.models.db_models import WeatherObservation

    # Find a Sector- site (id >= 789) whose parent district is in DB (e.g., North Sikkim -> Mangan id 268)
    locs = get_all_cached_locations()
    sector = next(l for l in locs if l["id"] >= 789 and l.get("district") == "North Sikkim")
    mangan = next(l for l in locs if l["id"] <= 788 and l["name"] == "Mangan")

    now = utcnow()
    with SessionLocal() as db:
        obs = WeatherObservation(
            district_id=mangan["id"],
            source_id="OPEN_METEO",
            observation_time=now - timedelta(days=1),
            is_forecast=False,
            rainfall_1h_mm=2.0,
            rainfall_24h_mm=40.0,
            temperature_c=14.0,
            quality_flag="GOOD",
        )
        db.add(obs)
        db.commit()
        obs_id = obs.id

    try:
        r = client.get(f"/api/history/{sector['id']}")
        assert r.status_code == 200
        body = r.json()
        assert body["location_id"] == sector["id"]
        assert len(body["db_observations"]) >= 1
        assert body["antecedent_saturation_index"] is not None
        assert body["antecedent_saturation_index"] > 0
    finally:
        with SessionLocal() as db:
            db.query(WeatherObservation).filter(WeatherObservation.id == obs_id).delete()
            db.commit()


def test_source_health_rejects_sql_like_wildcards(client):
    assert client.get("/api/sources/%/health").status_code == 404
    assert client.get("/api/sources/NASA-FIRMS/health").status_code == 404
    assert client.get("/api/sources/nasa_firms/health").status_code == 200


def test_rate_limit_does_not_evict_longer_window_buckets():
    import asyncio
    from starlette.requests import Request
    from fastapi import HTTPException
    from backend.app.core import rate_limit

    rate_limit.reset_rate_limits()
    try:
        dep_long = rate_limit.rate_limit("subscribe_test", max_calls=2, window_seconds=3600)
        dep_short = rate_limit.rate_limit("short_test", max_calls=5, window_seconds=60)

        def make_req(ip: str) -> Request:
            return Request({"type": "http", "headers": [], "client": (ip, 1234)})

        # Simulate clock via monkeypatching? Use direct _HITS inspection with past timestamp
        asyncio.run(dep_long(make_req("10.0.0.1")))
        # Age the hit to 120s ago (expired for 60s short window, still active for 3600s long window)
        rate_limit._HITS[("subscribe_test", "10.0.0.1")][0] -= 120.0

        # Trigger pruning by exceeding _MAX_BUCKETS with short-window entries
        for i in range(rate_limit._MAX_BUCKETS + 5):
            asyncio.run(dep_short(make_req(f"192.168.{i // 250}.{i % 250}")))

        # Long-window bucket for 10.0.0.1 must still count toward its 3600s limit!
        asyncio.run(dep_long(make_req("10.0.0.1")))
        with pytest.raises(HTTPException) as exc:
            asyncio.run(dep_long(make_req("10.0.0.1")))
        assert exc.value.status_code == 429
    finally:
        rate_limit.reset_rate_limits()


def test_assistant_chat_rejects_whitespace_only_message(client):
    r = client.post("/api/assistant/chat", json={"message": "   "})
    assert r.status_code == 422



