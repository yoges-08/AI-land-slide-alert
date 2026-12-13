//! Pure-Rust PDF 1.4 Hazard Report Generator & DB Audit Persistence
//! (`backend/app/services/report_service.py`).

use serde_json::Value;

use crate::models::db::DbPool;

fn normalize_pdf_text(text: &str) -> String {
    text.replace(['\u{2014}', '\u{2013}'], "-")
        .replace(['\u{2018}', '\u{2019}'], "'")
        .replace(['\u{201c}', '\u{201d}'], "\"")
        .replace('\u{2022}', "*")
}

fn pdf_escape(text: &str) -> String {
    let norm = normalize_pdf_text(text);
    let mut out = String::with_capacity(norm.len());
    for ch in norm.chars() {
        let code = ch as u32;
        let mapped = if code <= 0xFF { ch } else { '?' };
        match mapped {
            '\\' => out.push_str("\\\\"),
            '(' => out.push_str("\\("),
            ')' => out.push_str("\\)"),
            _ => out.push(mapped),
        }
    }
    out
}

fn wrap_line(line: &str, width: usize, subsequent_indent: &str) -> Vec<String> {
    let normalized = normalize_pdf_text(line);
    if normalized.is_empty() {
        return vec![String::new()];
    }
    if normalized.chars().count() <= width {
        return vec![normalized];
    }

    let words: Vec<&str> = normalized.split_whitespace().collect();
    if words.is_empty() {
        return vec![String::new()];
    }

    let mut result = Vec::new();
    let leading_spaces = line.chars().take_while(|c| *c == ' ').count();
    let mut current = " ".repeat(leading_spaces);

    for word in words {
        let candidate_len = if current.trim().is_empty() {
            current.len() + word.chars().count()
        } else {
            current.len() + 1 + word.chars().count()
        };

        if candidate_len <= width || current.trim().is_empty() {
            if !current.trim().is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        } else {
            result.push(current);
            current = format!("{subsequent_indent}{word}");
        }
    }
    if !current.is_empty() {
        result.push(current);
    }
    if result.is_empty() {
        result.push(normalized);
    }
    result
}

fn fmt_val(obj: Option<&Value>, key: &str, fallback: &str) -> String {
    let Some(val) = obj.and_then(|v| v.get(key)) else {
        return fallback.to_string();
    };
    match val {
        Value::Null => fallback.to_string(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        other => other.to_string(),
    }
}

pub fn generate_hazard_pdf(report: &Value) -> Vec<u8> {
    let loc = report.get("location_metadata");
    let sources = report.get("sources");
    let weather = report.get("observed_weather");
    let sat = report.get("satellite_observations");
    let haz = report.get("hazard_assessment");
    let weather_src = sources.and_then(|s| s.get("weather"));
    let sat_src = sources.and_then(|s| s.get("satellite"));

    let mut lines: Vec<String> = vec![
        "LANDSAFE-NER - HAZARD ASSESSMENT BRIEF".to_string(),
        "=".repeat(72),
        format!(
            "Title: {}",
            fmt_val(Some(report), "title", "District Hazard Assessment")
        ),
        format!(
            "Generated At (UTC): {}",
            fmt_val(Some(report), "generated_at", "N/A")
        ),
        String::new(),
        "1. LOCATION & TERRAIN METADATA".to_string(),
        format!(
            "   Site / District: {} ({}, {})",
            fmt_val(loc, "name", "N/A"),
            fmt_val(loc, "district", "N/A"),
            fmt_val(loc, "state", "N/A")
        ),
        format!(
            "   Coordinates:     {} N, {} E",
            fmt_val(loc, "latitude", "--"),
            fmt_val(loc, "longitude", "--")
        ),
        format!(
            "   Elevation:       {} m   |   Slope: {} deg",
            fmt_val(loc, "elevation", "--"),
            fmt_val(loc, "slope", "--")
        ),
        format!(
            "   Coverage Tier:   {}   |   Provenance: {}",
            fmt_val(loc, "coverage_tier", "N/A"),
            fmt_val(loc, "provenance", "N/A")
        ),
        format!(
            "   Terrain Note:    {}",
            fmt_val(loc, "terrain_provenance", "N/A")
        ),
        String::new(),
        "2. DATA SOURCES & FRESHNESS STATUS".to_string(),
        format!(
            "   Weather Status:  {}",
            fmt_val(weather_src, "status", "NO_DATA")
        ),
        format!(
            "   Satellite Stat:  {}",
            fmt_val(sat_src, "status", "NO_DATA")
        ),
        format!(
            "   Model Calib:     {}",
            fmt_val(sources, "model", "UNCALIBRATED")
        ),
        String::new(),
        "3. OBSERVED METEOROLOGY (OPEN-METEO / RECONCILED)".to_string(),
        format!(
            "   Temperature:     {} C   |   Humidity: {} %",
            fmt_val(weather, "temperature", "N/A"),
            fmt_val(weather, "humidity", "N/A")
        ),
        format!(
            "   Wind Speed:      {} km/h",
            fmt_val(weather, "wind_speed", "N/A")
        ),
        format!(
            "   Rainfall (1h):   {} mm",
            fmt_val(weather, "rainfall_1h", "N/A")
        ),
        format!(
            "   Rainfall (24h):  {} mm",
            fmt_val(weather, "rainfall_24h", "N/A")
        ),
        format!(
            "   Rainfall (7d):   {} mm",
            fmt_val(weather, "rainfall_7d_cumulative", "N/A")
        ),
        String::new(),
        "4. SATELLITE EARTH OBSERVATION".to_string(),
        format!(
            "   NDVI Vegetation: {}   |   Bare Soil: {} %",
            fmt_val(sat, "vegetation_index", "N/A"),
            fmt_val(sat, "bare_soil_pct", "N/A")
        ),
        format!(
            "   Snow Cover:      {} %  |   Flood Extent: {}",
            fmt_val(sat, "snow_cover_pct", "N/A"),
            fmt_val(sat, "flood_extent_flag", "N/A")
        ),
        String::new(),
        "5. HAZARD & GEOTECHNICAL ASSESSMENT".to_string(),
        format!(
            "   Hazard Index:    {}   |   Category: {}",
            fmt_val(haz, "hazard_index", "NO_DATA"),
            fmt_val(haz, "risk_category", "NO_DATA")
        ),
        format!(
            "   Flood Index:     {}   |   Factor of Safety (FoS): {}",
            fmt_val(haz, "flood_index", "NO_DATA"),
            fmt_val(haz, "factor_of_safety", "N/A")
        ),
        format!(
            "   Calibration:     {}",
            fmt_val(haz, "calibration", "UNCALIBRATED")
        ),
    ];

    if let Some(note) = haz.and_then(|h| h.get("note")).and_then(Value::as_str) {
        lines.extend(wrap_line(&format!("   Assessment Note: {note}"), 82, "   "));
    }

    if let Some(attrib) = haz
        .and_then(|h| h.get("attribution"))
        .and_then(Value::as_object)
    {
        if !attrib.is_empty() {
            lines.push(String::new());
            lines.push("6. TOP SHAP / CONTRIBUTING FACTORS".to_string());
            for (k, v) in attrib.iter().take(8) {
                lines.push(format!("   - {k}: {v}"));
            }
        }
    }

    lines.push(String::new());
    lines.push("7. STATUTORY ADVISORY NOTICE".to_string());
    let advisory = fmt_val(Some(report), "advisory_notice", "");
    lines.extend(wrap_line(&advisory, 82, ""));

    let mut wrapped_lines = Vec::new();
    for raw in lines {
        let indent = if raw.starts_with("   ") { "   " } else { "" };
        wrapped_lines.extend(wrap_line(&raw, 82, indent));
    }

    let pages_lines: Vec<&[String]> = if wrapped_lines.is_empty() {
        Vec::new()
    } else {
        wrapped_lines.chunks(48).collect()
    };

    let mut objects: Vec<Vec<u8>> = Vec::new();
    objects.push(Vec::new()); // 1: catalog
    objects.push(Vec::new()); // 2: pages
    objects.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_vec()); // 3: font
    let font_id = 3;

    let mut page_ids = Vec::new();
    for p_lines in pages_lines {
        let mut cmds = vec![
            "BT".to_string(),
            "/F1 9.5 Tf".to_string(),
            "45 755 Td".to_string(),
            "14 TL".to_string(),
        ];
        for (idx, line) in p_lines.iter().enumerate() {
            let escaped = pdf_escape(line);
            if idx == 0 {
                cmds.push(format!("({escaped}) Tj"));
            } else {
                cmds.push(format!("T* ({escaped}) Tj"));
            }
        }
        cmds.push("ET".to_string());
        let stream_bytes = cmds.join("\n").into_bytes();
        let mut content_obj =
            format!("<< /Length {} >>\nstream\n", stream_bytes.len()).into_bytes();
        content_obj.extend_from_slice(&stream_bytes);
        content_obj.extend_from_slice(b"\nendstream");
        objects.push(content_obj);
        let content_id = objects.len();

        let page_obj = format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 {font_id} 0 R >> >> /Contents {content_id} 0 R >>"
        )
        .into_bytes();
        objects.push(page_obj);
        page_ids.push(objects.len());
    }

    let kids_str = page_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");
    objects[0] = b"<< /Type /Catalog /Pages 2 0 R >>".to_vec();
    objects[1] = format!(
        "<< /Type /Pages /Kids [{kids_str}] /Count {} >>",
        page_ids.len()
    )
    .into_bytes();

    let mut pdf_out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (idx, obj_bytes) in objects.iter().enumerate() {
        offsets.push(pdf_out.len());
        pdf_out.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        pdf_out.extend_from_slice(obj_bytes);
        pdf_out.extend_from_slice(b"\nendobj\n");
    }

    let xref_pos = pdf_out.len();
    pdf_out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    pdf_out.extend_from_slice(b"0000000000 65535 f \n");
    for off in offsets {
        pdf_out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    pdf_out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf_out
}

pub async fn persist_report_record(db: &DbPool, loc_id: i64, report: &Value) {
    let title: String = report
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or("LANDSAFE-NER Report")
        .chars()
        .take(200)
        .collect();
    let disclaimer = report
        .get("advisory_notice")
        .and_then(Value::as_str)
        .unwrap_or("");
    let _ = db
        .insert_report("DISTRICT", Some(loc_id), &title, report, disclaimer)
        .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn generates_valid_pdf_14_header_and_eof() {
        let report = json!({
            "title": "Test Hazard Assessment — Wayanad",
            "generated_at": "2026-12-13T12:00:00Z",
            "location_metadata": {"name": "Wayanad", "district": "Wayanad", "state": "Kerala", "latitude": 11.68, "longitude": 76.13, "elevation": 780.0, "slope": 22.0},
            "sources": {"weather": {"status": "NO_DATA"}, "satellite": {"status": "NO_DATA"}, "model": "UNCALIBRATED"},
            "hazard_assessment": {"hazard_index": null, "risk_category": "NO_DATA", "calibration": "UNCALIBRATED"},
            "advisory_notice": "Advisory only. IMD, NDMA and NCS are the official authorities."
        });
        let bytes = generate_hazard_pdf(&report);
        assert!(bytes.starts_with(b"%PDF-1.4"));
        assert!(bytes.ends_with(b"%%EOF\n"));
        assert!(bytes.len() > 400);
    }
}
