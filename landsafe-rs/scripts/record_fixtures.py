"""Phase 1 API fixture recorder for LANDSAFE-NER.

Starts a real local Python uvicorn server (`backend.app.main:app`) on an ephemeral
localhost port with an isolated temporary copy of `landsafe.db`, verifies all GET
endpoints against `/openapi.json`, records real GET + non-mutating POST responses
into `landsafe-rs/tests/fixtures/*.json`, and emits `manifest.json`.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Dict, List, Optional

import httpx

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
FIXTURES_DIR = REPO_ROOT / "landsafe-rs" / "tests" / "fixtures"
DB_SOURCE = REPO_ROOT / "landsafe.db"

DOCS_PATHS = {"/openapi.json", "/docs", "/docs/oauth2-redirect", "/redoc"}
UNMASKED_PHONE_RE = re.compile(r"\+\d{1,3}[\s-]?\d{4,}[\s-]?\d{4,}")

SAMPLE_LOC_ID = 1          # Anantnag (tier 1, lat=33.7311, lon=75.1487)
SAMPLE_LAT = 33.7311
SAMPLE_LON = 75.1487
SAMPLE_SOURCE_ID = "OPEN_METEO"

PREDICT_PAYLOAD = {
    "latitude": SAMPLE_LAT,
    "longitude": SAMPLE_LON,
    "elevation": 1600.0,
    "slope": 28.5,
    "rainfall_1h": 12.0,
    "rainfall_24h": 85.0,
    "rainfall_7d_cumulative": 210.0,
    "rainfall_intensity": 12.0,
    "soil_type": "Clay Loam",
    "geology": "Sedimentary",
    "land_cover": "Dense Forest",
    "aspect": "N",
    "distance_road": 150.0,
    "distance_river": 400.0,
    "historical_landslides": 2,
    "snow_cover_pct": 0.0,
    "snowmelt_rate": 0.0,
    "bare_soil_pct": 20.0,
    "vegetation_index": 0.6,
    "farm_change_flag": False,
    "flood_extent_flag": False,
}

SIMULATION_PAYLOAD = {
    "location_id": SAMPLE_LOC_ID,
    "rainfall_24h_delta": 50.0,
    "slope_override": 32.0,
}

SIMULATE_PAYLOAD = {
    "location_id": SAMPLE_LOC_ID,
    "rainfall_intensity": 80.0,
    "soil_moisture": 50.0,
    "slope": 30.0,
    "earthquake_magnitude": 0.0,
    "vegetation_cover": 50.0,
    "duration": 24.0,
}

ASSISTANT_PAYLOAD = {
    "message": "What is the current landslide hazard status in Anantnag?",
    "current_location": {
        "id": SAMPLE_LOC_ID,
        "name": "Anantnag",
        "district": "Anantnag",
        "state": "Jammu and Kashmir",
    },
    "history": [],
}


def _find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


def _json_type(val: Any) -> str:
    if val is None:
        return "null"
    if isinstance(val, bool):
        return "boolean"
    if isinstance(val, int):
        return "integer"
    if isinstance(val, float):
        return "number"
    if isinstance(val, str):
        return "string"
    if isinstance(val, list):
        return "array"
    if isinstance(val, dict):
        return "object"
    return type(val).__name__


def _summarize_json_shape(data: Any) -> Dict[str, Any]:
    kind = _json_type(data)
    if isinstance(data, dict):
        return {
            "top_level_type": "object",
            "top_level_keys": {k: _json_type(v) for k, v in data.items()},
        }
    if isinstance(data, list):
        item_keys: Dict[str, str] = {}
        if data and isinstance(data[0], dict):
            item_keys = {k: _json_type(v) for k, v in data[0].items()}
        return {
            "top_level_type": "array",
            "item_count": len(data),
            "first_item_type": _json_type(data[0]) if data else None,
            "first_item_keys": item_keys,
        }
    return {"top_level_type": kind, "top_level_keys": {}}


def _assert_no_secrets(text: str, ephemeral_admin_key: str, context: str) -> None:
    if ephemeral_admin_key and ephemeral_admin_key in text:
        raise RuntimeError(f"Refusing to write ephemeral admin key into fixture {context}")
    if UNMASKED_PHONE_RE.search(text):
        raise RuntimeError(f"Refusing to write unmasked phone number into fixture {context}")


def _wait_for_health(base_url: str, proc: subprocess.Popen[str], timeout_s: float = 30.0) -> None:
    deadline = time.monotonic() + timeout_s
    last_err: Optional[str] = None
    while time.monotonic() < deadline:
        rc = proc.poll()
        if rc is not None:
            stdout, stderr = proc.communicate(timeout=5)
            raise RuntimeError(
                f"uvicorn exited prematurely with code {rc}.\n"
                f"--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
            )
        try:
            resp = httpx.get(f"{base_url}/health", timeout=2.0)
            if resp.status_code == 200:
                return
            last_err = f"HTTP {resp.status_code}: {resp.text}"
        except Exception as exc:
            last_err = str(exc)
        time.sleep(0.3)

    proc.terminate()
    stdout, stderr = proc.communicate(timeout=5)
    raise RuntimeError(
        f"Timed out waiting for /health after {timeout_s}s (last error: {last_err}).\n"
        f"--- STDOUT ---\n{stdout}\n--- STDERR ---\n{stderr}"
    )


def _record_sse(client: httpx.Client, url: str, timeout_s: float = 3.0) -> Dict[str, Any]:
    lines: List[str] = []
    event_name: Optional[str] = None
    parsed_data: Any = None
    headers_dict: Dict[str, str] = {}
    status_code = 0

    with client.stream("GET", url, timeout=timeout_s) as resp:
        status_code = resp.status_code
        headers_dict = dict(resp.headers)
        start = time.monotonic()
        for line in resp.iter_lines():
            lines.append(line)
            if line.startswith("event:"):
                event_name = line.split(":", 1)[1].strip()
            elif line.startswith("data:"):
                raw_data = line.split(":", 1)[1].strip()
                try:
                    parsed_data = json.loads(raw_data)
                except json.JSONDecodeError:
                    parsed_data = raw_data
            if line == "" and parsed_data is not None:
                break
            if (time.monotonic() - start) > timeout_s:
                break

    return {
        "status_code": status_code,
        "headers": headers_dict,
        "body": {
            "stream_type": "text/event-stream",
            "first_event_name": event_name,
            "first_event_data": parsed_data,
            "raw_sample_lines": lines,
        },
        "body_kind": "sse",
    }


def _record_pdf(client: httpx.Client, url: str) -> Dict[str, Any]:
    resp = client.get(url, timeout=25.0)
    raw_bytes = resp.content
    return {
        "status_code": resp.status_code,
        "headers": dict(resp.headers),
        "body": {
            "content_type": resp.headers.get("content-type"),
            "content_disposition": resp.headers.get("content-disposition"),
            "byte_length": len(raw_bytes),
            "pdf_header": raw_bytes[:8].decode("latin-1", errors="replace"),
            "has_eof": b"%%EOF" in raw_bytes[-64:],
            "sha256": hashlib.sha256(raw_bytes).hexdigest(),
        },
        "body_kind": "pdf",
    }


def main() -> int:
    FIXTURES_DIR.mkdir(parents=True, exist_ok=True)
    ephemeral_admin_key = secrets.token_urlsafe(24)
    port = _find_free_port()
    base_url = f"http://127.0.0.1:{port}"

    with tempfile.TemporaryDirectory(prefix="landsafe_fixtures_") as tmpdir:
        tmp_db = Path(tmpdir) / "landsafe_fixtures.db"
        if DB_SOURCE.exists():
            shutil.copy2(DB_SOURCE, tmp_db)

        env = os.environ.copy()
        env.update({
            "DATABASE_URL": f"sqlite:///{tmp_db.as_posix()}",
            "LANDSAFE_MODE": "production",
            "SCHEDULER_AUTOSTART": "false",
            "ENABLE_KEEP_ALIVE": "false",
            "NOTIFICATION_DEMO_MODE": "true",
            "ADMIN_API_KEY": ephemeral_admin_key,
            "LLM_PROVIDER": "fallback",
            "LLM_API_KEY": "",
            "TWILIO_ACCOUNT_SID": "",
            "TWILIO_AUTH_TOKEN": "",
            "TWILIO_PHONE_NUMBER": "",
            "OPEN_METEO_TIMEOUT_S": "8.0",
            "PYTHONUNBUFFERED": "1",
        })

        cmd = [
            sys.executable,
            "-m",
            "uvicorn",
            "backend.app.main:app",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--log-level",
            "warning",
        ]

        proc = subprocess.Popen(
            cmd,
            cwd=str(REPO_ROOT),
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

        try:
            _wait_for_health(base_url, proc, timeout_s=30.0)

            with httpx.Client(base_url=base_url, timeout=25.0) as client:
                openapi_resp = client.get("/openapi.json")
                openapi_resp.raise_for_status()
                openapi_spec = openapi_resp.json()

                openapi_get_paths = sorted(
                    path
                    for path, methods in openapi_spec.get("paths", {}).items()
                    if "get" in methods and path not in DOCS_PATHS
                )

                endpoints: List[Dict[str, Any]] = [
                    {"name": "root", "method": "GET", "template": "/", "path": "/"},
                    {"name": "health", "method": "GET", "template": "/health", "path": "/health"},
                    {"name": "api_locations", "method": "GET", "template": "/api/locations", "path": "/api/locations"},
                    {"name": "api_hierarchy", "method": "GET", "template": "/api/hierarchy", "path": "/api/hierarchy"},
                    {"name": "api_location_1", "method": "GET", "template": "/api/location/{loc_id}", "path": f"/api/location/{SAMPLE_LOC_ID}"},
                    {"name": "api_weather_district_1", "method": "GET", "template": "/api/weather/district/{district_id}", "path": f"/api/weather/district/{SAMPLE_LOC_ID}"},
                    {"name": "api_weather_asi_1", "method": "GET", "template": "/api/weather/asi/{district_id}", "path": f"/api/weather/asi/{SAMPLE_LOC_ID}"},
                    {"name": "api_weather_coords", "method": "GET", "template": "/api/weather/{lat}/{lon}", "path": f"/api/weather/{SAMPLE_LAT}/{SAMPLE_LON}"},
                    {"name": "api_risk_1", "method": "GET", "template": "/api/risk/{loc_id}", "path": f"/api/risk/{SAMPLE_LOC_ID}"},
                    {"name": "api_satellite_1", "method": "GET", "template": "/api/satellite/{loc_id}", "path": f"/api/satellite/{SAMPLE_LOC_ID}"},
                    {"name": "api_satellite_layers_info", "method": "GET", "template": "/api/satellite/layers/info", "path": "/api/satellite/layers/info"},
                    {"name": "api_alerts", "method": "GET", "template": "/api/alerts", "path": "/api/alerts"},
                    {"name": "api_events_stream", "method": "GET", "template": "/api/events/stream", "path": "/api/events/stream", "mode": "sse"},
                    {"name": "api_history_1", "method": "GET", "template": "/api/history/{loc_id}", "path": f"/api/history/{SAMPLE_LOC_ID}"},
                    {"name": "api_notifications_log", "method": "GET", "template": "/api/notifications/log", "path": "/api/notifications/log"},
                    {"name": "api_notifications_subscribers", "method": "GET", "template": "/api/notifications/subscribers", "path": "/api/notifications/subscribers", "admin": True},
                    {"name": "api_evacuation_1", "method": "GET", "template": "/api/evacuation/{district_id}", "path": f"/api/evacuation/{SAMPLE_LOC_ID}"},
                    {"name": "api_debug_memory", "method": "GET", "template": "/api/debug/memory", "path": "/api/debug/memory", "admin": True},
                    {"name": "api_model_info", "method": "GET", "template": "/api/model/info", "path": "/api/model/info"},
                    {"name": "api_export_report_1", "method": "GET", "template": "/api/export/report/{loc_id}", "path": f"/api/export/report/{SAMPLE_LOC_ID}"},
                    {"name": "api_export_report_1_pdf", "method": "GET", "template": "/api/export/report/{loc_id}/pdf", "path": f"/api/export/report/{SAMPLE_LOC_ID}/pdf", "mode": "pdf"},
                    {"name": "api_sources", "method": "GET", "template": "/api/sources", "path": "/api/sources"},
                    {"name": "api_sources_OPEN_METEO_health", "method": "GET", "template": "/api/sources/{source_id}/health", "path": f"/api/sources/{SAMPLE_SOURCE_ID}/health"},
                    # Non-mutating POST contracts
                    {"name": "post_api_predict", "method": "POST", "template": "/api/predict", "path": "/api/predict", "payload": PREDICT_PAYLOAD},
                    {"name": "post_api_predict_flood", "method": "POST", "template": "/api/predict/flood", "path": "/api/predict/flood", "payload": PREDICT_PAYLOAD},
                    {"name": "post_api_simulation", "method": "POST", "template": "/api/simulation", "path": "/api/simulation", "payload": SIMULATION_PAYLOAD},
                    {"name": "post_api_simulate", "method": "POST", "template": "/api/simulate", "path": "/api/simulate", "payload": SIMULATE_PAYLOAD},
                    {"name": "post_api_assistant_chat", "method": "POST", "template": "/api/assistant/chat", "path": "/api/assistant/chat", "payload": ASSISTANT_PAYLOAD},
                ]

                recorded_get_paths = sorted(ep["template"] for ep in endpoints if ep["method"] == "GET")
                missing_get_paths = sorted(set(openapi_get_paths) - set(recorded_get_paths))
                if missing_get_paths:
                    raise RuntimeError(f"GET endpoints in /openapi.json missing from recorder: {missing_get_paths}")

                manifest_entries: List[Dict[str, Any]] = []

                for ep in endpoints:
                    req_headers: Dict[str, str] = {}
                    if ep.get("admin"):
                        req_headers["X-API-Key"] = ephemeral_admin_key

                    mode = ep.get("mode", "json")
                    if mode == "sse":
                        rec = _record_sse(client, ep["path"], timeout_s=3.0)
                    elif mode == "pdf":
                        rec = _record_pdf(client, ep["path"])
                    elif ep["method"] == "GET":
                        resp = client.get(ep["path"], headers=req_headers)
                        rec = {
                            "status_code": resp.status_code,
                            "headers": dict(resp.headers),
                            "body": resp.json(),
                            "body_kind": "json",
                        }
                    else:
                        resp = client.post(ep["path"], json=ep["payload"], headers=req_headers)
                        rec = {
                            "status_code": resp.status_code,
                            "headers": dict(resp.headers),
                            "body": resp.json(),
                            "body_kind": "json",
                        }

                    fixture_filename = f"{ep['name']}.json"
                    fixture_path = FIXTURES_DIR / fixture_filename
                    serialized = json.dumps(rec["body"], indent=2, ensure_ascii=False)
                    _assert_no_secrets(serialized, ephemeral_admin_key, fixture_filename)
                    fixture_path.write_text(serialized + "\n", encoding="utf-8")

                    resp_headers = {k.lower(): v for k, v in rec["headers"].items()}
                    shape = _summarize_json_shape(rec["body"])

                    degraded_note = None
                    if rec["status_code"] != 200:
                        degraded_note = f"HTTP {rec['status_code']}"
                    elif isinstance(rec["body"], dict):
                        status_val = rec["body"].get("status")
                        if status_val in ("DEGRADED", "NO_DATA", "OFFLINE"):
                            degraded_note = f"body.status={status_val}"
                        elif isinstance(rec["body"].get("prediction"), dict) and rec["body"]["prediction"].get("status") in ("DEGRADED", "NO_DATA"):
                            degraded_note = f"prediction.status={rec['body']['prediction']['status']}"

                    manifest_entries.append({
                        "name": ep["name"],
                        "fixture_file": fixture_filename,
                        "method": ep["method"],
                        "template_path": ep["template"],
                        "request_path": ep["path"],
                        "admin_required": bool(ep.get("admin", False)),
                        "status_code": rec["status_code"],
                        "headers": {
                            "Content-Type": resp_headers.get("content-type"),
                            "X-LANDSAFE-Advisory": resp_headers.get("x-landsafe-advisory"),
                            "X-LANDSAFE-Mode": resp_headers.get("x-landsafe-mode"),
                            "X-LANDSAFE-Data-Mode": resp_headers.get("x-landsafe-data-mode"),
                        },
                        "body_kind": rec["body_kind"],
                        **shape,
                        "degraded_or_non_200": degraded_note,
                    })

                    print(f"Recorded {ep['method']:4s} {ep['path']:40s} -> {fixture_filename} (HTTP {rec['status_code']})")

                manifest = {
                    "generated_at": datetime.now(timezone.utc).isoformat(),
                    "sample_params": {
                        "loc_id": SAMPLE_LOC_ID,
                        "district_id": SAMPLE_LOC_ID,
                        "lat": SAMPLE_LAT,
                        "lon": SAMPLE_LON,
                        "source_id": SAMPLE_SOURCE_ID,
                    },
                    "openapi_get_paths": openapi_get_paths,
                    "recorded_get_paths": recorded_get_paths,
                    "missing_get_paths": missing_get_paths,
                    "total_fixtures": len(manifest_entries),
                    "get_fixtures": sum(1 for e in manifest_entries if e["method"] == "GET"),
                    "post_fixtures": sum(1 for e in manifest_entries if e["method"] == "POST"),
                    "endpoints": manifest_entries,
                }
                manifest_text = json.dumps(manifest, indent=2, ensure_ascii=False)
                _assert_no_secrets(manifest_text, ephemeral_admin_key, "manifest.json")
                (FIXTURES_DIR / "manifest.json").write_text(manifest_text + "\n", encoding="utf-8")
                print(f"\nSaved manifest.json with {len(manifest_entries)} fixtures.")

        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait(timeout=5)

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
