"""Small in-process, per-client rate limiter (no extra dependency).

Usage on a route:  dependencies=[Depends(rate_limit("subscribe", 5, 3600))]
State lives in memory, so limits reset on restart and are per server process.
That is enough to stop casual abuse on a single free-tier instance.
"""
import time
from collections import defaultdict, deque
from typing import Deque, Dict, Tuple

from fastapi import HTTPException, Request, status

_HITS: Dict[Tuple[str, str], Deque[float]] = defaultdict(deque)
_MAX_BUCKETS: int = 1000


def _client_ip(request: Request) -> str:
    forwarded = request.headers.get("x-forwarded-for")
    if forwarded:
        return forwarded.split(",")[0].strip()
    return request.client.host if request.client else "unknown"


def _prune_stale_buckets(now: float, window_seconds: int) -> None:
    """Drop empty or expired client buckets so long-running instances stay bounded."""
    stale = [k for k, q in _HITS.items() if not q or (now - q[-1]) > window_seconds]
    for k in stale:
        _HITS.pop(k, None)


def rate_limit(bucket: str, max_calls: int, window_seconds: int):
    """Build a dependency allowing ``max_calls`` per ``window_seconds`` per client IP."""

    async def _dependency(request: Request) -> None:
        now = time.monotonic()
        if len(_HITS) > _MAX_BUCKETS:
            _prune_stale_buckets(now, window_seconds)
        hits = _HITS[(bucket, _client_ip(request))]
        while hits and now - hits[0] > window_seconds:
            hits.popleft()
        if len(hits) >= max_calls:
            retry_after = max(1, int(window_seconds - (now - hits[0])))
            raise HTTPException(
                status_code=status.HTTP_429_TOO_MANY_REQUESTS,
                detail="Too many requests. Please try again later.",
                headers={"Retry-After": str(retry_after)},
            )
        hits.append(now)

    return _dependency


def reset_rate_limits() -> None:
    """Clear all counters (used by tests)."""
    _HITS.clear()
