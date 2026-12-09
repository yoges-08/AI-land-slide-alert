"""Alert store, DB persistence, CAP deduplication/cooldown/escalation, and threshold evaluation."""
from __future__ import annotations

import itertools
import logging
import threading
import uuid
from datetime import datetime, timedelta, timezone
from typing import Any, Dict, List, Optional

from backend.app.core.config import ADVISORY_NOTICE
from backend.app.core.database import SessionLocal
from backend.app.core.freshness import utcnow
from backend.app.models.db_models import Alert, District

logger = logging.getLogger(__name__)

_ALERTS: List[Dict[str, Any]] = []
_ID_SEQ = itertools.count(1)
_LOCK = threading.Lock()

COOLDOWN_HOURS = 4
EXPIRY_HOURS = 12

SEVERITY_RANK = {
    "INFO": 1,
    "LOW": 1,
    "ADVISORY": 2,
    "WATCH": 2,
    "MODERATE": 2,
    "HIGH": 3,
    "WARNING": 3,
    "SEVERE": 4,
    "CRITICAL": 4,
    "EXTREME": 5,
}

WRITE_DISABLED_REASON = (
    "Alert creation requires authentication (X-API-Key or Bearer token) or is disabled in public mode."
)


def _ensure_utc(dt: Optional[datetime]) -> datetime:
    if dt is None:
        return utcnow()
    if dt.tzinfo is None:
        return dt.replace(tzinfo=timezone.utc)
    return dt.astimezone(timezone.utc)


def _db_row_to_dict(row: Alert, district_obj: Optional[District]) -> Dict[str, Any]:
    issued = _ensure_utc(row.issued_at)
    state_name = district_obj.state.name if (district_obj and district_obj.state) else "India"
    loc_name = district_obj.name if district_obj else f"District {row.district_id}"
    return {
        "id": row.id,
        "location_id": row.district_id,
        "location_name": loc_name,
        "state": state_name,
        "district": loc_name,
        "hazard_type": row.hazard_type,
        "severity": row.severity,
        "title": row.title,
        "message": row.message_en,
        "cap_identifier": row.cap_identifier,
        "created_at": issued.isoformat(),
        "expires_at": _ensure_utc(row.expires_at).isoformat() if row.expires_at else None,
        "is_active": bool(row.is_active),
        "is_read": False,
        "advisory": ADVISORY_NOTICE,
    }


def get_recent_alerts(limit: int = 10) -> List[Dict[str, Any]]:
    now = utcnow()
    db_alerts: List[Dict[str, Any]] = []
    try:
        with SessionLocal() as db:
            rows = (
                db.query(Alert)
                .filter(Alert.is_active == True, Alert.expires_at > now)
                .order_by(Alert.issued_at.desc())
                .limit(limit)
                .all()
            )
            for row in rows:
                dist = db.query(District).filter(District.id == row.district_id).first()
                db_alerts.append(_db_row_to_dict(row, dist))
    except Exception as exc:
        logger.debug("DB alert read fallback to memory: %s", exc)

    if db_alerts:
        return db_alerts[:limit]

    with _LOCK:
        return list(_ALERTS[:limit])


def create_alert(
    location_id: int,
    location_name: str,
    state: str,
    hazard_type: str,
    severity: str,
    title: str,
    message: str,
    inputs: Optional[Dict[str, Any]] = None,
) -> Dict[str, Any]:
    """Create and persist an alert with 4-hour cooldown deduplication & severity escalation."""
    now = utcnow()
    sev_upper = (severity or "WARNING").upper()
    cap_id = f"IN-LANDSAFE-{location_id}-{hazard_type.upper().replace(' ', '-')}-{int(now.timestamp())}-{uuid.uuid4().hex[:6]}"
    expires_at = now + timedelta(hours=EXPIRY_HOURS)
    cooldown_until = now + timedelta(hours=COOLDOWN_HOURS)

    try:
        with SessionLocal() as db:
            dist = db.query(District).filter(District.id == location_id).first()
            if dist is not None:
                # Deduplicate within cooldown unless severity escalates
                active_existing = (
                    db.query(Alert)
                    .filter(
                        Alert.district_id == location_id,
                        Alert.hazard_type == hazard_type,
                        Alert.is_active == True,
                        Alert.cooldown_until > now,
                    )
                    .order_by(Alert.issued_at.desc())
                    .first()
                )
                if active_existing:
                    existing_rank = SEVERITY_RANK.get((active_existing.severity or "").upper(), 1)
                    new_rank = SEVERITY_RANK.get(sev_upper, 1)
                    if new_rank <= existing_rank:
                        return _db_row_to_dict(active_existing, dist)
                    # Escalation: expire old alert and issue escalated alert
                    active_existing.is_active = False

                row = Alert(
                    district_id=location_id,
                    hazard_type=hazard_type,
                    severity=sev_upper,
                    title=title,
                    message_en=message,
                    cap_identifier=cap_id,
                    is_active=True,
                    issued_at=now,
                    expires_at=expires_at,
                    cooldown_until=cooldown_until,
                )
                db.add(row)
                db.commit()
                db.refresh(row)
                alert_dict = _db_row_to_dict(row, dist)
                alert_dict["inputs"] = inputs or {}
                return alert_dict
    except Exception as exc:
        logger.debug("DB alert write fallback to memory: %s", exc)

    alert = {
        "id": next(_ID_SEQ),
        "location_id": location_id,
        "location_name": location_name,
        "state": state,
        "hazard_type": hazard_type,
        "severity": severity,
        "title": title,
        "message": message,
        "cap_identifier": cap_id,
        "created_at": now.isoformat(),
        "expires_at": expires_at.isoformat(),
        "is_active": True,
        "is_read": False,
        "inputs": inputs or {},
        "advisory": ADVISORY_NOTICE,
    }
    with _LOCK:
        _ALERTS.insert(0, alert)
    return alert


def reset_alerts() -> None:
    """Clear active alerts from memory and database (used in tests)."""
    with _LOCK:
        _ALERTS.clear()
    try:
        with SessionLocal() as db:
            db.query(Alert).delete()
            db.commit()
    except Exception:
        pass


def evaluate_threshold_breach(
    location: dict,
    weather: dict,
    risk_result: dict,
    persist_alert: bool = False,
) -> Dict[str, Any]:
    """Evaluate documented thresholds against OBSERVED rainfall only."""
    observed = (weather or {}).get("observed") or {}
    rainfall_24h = observed.get("rainfall_24h")
    weather_status = (weather or {}).get("status")

    if rainfall_24h is None:
        return {
            "breach": False,
            "evaluated": False,
            "reason": "No observed 24 h rainfall available; thresholds not evaluated.",
            "weather_status": weather_status,
            "advisory": ADVISORY_NOTICE,
        }

    index = risk_result.get("hazard_index")
    if index is None:
        return {
            "breach": False,
            "evaluated": False,
            "reason": "No hazard index available for this location.",
            "weather_status": weather_status,
            "advisory": ADVISORY_NOTICE,
        }

    breach, level = False, None
    if index >= 0.80 and rainfall_24h >= 120:
        breach, level = True, "CRITICAL"
    elif index >= 0.70 and rainfall_24h >= 100:
        breach, level = True, "WARNING"
    elif index >= 0.40 and rainfall_24h >= 60:
        breach, level = True, "ADVISORY"

    message = (
        f"Observed 24 h rainfall {rainfall_24h} mm at {location.get('name')} "
        f"with hazard index {index}."
    ) if breach else None

    if breach and persist_alert and location.get("id"):
        create_alert(
            location_id=int(location["id"]),
            location_name=str(location.get("name", "District")),
            state=str(location.get("state", "India")),
            hazard_type="Landslide",
            severity=level or "WARNING",
            title=f"Landslide {level}: {location.get('name')}",
            message=message or "",
            inputs={
                "observed_rainfall_24h_mm": rainfall_24h,
                "hazard_index": index,
                "observed_at": observed.get("observed_at"),
            },
        )

    return {
        "breach": breach,
        "evaluated": True,
        "alert_level": level,
        "weather_status": weather_status,
        "inputs": {
            "observed_rainfall_24h_mm": rainfall_24h,
            "observed_at": observed.get("observed_at"),
            "rainfall_source": (weather or {}).get("source"),
            "hazard_index": index,
        },
        "message": message,
        "note": "Interim thresholds pending M6/M7. Not a calibrated warning.",
        "advisory": ADVISORY_NOTICE,
    }
