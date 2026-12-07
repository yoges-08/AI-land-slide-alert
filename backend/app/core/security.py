"""Operator-only endpoint protection.

Endpoints that expose personal data or trigger side effects require the
``X-API-Key`` header to match ``ADMIN_API_KEY``. If ``ADMIN_API_KEY`` is not
configured, those endpoints stay closed (HTTP 503) instead of open.
"""
import secrets
from typing import Optional

from fastapi import Header, HTTPException, status

from backend.app.core.config import settings


def is_admin_key(candidate: Optional[str]) -> bool:
    """True only when an admin key is configured and the candidate matches it."""
    key = settings.ADMIN_API_KEY
    if not key or not candidate:
        return False
    return secrets.compare_digest(candidate.encode("utf-8"), key.encode("utf-8"))


async def require_admin(x_api_key: Optional[str] = Header(default=None)) -> None:
    """FastAPI dependency: allow the request only with a valid admin key."""
    if not settings.ADMIN_API_KEY:
        raise HTTPException(
            status_code=status.HTTP_503_SERVICE_UNAVAILABLE,
            detail="Admin endpoints are disabled: ADMIN_API_KEY is not configured.",
        )
    if not is_admin_key(x_api_key):
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="Invalid or missing API key.",
        )
