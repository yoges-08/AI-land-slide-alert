"""Copernicus Sentinel-1/2 and NASA FIRMS BaseSource Ingestors (Milestone 4)."""
from datetime import datetime, timezone
import logging
from typing import Any, Dict, List
from sqlalchemy.orm import Session

from backend.app.core.config import settings
from backend.app.core.freshness import utcnow
from backend.app.ingestion.base import BaseSource, SourceFetchError, SourceValidationError, parse_iso_utc
from backend.app.services.satellite_service import (
    _fetch_nasa_firms_fire,
    _fetch_sentinel1_sar,
    _fetch_sentinel2_indices,
)

logger = logging.getLogger(__name__)


def _parse_dt(val: Any, source_id: str = "SATELLITE") -> datetime:
    if val is None or (isinstance(val, str) and not val.strip()):
        return utcnow()
    return parse_iso_utc(val, source_id)


class CopernicusSentinel2Source(BaseSource):
    """Sentinel-2 L2A NDVI & Bare Soil Exposure Ingestor."""

    source_id = "COPERNICUS_S2_OPTICAL"
    name = "Sentinel-2 MultiSpectral Instrument (NDVI & Bare Soil Exposure)"
    provider = "European Space Agency (ESA) / Copernicus CDSE"
    cadence_minutes = 7200
    licence = "Copernicus Open Access Policy"
    api_endpoint = "https://sh.dataspace.copernicus.eu/api/v1/statistics"
    pass_based = True
    max_retries = 2

    async def fetch(self, **kwargs) -> Dict[str, Any]:
        if kwargs.get("simulated_payload") is not None:
            return kwargs["simulated_payload"]
        if not settings.CDSE_CLIENT_ID or not settings.CDSE_CLIENT_SECRET:
            raise SourceFetchError("CDSE credentials not configured.")
        lat = float(kwargs.get("latitude", 27.3389))
        lon = float(kwargs.get("longitude", 88.6065))
        district_id = int(kwargs.get("district_id", 266))
        res = await _fetch_sentinel2_indices(lat, lon)
        if not res:
            raise SourceFetchError("Copernicus Sentinel-2 returned no statistical interval.")
        res["_district_id"] = district_id
        return res

    def validate(self, raw_data: Any) -> bool:
        super().validate(raw_data)
        if not isinstance(raw_data, dict):
            raise SourceValidationError("[COPERNICUS_S2_OPTICAL] Invalid payload")
        return True

    def normalize(self, raw_data: Any) -> List[Dict[str, Any]]:
        self.validate(raw_data)
        return [{
            "district_id": int(raw_data.get("_district_id", 266)),
            "source_id": self.source_id,
            "granule_id": raw_data.get("granule_id", f"S2L2A-{utcnow().strftime('%Y%m%d')}"),
            "capture_time": _parse_dt(raw_data.get("observed_at"), self.source_id),
            "ndvi": raw_data.get("vegetation_index"),
            "bare_soil_index": raw_data.get("bare_soil_pct"),
            "quality_flag": "NOMINAL",
        }]

    def store(self, records: List[Dict[str, Any]], db: Session) -> int:
        if not records or db is None:
            return 0
        from backend.app.models.db_models import SatelliteObservation
        for r in records:
            db.add(SatelliteObservation(**r))
        db.commit()
        return len(records)


class CopernicusSentinel1Source(BaseSource):
    """Sentinel-1 SAR GRD Flood & Snow Ingestor."""

    source_id = "COPERNICUS_S1_SAR"
    name = "Sentinel-1 Synthetic Aperture Radar (SAR Ground Moisture / Flood Inundation)"
    provider = "European Space Agency (ESA) / Copernicus CDSE"
    cadence_minutes = 8640
    licence = "Copernicus Open Access Policy"
    api_endpoint = "https://sh.dataspace.copernicus.eu/api/v1/statistics"
    pass_based = True
    max_retries = 2

    async def fetch(self, **kwargs) -> Dict[str, Any]:
        if kwargs.get("simulated_payload") is not None:
            return kwargs["simulated_payload"]
        if not settings.CDSE_CLIENT_ID or not settings.CDSE_CLIENT_SECRET:
            raise SourceFetchError("CDSE credentials not configured.")
        lat = float(kwargs.get("latitude", 27.3389))
        lon = float(kwargs.get("longitude", 88.6065))
        district_id = int(kwargs.get("district_id", 266))
        res = await _fetch_sentinel1_sar(lat, lon)
        if not res:
            raise SourceFetchError("Copernicus Sentinel-1 SAR returned no statistical interval.")
        res["_district_id"] = district_id
        return res

    def validate(self, raw_data: Any) -> bool:
        super().validate(raw_data)
        if not isinstance(raw_data, dict):
            raise SourceValidationError("[COPERNICUS_S1_SAR] Invalid payload")
        return True

    def normalize(self, raw_data: Any) -> List[Dict[str, Any]]:
        self.validate(raw_data)
        return [{
            "district_id": int(raw_data.get("_district_id", 266)),
            "source_id": self.source_id,
            "granule_id": raw_data.get("granule_id", f"S1GRD-{utcnow().strftime('%Y%m%d')}"),
            "capture_time": _parse_dt(raw_data.get("observed_at"), self.source_id),
            "snow_cover_fraction": raw_data.get("snow_cover_pct"),
            "snowmelt_mm_day": raw_data.get("snowmelt_rate"),
            "sar_inundation_km2": 1.0 if raw_data.get("flood_extent_flag") else 0.0,
            "quality_flag": "NOMINAL",
        }]

    def store(self, records: List[Dict[str, Any]], db: Session) -> int:
        if not records or db is None:
            return 0
        from backend.app.models.db_models import SatelliteObservation
        for r in records:
            db.add(SatelliteObservation(**r))
        db.commit()
        return len(records)


class NasaFirmsSource(BaseSource):
    """NASA FIRMS Active Fire Thermal Hotspot Ingestor."""

    source_id = "NASA_FIRMS"
    name = "NASA Fire Information for Resource Management System (FIRMS Near-Real-Time)"
    provider = "NASA LANCE / FIRMS"
    cadence_minutes = 60
    licence = "NASA Open Data Policy (MAP_KEY)"
    api_endpoint = "https://firms.modaps.eosdis.nasa.gov"
    max_retries = 2

    async def fetch(self, **kwargs) -> Dict[str, Any]:
        if kwargs.get("simulated_payload") is not None:
            return kwargs["simulated_payload"]
        if not settings.NASA_FIRMS_MAP_KEY:
            raise SourceFetchError("NASA_FIRMS_MAP_KEY not configured.")
        lat = float(kwargs.get("latitude", 27.3389))
        lon = float(kwargs.get("longitude", 88.6065))
        district_id = int(kwargs.get("district_id", 266))
        fire_detected = await _fetch_nasa_firms_fire(lat, lon)
        if fire_detected is None:
            raise SourceFetchError("NASA FIRMS API unreachable or rejected request.")
        return {
            "district_id": district_id,
            "fire_detected": fire_detected,
            "observed_at": utcnow().isoformat(),
        }

    def validate(self, raw_data: Any) -> bool:
        super().validate(raw_data)
        if not isinstance(raw_data, dict) or "fire_detected" not in raw_data:
            raise SourceValidationError("[NASA_FIRMS] Missing fire_detected boolean")
        return True

    def normalize(self, raw_data: Any) -> List[Dict[str, Any]]:
        self.validate(raw_data)
        fire_detected = bool(raw_data.get("fire_detected"))
        return [{
            "district_id": int(raw_data.get("district_id", 266)),
            "source_id": self.source_id,
            "granule_id": f"FIRMS-{utcnow().strftime('%Y%m%d%H')}",
            "capture_time": _parse_dt(raw_data.get("observed_at"), self.source_id),
            "fire_detected": fire_detected,
            "quality_flag": "FIRE_DETECTED" if fire_detected else "NOMINAL",
        }]

    def store(self, records: List[Dict[str, Any]], db: Session) -> int:
        if not records or db is None:
            return 0
        from backend.app.models.db_models import SatelliteObservation
        for r in records:
            row = dict(r)
            fire_detected = row.pop("fire_detected", None)
            if fire_detected is True and row.get("quality_flag", "NOMINAL") == "NOMINAL":
                row["quality_flag"] = "FIRE_DETECTED"
            db.add(SatelliteObservation(**row))
        db.commit()
        return len(records)
