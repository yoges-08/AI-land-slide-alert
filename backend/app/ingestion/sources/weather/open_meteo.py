"""Open-Meteo Ingestion Source (Milestone 3 - Priority 3)

Ground numerical forecast model cross-check providing observed and forecast
meteorological parameters (temperature, relative humidity, wind speed, precipitation).
Adheres strictly to the <10,000 requests/day non-commercial rate limit budget.
"""
import asyncio
import logging
import os
from datetime import datetime, timezone
from typing import Any, Dict, List, Optional
import httpx
from sqlalchemy.orm import Session

from backend.app.core.config import settings
from backend.app.core.freshness import utcnow
from backend.app.ingestion.base import (
    BaseSource, IngestionError, RateLimitExceededError, SourceFetchError, SourceValidationError,
    parse_iso_utc,
)
from backend.app.services.weather_service import (
    IST, OPEN_METEO_URL, parse_open_meteo_response, _parse_iso,
)

logger = logging.getLogger(__name__)


class OpenMeteoSource(BaseSource):
    """Open-Meteo Ground Model Ingestor with token-bucket rate limiter."""

    source_id = "OPEN_METEO"
    name = "Open-Meteo Weather API (Ground-Model Cross-Check)"
    provider = "Open-Meteo"
    cadence_minutes = 60
    licence = "Non-Commercial / Free Tier (<10k calls/day)"
    api_endpoint = f"{settings.OPEN_METEO_BASE_URL}/forecast"
    max_retries = 2
    retry_backoff_base_s = 0.5

    async def fetch(self, **kwargs) -> Dict[str, Any]:
        """Fetch weather for coordinates with rate limiting."""
        simulated_payload = kwargs.get("simulated_payload")
        if simulated_payload is not None:
            return simulated_payload

        lat = kwargs.get("latitude")
        lon = kwargs.get("longitude")
        district_id = kwargs.get("district_id")

        if lat is None or lon is None:
            # Default to primary Tier-1 benchmark Gangtok (LGD district_id=266, not 1=Anantnag)
            lat = 27.3389
            lon = 88.6065
            if district_id is None:
                district_id = 266
        elif district_id is None:
            district_id = 266

        # Route all live calls through weather_service so cache, semaphore, rate limiter,
        # and 429 cooldown are never bypassed or amplified across retries.
        from backend.app.services.weather_service import fetch_live_weather
        live = await fetch_live_weather(lat, lon)
        if live.get("status") != "OFFLINE" and live.get("observed"):
            obs = live["observed"]
            return {
                "observation_time": obs.get("observed_at") or utcnow().isoformat(),
                "measurements": [{
                    "district_id": district_id,
                    "temperature_c": obs.get("temperature"),
                    "relative_humidity_pct": obs.get("humidity"),
                    "wind_speed_kmh": obs.get("wind_speed"),
                    "rainfall_1h_mm": obs.get("rainfall_1h"),
                    "rainfall_24h_mm": obs.get("rainfall_24h"),
                    "rainfall_7d_cumulative_mm": obs.get("rainfall_7d_cumulative"),
                    "quality_flag": live.get("data_status", {}).get("provenance", {}).get("quality_flag", "NOMINAL"),
                }],
            }

        reason = (live.get("data_status") or {}).get("reason") or "Open-Meteo unavailable"
        reason_lower = reason.lower()
        if any(tok in reason_lower for tok in ("429", "rate-limit", "rate limit", "cooldown", "budget")):
            raise RateLimitExceededError(reason)
        raise SourceFetchError(reason)

    def validate(self, raw_data: Any) -> bool:
        """Validate Open-Meteo payload structure."""
        super().validate(raw_data)
        if not isinstance(raw_data, dict):
            raise SourceValidationError("[OPEN_METEO] Payload must be a dictionary")
        if "current" not in raw_data and "hourly" not in raw_data and "measurements" not in raw_data:
            raise SourceValidationError("[OPEN_METEO] Missing 'current' or 'hourly' weather blocks")
        return True

    def normalize(self, raw_data: Any) -> List[Dict[str, Any]]:
        """Normalize Open-Meteo payload into weather observations and forecasts."""
        self.validate(raw_data)

        # If payload was already prepared as a batch list of measurements
        if "measurements" in raw_data:
            obs_time = parse_iso_utc(raw_data.get("observation_time") or utcnow(), self.source_id)
            records = []
            for item in raw_data["measurements"]:
                records.append({
                    "district_id": int(item["district_id"]),
                    "source_id": self.source_id,
                    "observation_time": obs_time,
                    "temperature_c": item.get("temperature_c"),
                    "relative_humidity_pct": item.get("relative_humidity_pct"),
                    "wind_speed_kmh": item.get("wind_speed_kmh"),
                    "rainfall_1h_mm": float(item["rainfall_1h_mm"]) if item.get("rainfall_1h_mm") is not None else None,
                    "rainfall_24h_mm": float(item["rainfall_24h_mm"]) if item.get("rainfall_24h_mm") is not None else None,
                    "rainfall_7d_cumulative_mm": float(item["rainfall_7d_cumulative_mm"]) if item.get("rainfall_7d_cumulative_mm") is not None else None,
                    "quality_flag": item.get("quality_flag", "NOMINAL"),
                    "is_forecast": False,
                })
            return records

        meta = raw_data.get("_meta", {})
        district_id = meta.get("district_id", 266)
        lat = meta.get("lat", raw_data.get("latitude", 0.0))
        lon = meta.get("lon", raw_data.get("longitude", 0.0))

        parsed = parse_open_meteo_response(raw_data, lat, lon)
        obs = parsed.get("observed") or {}
        forecast_block = parsed.get("forecast") or {}

        records = []
        if obs:
            obs_time = parse_iso_utc(obs.get("observed_at") or utcnow(), self.source_id)
            records.append({
                "district_id": int(district_id),
                "source_id": self.source_id,
                "observation_time": obs_time,
                "temperature_c": obs.get("temperature"),
                "relative_humidity_pct": obs.get("humidity"),
                "wind_speed_kmh": obs.get("wind_speed"),
                "rainfall_1h_mm": float(obs["rainfall_1h"]) if obs.get("rainfall_1h") is not None else None,
                "rainfall_24h_mm": float(obs["rainfall_24h"]) if obs.get("rainfall_24h") is not None else None,
                "rainfall_7d_cumulative_mm": float(obs["rainfall_7d_cumulative"]) if obs.get("rainfall_7d_cumulative") is not None else None,
                "quality_flag": parsed.get("data_status", {}).get("provenance", {}).get("quality_flag", "NOMINAL"),
                "is_forecast": False,
            })

        # Process future forecast days (daily_time strings are Asia/Kolkata local dates)
        forecast_days = forecast_block.get("days", [])
        for fday in forecast_days:
            fdate_str = fday.get("date")
            if not fdate_str:
                continue
            fdt = datetime.fromisoformat(fdate_str)
            if fdt.tzinfo is None:
                fdt = fdt.replace(tzinfo=IST)
            ftime = fdt.astimezone(timezone.utc)
            records.append({
                "district_id": int(district_id),
                "source_id": self.source_id,
                "observation_time": ftime,
                "temperature_c": fday.get("temp_max"),
                "relative_humidity_pct": None,
                "wind_speed_kmh": None,
                "rainfall_1h_mm": None,
                "rainfall_24h_mm": float(fday["rainfall_mm"]) if fday.get("rainfall_mm") is not None else None,
                "rainfall_7d_cumulative_mm": None,
                "quality_flag": "ESTIMATED",
                "is_forecast": True,
            })

        return records

    def store(self, records: List[Dict[str, Any]], db: Session) -> int:
        """Store normalized records into weather_observations table idempotently."""
        from backend.app.services.weather_reconciliation import WeatherReconciliationService
        return WeatherReconciliationService.store_observations(records, db)
