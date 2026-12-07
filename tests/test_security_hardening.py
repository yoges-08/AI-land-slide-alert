"""Security and reliability hardening: admin auth, phone validation, rate limits, DB subscribers."""
import pytest

ADMIN = {"X-API-Key": "test-admin-key"}


# --- admin-only endpoints --------------------------------------------------

@pytest.mark.parametrize("method,path", [
    ("get", "/api/notifications/subscribers"),
    ("get", "/api/debug/memory"),
    ("post", "/api/sources/anything/trigger"),
])
def test_admin_endpoints_reject_missing_key(client, method, path):
    assert getattr(client, method)(path).status_code == 401


@pytest.mark.parametrize("method,path", [
    ("get", "/api/notifications/subscribers"),
    ("get", "/api/debug/memory"),
    ("post", "/api/sources/anything/trigger"),
])
def test_admin_endpoints_reject_wrong_key(client, method, path):
    assert getattr(client, method)(path, headers={"X-API-Key": "wrong"}).status_code == 401


def test_admin_endpoints_closed_when_no_key_configured(client, monkeypatch):
    from backend.app.core.config import settings
    monkeypatch.setattr(settings, "ADMIN_API_KEY", "")
    r = client.get("/api/notifications/subscribers", headers=ADMIN)
    assert r.status_code == 503


def test_subscribers_listing_works_with_key(client):
    r = client.get("/api/notifications/subscribers", headers=ADMIN)
    assert r.status_code == 200
    assert "subscribers" in r.json()


# --- phone validation ------------------------------------------------------

@pytest.mark.parametrize("bad", ["abcdefgh", "12345678", "+1234567", "+91 12345"])
def test_subscribe_rejects_invalid_phone(client, bad):
    r = client.post("/api/notifications/subscribe", json={"phone_number": bad})
    assert r.status_code == 422


def test_subscribe_normalizes_to_e164_and_persists(client):
    r = client.post("/api/notifications/subscribe",
                    json={"phone_number": "98765 43211", "district": "Wayanad", "name": "Tester"})
    assert r.status_code == 200
    assert r.json()["subscriber"]["phone_number"] == "+919876543211"
    subs = client.get("/api/notifications/subscribers", headers=ADMIN).json()["subscribers"]
    assert any(s["phone_number"] == "+919876543211" for s in subs)


def test_subscribe_same_number_updates_not_duplicates(client):
    for district in ("Wayanad", "Chamoli"):
        r = client.post("/api/notifications/subscribe",
                        json={"phone_number": "+91 98765 43212", "district": district})
        assert r.status_code == 200
    subs = client.get("/api/notifications/subscribers", headers=ADMIN).json()["subscribers"]
    matches = [s for s in subs if s["phone_number"] == "+919876543212"]
    assert len(matches) == 1 and matches[0]["district"] == "Chamoli"


def test_unsubscribe_exact_match_only(client):
    client.post("/api/notifications/subscribe", json={"phone_number": "+91 98765 43213"})
    r = client.post("/api/notifications/unsubscribe", json={"phone_number": "+91 98765 43213"})
    assert r.status_code == 200 and r.json()["success"] is True
    subs = client.get("/api/notifications/subscribers", headers=ADMIN).json()["subscribers"]
    assert not any(s["phone_number"] == "+919876543213" for s in subs)
    r2 = client.post("/api/notifications/unsubscribe", json={"phone_number": "+91 98765 43299"})
    assert r2.json()["success"] is False


# --- privacy ---------------------------------------------------------------

def test_public_log_masks_phone_numbers(client):
    client.post("/api/notifications/test", json={"phone_number": "+91 98765 43214"})
    entries = client.get("/api/notifications/log").json()["notifications"]
    assert entries
    for e in entries:
        digits = "".join(ch for ch in e["phone_number"] if ch.isdigit())
        assert "*" in e["phone_number"]
        assert len(digits) <= 6  # only the country code and last 4 digits are visible


def test_test_alert_requires_admin_key_when_live_sms_enabled(client, monkeypatch):
    from backend.app.core.config import settings
    monkeypatch.setattr(settings, "NOTIFICATION_DEMO_MODE", False)
    monkeypatch.setattr(settings, "TWILIO_ACCOUNT_SID", "ACxxxxxxxx")
    monkeypatch.setattr(settings, "TWILIO_AUTH_TOKEN", "token")
    monkeypatch.setattr(settings, "TWILIO_PHONE_NUMBER", "+15550000000")
    r = client.post("/api/notifications/test", json={"phone_number": "+91 98765 43215"})
    assert r.status_code == 401


# --- rate limiting ---------------------------------------------------------

def test_subscribe_is_rate_limited(client):
    codes = [
        client.post("/api/notifications/subscribe", json={"phone_number": "+91 98765 43216"}).status_code
        for _ in range(7)
    ]
    assert codes[:5] == [200] * 5
    assert 429 in codes[5:]


# --- evacuation ------------------------------------------------------------

def test_evacuation_unknown_location_is_404(client):
    assert client.get("/api/evacuation/NoSuchPlaceXYZ").status_code == 404


# --- health ----------------------------------------------------------------

def test_health_reports_checks(client):
    body = client.get("/health").json()
    assert body["status"] == "healthy"
    assert body["checks"] == {"database": True, "model_loaded": True}


# --- Gemini key must not be placed in the URL -----------------------------

@pytest.mark.asyncio
async def test_gemini_key_sent_in_header_not_url(monkeypatch):
    import httpx
    from backend.app.core.config import settings
    from backend.app.services import assistant_service

    monkeypatch.setattr(settings, "LLM_API_KEY", "SECRET-KEY-123")
    seen = {}

    async def fake_post(self, url, **kwargs):
        seen["url"] = url
        seen["headers"] = kwargs.get("headers", {})
        return httpx.Response(500, request=httpx.Request("POST", url))

    monkeypatch.setattr(httpx.AsyncClient, "post", fake_post)
    await assistant_service.run_gemini_grounded_chat("hello")
    assert "SECRET-KEY-123" not in seen["url"]
    assert seen["headers"].get("x-goog-api-key") == "SECRET-KEY-123"
