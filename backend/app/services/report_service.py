"""Lightweight Pure-Python Hazard Report PDF & Persistence Service (Milestone 10)."""
from __future__ import annotations

import logging
import textwrap
from typing import Any, Dict, List

from backend.app.core.database import SessionLocal
from backend.app.models.db_models import Report

logger = logging.getLogger(__name__)


def _pdf_escape(text: str) -> str:
    """Escape characters for PDF literal strings and strip non-ASCII for Helvetica."""
    ascii_text = text.encode("latin-1", errors="replace").decode("latin-1")
    return ascii_text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def generate_hazard_pdf(report: Dict[str, Any]) -> bytes:
    """Generate a valid single/multi-page PDF 1.4 hazard assessment report without external PDF libraries."""
    loc = report.get("location_metadata") or {}
    sources = report.get("sources") or {}
    weather = report.get("observed_weather") or {}
    sat = report.get("satellite_observations") or {}
    haz = report.get("hazard_assessment") or {}

    lines: List[str] = [
        "LANDSAFE-NER - HAZARD ASSESSMENT BRIEF",
        "=" * 72,
        f"Title: {report.get('title', 'District Hazard Assessment')}",
        f"Generated At (UTC): {report.get('generated_at', 'N/A')}",
        "",
        "1. LOCATION & TERRAIN METADATA",
        f"   Site / District: {loc.get('name', 'N/A')} ({loc.get('district', 'N/A')}, {loc.get('state', 'N/A')})",
        f"   Coordinates:     {loc.get('latitude', '--')} N, {loc.get('longitude', '--')} E",
        f"   Elevation:       {loc.get('elevation', '--')} m   |   Slope: {loc.get('slope', '--')} deg",
        f"   Coverage Tier:   {loc.get('coverage_tier', 'N/A')}   |   Provenance: {loc.get('provenance', 'N/A')}",
        f"   Terrain Note:    {loc.get('terrain_provenance', 'N/A')}",
        "",
        "2. DATA SOURCES & FRESHNESS STATUS",
        f"   Weather Status:  {(sources.get('weather') or {}).get('status', 'NO_DATA')}",
        f"   Satellite Stat:  {(sources.get('satellite') or {}).get('status', 'NO_DATA')}",
        f"   Model Calib:     {sources.get('model', 'UNCALIBRATED')}",
        "",
        "3. OBSERVED METEOROLOGY (OPEN-METEO / RECONCILED)",
        f"   Temperature:     {weather.get('temperature', 'N/A')} C   |   Humidity: {weather.get('humidity', 'N/A')} %",
        f"   Wind Speed:      {weather.get('wind_speed', 'N/A')} km/h",
        f"   Rainfall (1h):   {weather.get('rainfall_1h', 'N/A')} mm",
        f"   Rainfall (24h):  {weather.get('rainfall_24h', 'N/A')} mm",
        f"   Rainfall (7d):   {weather.get('rainfall_7d_cumulative', 'N/A')} mm",
        "",
        "4. SATELLITE EARTH OBSERVATION",
        f"   NDVI Vegetation: {sat.get('vegetation_index', 'N/A')}   |   Bare Soil: {sat.get('bare_soil_pct', 'N/A')} %",
        f"   Snow Cover:      {sat.get('snow_cover_pct', 'N/A')} %  |   Flood Extent: {sat.get('flood_extent_flag', 'N/A')}",
        "",
        "5. HAZARD & GEOTECHNICAL ASSESSMENT",
        f"   Hazard Index:    {haz.get('hazard_index', 'NO_DATA')}   |   Category: {haz.get('risk_category', 'NO_DATA')}",
        f"   Flood Index:     {haz.get('flood_index', 'NO_DATA')}   |   Factor of Safety (FoS): {haz.get('factor_of_safety', 'N/A')}",
        f"   Calibration:     {haz.get('calibration', 'UNCALIBRATED')}",
    ]

    note = haz.get("note")
    if note:
        lines.extend(textwrap.wrap(f"   Assessment Note: {note}", width=82))

    attrib = haz.get("attribution") or {}
    if attrib:
        lines.append("")
        lines.append("6. TOP SHAP / CONTRIBUTING FACTORS")
        for k, v in list(attrib.items())[:8]:
            lines.append(f"   - {k}: {v}")

    lines.append("")
    lines.append("7. STATUTORY ADVISORY NOTICE")
    lines.extend(textwrap.wrap(str(report.get("advisory_notice", "")), width=82))

    # Paginate lines (max 48 lines per page)
    pages_lines = [lines[i:i + 48] for i in range(0, len(lines), 48)] or [["Empty Report"]]

    # Build PDF objects cleanly
    objects: List[bytes] = []

    def add_obj(body: bytes) -> int:
        objects.append(body)
        return len(objects)

    catalog_id = add_obj(b"")  # placeholder 1
    pages_id = add_obj(b"")    # placeholder 2
    font_id = add_obj(b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>")

    page_ids: List[int] = []
    for p_lines in pages_lines:
        stream_cmds = ["BT", "/F1 9.5 Tf", "45 755 Td", "14 TL"]
        for idx, line in enumerate(p_lines):
            escaped = _pdf_escape(line)
            if idx == 0:
                stream_cmds.append(f"({escaped}) Tj")
            else:
                stream_cmds.append(f"T* ({escaped}) Tj")
        stream_cmds.append("ET")
        stream_bytes = "\n".join(stream_cmds).encode("latin-1")
        content_id = add_obj(
            f"<< /Length {len(stream_bytes)} >>\nstream\n".encode("latin-1")
            + stream_bytes
            + b"\nendstream"
        )
        page_id = add_obj(
            f"<< /Type /Page /Parent {pages_id} 0 R /MediaBox [0 0 612 792] "
            f"/Resources << /Font << /F1 {font_id} 0 R >> >> /Contents {content_id} 0 R >>".encode("latin-1")
        )
        page_ids.append(page_id)

    kids_str = " ".join(f"{pid} 0 R" for pid in page_ids)
    objects[catalog_id - 1] = f"<< /Type /Catalog /Pages {pages_id} 0 R >>".encode("latin-1")
    objects[pages_id - 1] = f"<< /Type /Pages /Kids [{kids_str}] /Count {len(page_ids)} >>".encode("latin-1")

    pdf_out = bytearray(b"%PDF-1.4\n")
    offsets: List[int] = [0]
    for idx, obj_bytes in enumerate(objects, start=1):
        offsets.append(len(pdf_out))
        pdf_out.extend(f"{idx} 0 obj\n".encode("latin-1"))
        pdf_out.extend(obj_bytes)
        pdf_out.extend(b"\nendobj\n")

    xref_pos = len(pdf_out)
    pdf_out.extend(f"xref\n0 {len(objects) + 1}\n".encode("latin-1"))
    pdf_out.extend(b"0000000000 65535 f \n")
    for off in offsets[1:]:
        pdf_out.extend(f"{off:010d} 00000 n \n".encode("latin-1"))

    pdf_out.extend(
        f"trailer\n<< /Size {len(objects) + 1} /Root {catalog_id} 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n".encode("latin-1")
    )
    return bytes(pdf_out)


def persist_report_record(loc_id: int, report: Dict[str, Any]) -> None:
    """Persist report audit record into reports table (best effort)."""
    try:
        with SessionLocal() as db:
            db.add(Report(
                scope="DISTRICT",
                scope_id=loc_id,
                title=str(report.get("title", "LANDSAFE-NER Report"))[:200],
                report_data=report,
                disclaimer=str(report.get("advisory_notice", "")),
            ))
            db.commit()
    except Exception as exc:
        logger.debug("Report DB persistence skipped: %s", exc)
