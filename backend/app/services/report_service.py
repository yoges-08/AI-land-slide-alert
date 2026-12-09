"""Lightweight Pure-Python Hazard Report PDF & Persistence Service (Milestone 10)."""
from __future__ import annotations

import logging
import textwrap
from typing import Any, Dict, List

from backend.app.core.database import SessionLocal
from backend.app.models.db_models import Report

logger = logging.getLogger(__name__)


def _normalize_pdf_text(text: str) -> str:
    """Replace common Unicode punctuation with ASCII equivalents before latin-1 encoding."""
    return (
        text.replace("\u2014", "-")
        .replace("\u2013", "-")
        .replace("\u2018", "'")
        .replace("\u2019", "'")
        .replace("\u201c", '"')
        .replace("\u201d", '"')
        .replace("\u2022", "*")
    )


def _pdf_escape(text: str) -> str:
    """Escape characters for PDF literal strings and strip non-ASCII for Helvetica."""
    ascii_text = _normalize_pdf_text(text).encode("latin-1", errors="replace").decode("latin-1")
    return ascii_text.replace("\\", "\\\\").replace("(", "\\(").replace(")", "\\)")


def _wrap_line(line: str, width: int = 82, subsequent_indent: str = "   ") -> List[str]:
    """Wrap long metadata lines cleanly so text never overflows the 612pt page margin."""
    normalized = _normalize_pdf_text(line)
    if not normalized:
        return [""]
    if len(normalized) <= width:
        return [normalized]
    return textwrap.wrap(normalized, width=width, subsequent_indent=subsequent_indent) or [normalized]


def _fmt(mapping: Dict[str, Any], key: str, fallback: str = "N/A") -> Any:
    """Return mapping[key] unless missing or None (preserving valid falsy values like 0.0/False)."""
    val = mapping.get(key)
    return fallback if val is None else val


def generate_hazard_pdf(report: Dict[str, Any]) -> bytes:
    """Generate a valid single/multi-page PDF 1.4 hazard assessment report without external PDF libraries."""
    loc = report.get("location_metadata") or {}
    sources = report.get("sources") or {}
    weather = report.get("observed_weather") or {}
    sat = report.get("satellite_observations") or {}
    haz = report.get("hazard_assessment") or {}
    weather_src = sources.get("weather") or {}
    sat_src = sources.get("satellite") or {}

    lines: List[str] = [
        "LANDSAFE-NER - HAZARD ASSESSMENT BRIEF",
        "=" * 72,
        f"Title: {_fmt(report, 'title', 'District Hazard Assessment')}",
        f"Generated At (UTC): {_fmt(report, 'generated_at', 'N/A')}",
        "",
        "1. LOCATION & TERRAIN METADATA",
        f"   Site / District: {_fmt(loc, 'name', 'N/A')} ({_fmt(loc, 'district', 'N/A')}, {_fmt(loc, 'state', 'N/A')})",
        f"   Coordinates:     {_fmt(loc, 'latitude', '--')} N, {_fmt(loc, 'longitude', '--')} E",
        f"   Elevation:       {_fmt(loc, 'elevation', '--')} m   |   Slope: {_fmt(loc, 'slope', '--')} deg",
        f"   Coverage Tier:   {_fmt(loc, 'coverage_tier', 'N/A')}   |   Provenance: {_fmt(loc, 'provenance', 'N/A')}",
        f"   Terrain Note:    {_fmt(loc, 'terrain_provenance', 'N/A')}",
        "",
        "2. DATA SOURCES & FRESHNESS STATUS",
        f"   Weather Status:  {_fmt(weather_src, 'status', 'NO_DATA')}",
        f"   Satellite Stat:  {_fmt(sat_src, 'status', 'NO_DATA')}",
        f"   Model Calib:     {_fmt(sources, 'model', 'UNCALIBRATED')}",
        "",
        "3. OBSERVED METEOROLOGY (OPEN-METEO / RECONCILED)",
        f"   Temperature:     {_fmt(weather, 'temperature', 'N/A')} C   |   Humidity: {_fmt(weather, 'humidity', 'N/A')} %",
        f"   Wind Speed:      {_fmt(weather, 'wind_speed', 'N/A')} km/h",
        f"   Rainfall (1h):   {_fmt(weather, 'rainfall_1h', 'N/A')} mm",
        f"   Rainfall (24h):  {_fmt(weather, 'rainfall_24h', 'N/A')} mm",
        f"   Rainfall (7d):   {_fmt(weather, 'rainfall_7d_cumulative', 'N/A')} mm",
        "",
        "4. SATELLITE EARTH OBSERVATION",
        f"   NDVI Vegetation: {_fmt(sat, 'vegetation_index', 'N/A')}   |   Bare Soil: {_fmt(sat, 'bare_soil_pct', 'N/A')} %",
        f"   Snow Cover:      {_fmt(sat, 'snow_cover_pct', 'N/A')} %  |   Flood Extent: {_fmt(sat, 'flood_extent_flag', 'N/A')}",
        "",
        "5. HAZARD & GEOTECHNICAL ASSESSMENT",
        f"   Hazard Index:    {_fmt(haz, 'hazard_index', 'NO_DATA')}   |   Category: {_fmt(haz, 'risk_category', 'NO_DATA')}",
        f"   Flood Index:     {_fmt(haz, 'flood_index', 'NO_DATA')}   |   Factor of Safety (FoS): {_fmt(haz, 'factor_of_safety', 'N/A')}",
        f"   Calibration:     {_fmt(haz, 'calibration', 'UNCALIBRATED')}",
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

    # Wrap any long metadata/note lines to fit within the 612pt page width
    wrapped_lines: List[str] = []
    for raw_line in lines:
        indent = "   " if raw_line.startswith("   ") else ""
        wrapped_lines.extend(_wrap_line(raw_line, width=82, subsequent_indent=indent))

    # Paginate lines (max 48 lines per page)
    pages_lines = [wrapped_lines[i:i + 48] for i in range(0, len(wrapped_lines), 48)] or [["Empty Report"]]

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
