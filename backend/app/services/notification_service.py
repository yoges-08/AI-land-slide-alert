"""SMS & WhatsApp Notification Service for Multi-Hazard Early Warnings.

Supports both real Twilio SMS gateway delivery and offline/demo simulation mode.
Subscribers are stored in the database (``subscribers`` table). The log of recent
dispatched alerts is a small in-memory circular buffer.
"""
import itertools
import threading
import time
from datetime import datetime, timezone, timedelta
from typing import Dict, List, Optional, Any

from backend.app.core.config import settings
from backend.app.core.database import SessionLocal
from backend.app.models.db_models import Subscriber

# In-memory Circular Notification Log (Max 50 items)
_LOG_LOCK = threading.Lock()
_LOG_SEQ = itertools.count(1)
_NOTIFICATION_LOG: List[Dict[str, Any]] = [
    {
        "id": "notif-init-1",
        "phone_number": "+91 98765 43210",
        "district": "Wayanad",
        "risk_level": "Critical",
        "risk_score": 88,
        "status": "DEMO_DELIVERED",
        "message": "🚨 LANDSAFE-NER ALERT\nDistrict: Wayanad\nHazard Index: Critical (88/100, Uncalibrated)\nAction: Move to designated NDRF relief shelter\nTime: 14:30 IST\n⚠️ Advisory prediction. Follow NDMA/IMD.",
        "timestamp_ist": "14:30 IST (Demo)",
        "created_at": datetime.now(timezone.utc).isoformat()
    },
    {
        "id": "notif-init-2",
        "phone_number": "+91 94120 12345",
        "district": "Chamoli",
        "risk_level": "High",
        "risk_score": 72,
        "status": "DEMO_DELIVERED",
        "message": "🚨 LANDSAFE-NER ALERT\nDistrict: Chamoli\nHazard Index: High (72/100, Uncalibrated)\nAction: Avoid hillside roads and riverbanks\nTime: 12:15 IST\n⚠️ Advisory prediction. Follow NDMA/IMD.",
        "timestamp_ist": "12:15 IST (Demo)",
        "created_at": datetime.now(timezone.utc).isoformat()
    }
]

def _get_ist_time_str() -> str:
    utc_now = datetime.now(timezone.utc)
    ist_now = utc_now + timedelta(hours=5, minutes=30)
    return ist_now.strftime("%Y-%m-%d %H:%M:%S IST")


def is_demo_delivery() -> bool:
    """True when alerts are only simulated (demo flag set or Twilio not configured)."""
    return bool(
        settings.NOTIFICATION_DEMO_MODE
        or not settings.TWILIO_ACCOUNT_SID
        or not settings.TWILIO_AUTH_TOKEN
        or not settings.TWILIO_PHONE_NUMBER
    )


def mask_phone(phone: Optional[str]) -> str:
    """Hide all but the last 4 digits, e.g. '+91 ******3210'. Used for public responses."""
    if not phone:
        return ""
    digits = "".join(ch for ch in phone if ch.isdigit())
    if len(digits) <= 4:
        return "*" * len(digits)
    prefix = "+91 " if phone.strip().startswith("+91") else ""
    return f"{prefix}{'*' * (len(digits) - 4 - (2 if prefix else 0))}{digits[-4:]}"


def _subscriber_to_dict(sub: Subscriber) -> Dict[str, Any]:
    return {
        "phone_number": sub.phone_number,
        "district": sub.district,
        "name": sub.name,
        "subscribed_at": sub.subscribed_at.isoformat() if sub.subscribed_at else None,
        "is_active": bool(sub.is_active),
    }


def get_notification_log(limit: int = 50, masked: bool = False) -> List[Dict[str, Any]]:
    """Returns the most recent dispatched notifications (optionally with phone numbers masked)."""
    with _LOG_LOCK:
        entries = list(reversed(_NOTIFICATION_LOG))[:limit]
    if not masked:
        return entries
    return [{**e, "phone_number": mask_phone(e.get("phone_number"))} for e in entries]


def get_subscribers() -> List[Dict[str, Any]]:
    """Returns all active alert subscribers."""
    with SessionLocal() as db:
        rows = db.query(Subscriber).filter(Subscriber.is_active.is_(True)).order_by(Subscriber.id).all()
        return [_subscriber_to_dict(r) for r in rows]


def subscribe_phone(phone_number: str, district: Optional[str] = "All Districts", name: Optional[str] = "Citizen") -> Dict[str, Any]:
    """Registers (or re-activates) a phone number for hazard alerts.

    ``phone_number`` must already be normalised to E.164 (the API schema does this).
    """
    clean_phone = phone_number.strip()
    with SessionLocal() as db:
        existing = db.query(Subscriber).filter(Subscriber.phone_number == clean_phone).first()
        if existing:
            existing.district = district or "All Districts"
            existing.name = name or existing.name or "Citizen"
            existing.is_active = True
            db.commit()
            db.refresh(existing)
            return {"status": "updated", "subscriber": _subscriber_to_dict(existing)}

        new_sub = Subscriber(
            phone_number=clean_phone,
            district=district or "All Districts",
            name=name or "Citizen",
            is_active=True,
        )
        db.add(new_sub)
        db.commit()
        db.refresh(new_sub)
        return {"status": "subscribed", "subscriber": _subscriber_to_dict(new_sub)}


def unsubscribe_phone(phone_number: str) -> bool:
    """Deactivates a subscriber (exact match on the E.164 number). Returns True if found."""
    clean_phone = phone_number.strip()
    with SessionLocal() as db:
        sub = db.query(Subscriber).filter(Subscriber.phone_number == clean_phone).first()
        if not sub:
            return False
        sub.is_active = False
        db.commit()
        return True


def send_sms_alert(
    phone_number: str,
    district_name: str,
    risk_level: str,
    risk_score: int,
    recommended_action: Optional[str] = None
) -> Dict[str, Any]:
    """
    Sends or simulates an emergency SMS notification.
    """
    time_str = _get_ist_time_str()
    action = recommended_action or (
        "Evacuate to nearest shelter immediately" if risk_score >= 80 else
        "Avoid steep hillside roads and monitor local stream levels"
    )

    message_body = (
        f"🚨 LANDSAFE-NER ALERT\n"
        f"District: {district_name}\n"
        f"Hazard Index: {risk_level} ({risk_score}/100, Uncalibrated)\n"
        f"Action: {action}\n"
        f"Time: {time_str}\n"
        f"⚠️ This is an AI prediction. Follow official NDMA/IMD advisories."
    )

    log_entry = {
        "id": f"notif-{int(time.time() * 1000)}-{next(_LOG_SEQ)}",
        "phone_number": phone_number,
        "district": district_name,
        "risk_level": risk_level,
        "risk_score": risk_score,
        "message": message_body,
        "timestamp_ist": time_str,
        "created_at": datetime.now(timezone.utc).isoformat()
    }

    # If demo mode or Twilio credentials missing, operate in Demo Delivery Mode
    if is_demo_delivery():
        log_entry["status"] = "DEMO_DELIVERED"
        log_entry["gateway"] = "In-Memory Simulation (Demo Mode)"
        _append_to_log(log_entry)
        return log_entry

    # Real Twilio API delivery
    try:
        from twilio.rest import Client
        client = Client(settings.TWILIO_ACCOUNT_SID, settings.TWILIO_AUTH_TOKEN)
        msg = client.messages.create(
            body=message_body,
            from_=settings.TWILIO_PHONE_NUMBER,
            to=phone_number
        )
        log_entry["status"] = "SENT"
        log_entry["gateway_sid"] = msg.sid
        _append_to_log(log_entry)
        return log_entry
    except Exception as exc:
        log_entry["status"] = "FAILED"
        log_entry["error"] = str(exc)
        _append_to_log(log_entry)
        return log_entry


def send_test_alert(phone_number: str, district: Optional[str] = "Wayanad") -> Dict[str, Any]:
    """Dispatches a sample test alert to verify gateway/demo functioning."""
    return send_sms_alert(
        phone_number=phone_number,
        district_name=district or "Wayanad",
        risk_level="Critical",
        risk_score=85,
        recommended_action="TEST ALERT: Move to high ground if emergency is active."
    )


def broadcast_critical_alert(district_name: str, risk_score: int, risk_level: str = "Critical") -> List[Dict[str, Any]]:
    """Broadcasts alert to all registered subscribers for the district."""
    results = []
    target_dist = (district_name or "").strip().lower()
    for sub in get_subscribers():
        sub_dist = (sub.get("district") or "All Districts").strip().lower()
        if sub_dist == "all districts" or (target_dist and sub_dist == target_dist):
            res = send_sms_alert(
                phone_number=sub["phone_number"],
                district_name=district_name,
                risk_level=risk_level,
                risk_score=risk_score
            )
            results.append(res)
    return results


def _append_to_log(entry: Dict[str, Any]):
    with _LOG_LOCK:
        _NOTIFICATION_LOG.append(entry)
        if len(_NOTIFICATION_LOG) > 50:
            _NOTIFICATION_LOG.pop(0)
