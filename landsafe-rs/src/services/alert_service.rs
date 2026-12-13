//! Alert Store, DB Persistence, Cooldown Deduplication & Escalation (`backend/app/services/alert_service.py`).

use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use tokio::sync::Mutex;

use crate::config::ADVISORY_NOTICE;
use crate::models::db::{AlertRow, DbPool, NewAlertParams};

pub const COOLDOWN_HOURS: i64 = 4;
pub const EXPIRY_HOURS: i64 = 12;
pub const WRITE_DISABLED_REASON: &str =
    "Alert creation requires authentication (X-API-Key or Bearer token) or is disabled in public mode.";

pub fn severity_rank(severity: &str) -> i32 {
    match severity.trim().to_ascii_uppercase().as_str() {
        "INFO" | "LOW" => 1,
        "ADVISORY" | "WATCH" | "MODERATE" => 2,
        "HIGH" | "WARNING" => 3,
        "SEVERE" | "CRITICAL" => 4,
        "EXTREME" => 5,
        _ => 1,
    }
}

#[derive(Debug, Clone)]
struct MemAlert {
    id: i64,
    location_id: i64,
    location_name: String,
    state: String,
    district: String,
    hazard_type: String,
    severity: String,
    title: String,
    message: String,
    cap_identifier: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
    cooldown_until: DateTime<Utc>,
    is_active: bool,
    inputs: Value,
}

impl MemAlert {
    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "location_id": self.location_id,
            "location_name": self.location_name,
            "state": self.state,
            "district": self.district,
            "hazard_type": self.hazard_type,
            "severity": self.severity,
            "title": self.title,
            "message": self.message,
            "cap_identifier": self.cap_identifier,
            "created_at": self.created_at.to_rfc3339(),
            "expires_at": self.expires_at.to_rfc3339(),
            "is_active": self.is_active,
            "is_read": false,
            "inputs": self.inputs,
            "advisory": ADVISORY_NOTICE,
        })
    }
}

fn db_row_to_json(row: &AlertRow, inputs: Option<&Value>) -> Value {
    let loc_name = row
        .district_name
        .clone()
        .unwrap_or_else(|| format!("District {}", row.district_id));
    let state_name = row
        .state_name
        .clone()
        .unwrap_or_else(|| "India".to_string());
    let mut obj = json!({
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
        "created_at": row.issued_at.to_rfc3339(),
        "expires_at": row.expires_at.to_rfc3339(),
        "is_active": row.is_active,
        "is_read": false,
        "advisory": ADVISORY_NOTICE,
    });
    if let Some(inp) = inputs {
        if let Some(m) = obj.as_object_mut() {
            m.insert("inputs".to_string(), inp.clone());
        }
    }
    obj
}

#[derive(Debug)]
pub struct AlertService {
    seq: AtomicI64,
    mem_alerts: Mutex<Vec<MemAlert>>,
}

impl Default for AlertService {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone)]
pub struct CreateAlertInput<'a> {
    pub location_id: i64,
    pub location_name: &'a str,
    pub state: &'a str,
    pub hazard_type: &'a str,
    pub severity: &'a str,
    pub title: &'a str,
    pub message: &'a str,
    pub inputs: Option<Value>,
}

impl AlertService {
    pub fn new() -> Self {
        Self {
            seq: AtomicI64::new(1_000_001),
            mem_alerts: Mutex::new(Vec::new()),
        }
    }

    pub async fn get_recent_alerts(&self, db: Option<&DbPool>, limit: usize) -> Vec<Value> {
        if limit == 0 {
            return Vec::new();
        }
        let now = Utc::now();
        let mut combined: Vec<(DateTime<Utc>, Value)> = Vec::new();

        if let Some(pool) = db {
            if let Ok(rows) = pool.list_active_db_alerts(limit as i64, None).await {
                for r in rows {
                    if r.expires_at > now {
                        combined.push((r.issued_at, db_row_to_json(&r, None)));
                    }
                }
            }
        }

        {
            let guard = self.mem_alerts.lock().await;
            for item in guard.iter() {
                if item.is_active && item.expires_at > now {
                    combined.push((item.created_at, item.to_json()));
                }
            }
        }

        combined.sort_by_key(|a| std::cmp::Reverse(a.0));
        combined.into_iter().take(limit).map(|(_, v)| v).collect()
    }

    pub async fn create_alert(&self, db: Option<&DbPool>, req: CreateAlertInput<'_>) -> Value {
        let now = Utc::now();
        let sev_upper = {
            let s = req.severity.trim().to_ascii_uppercase();
            if s.is_empty() {
                "WARNING".to_string()
            } else {
                s
            }
        };
        let hazard_clean = {
            let h = req.hazard_type.trim();
            if h.is_empty() {
                "Landslide".to_string()
            } else {
                h.to_string()
            }
        };
        let suffix = self.seq.fetch_add(1, Ordering::Relaxed);
        let cap_id = format!(
            "IN-LANDSAFE-{}-{}-{}-{suffix:06x}",
            req.location_id,
            hazard_clean.to_ascii_uppercase().replace(' ', "-"),
            now.timestamp()
        );
        let expires_at = now + Duration::hours(EXPIRY_HOURS);
        let cooldown_until = now + Duration::hours(COOLDOWN_HOURS);
        let inputs_val = req.inputs.unwrap_or_else(|| json!({}));

        if let Some(pool) = db {
            if let Ok(Some(dist)) = pool.resolve_district(req.location_id, false).await {
                let params = NewAlertParams {
                    district_id: dist.id,
                    hazard_type: &hazard_clean,
                    sev_upper: &sev_upper,
                    title: req.title,
                    message_en: req.message,
                    cap_identifier: &cap_id,
                    issued_at: now,
                    expires_at,
                    cooldown_until,
                };
                if let Ok(Some(row)) = pool
                    .create_or_escalate_db_alert(&params, severity_rank)
                    .await
                {
                    return db_row_to_json(&row, Some(&inputs_val));
                }
            }
        }

        let mut guard = self.mem_alerts.lock().await;
        if let Some(existing) = guard.iter().find(|item| {
            item.location_id == req.location_id
                && item.hazard_type == hazard_clean
                && item.is_active
                && item.expires_at > now
                && item.cooldown_until > now
        }) {
            if severity_rank(&sev_upper) <= severity_rank(&existing.severity) {
                return existing.to_json();
            }
        }

        for item in guard.iter_mut() {
            if item.location_id == req.location_id
                && item.hazard_type == hazard_clean
                && item.is_active
                && item.expires_at > now
            {
                item.is_active = false;
            }
        }

        let alert = MemAlert {
            id: suffix,
            location_id: req.location_id,
            location_name: req.location_name.to_string(),
            state: req.state.to_string(),
            district: req.location_name.to_string(),
            hazard_type: hazard_clean,
            severity: sev_upper,
            title: req.title.to_string(),
            message: req.message.to_string(),
            cap_identifier: cap_id,
            created_at: now,
            expires_at,
            cooldown_until,
            is_active: true,
            inputs: inputs_val,
        };
        let out = alert.to_json();
        guard.insert(0, alert);
        out
    }

    pub async fn reset(&self) {
        self.mem_alerts.lock().await.clear();
    }

    pub async fn evaluate_threshold_breach(
        &self,
        db: Option<&DbPool>,
        location: &Value,
        weather: &Value,
        risk_result: &Value,
        persist_alert: bool,
    ) -> Value {
        let weather_status = weather.get("status").and_then(Value::as_str).or_else(|| {
            weather
                .get("data_status")
                .and_then(|d| d.get("status"))
                .and_then(Value::as_str)
        });

        if let Some(st) = weather_status {
            let st_up = st.trim().to_ascii_uppercase();
            if matches!(st_up.as_str(), "STALE" | "OFFLINE" | "NO_DATA") {
                return json!({
                    "breach": false,
                    "evaluated": false,
                    "reason": format!("Weather telemetry is {st}; thresholds not evaluated on non-current data."),
                    "weather_status": st,
                    "advisory": ADVISORY_NOTICE,
                });
            }
        }

        let observed = weather.get("observed");
        let rainfall_24h = observed
            .and_then(|o| o.get("rainfall_24h").or_else(|| o.get("rainfall_24h_mm")))
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite());

        let Some(rain) = rainfall_24h else {
            return json!({
                "breach": false,
                "evaluated": false,
                "reason": "No observed 24 h rainfall available; thresholds not evaluated.",
                "weather_status": weather_status,
                "advisory": ADVISORY_NOTICE,
            });
        };

        let Some(index) = risk_result
            .get("hazard_index")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
        else {
            return json!({
                "breach": false,
                "evaluated": false,
                "reason": "No hazard index available for this location.",
                "weather_status": weather_status,
                "advisory": ADVISORY_NOTICE,
            });
        };

        let observed_at = observed
            .and_then(|o| o.get("observed_at").or_else(|| o.get("observation_time")))
            .cloned()
            .unwrap_or(Value::Null);

        let (breach, level): (bool, Option<&str>) = if index >= 0.80 && rain >= 120.0 {
            (true, Some("CRITICAL"))
        } else if index >= 0.70 && rain >= 100.0 {
            (true, Some("WARNING"))
        } else if index >= 0.40 && rain >= 60.0 {
            (true, Some("ADVISORY"))
        } else {
            (false, None)
        };

        let loc_name = location
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("District");
        let message = if breach {
            Some(format!(
                "Observed 24 h rainfall {rain} mm at {loc_name} with hazard index {index}."
            ))
        } else {
            None
        };

        if breach && persist_alert {
            if let Some(loc_id) = location.get("id").and_then(Value::as_i64) {
                let sev = level.unwrap_or("WARNING");
                let state = location
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("India");
                self.create_alert(
                    db,
                    CreateAlertInput {
                        location_id: loc_id,
                        location_name: loc_name,
                        state,
                        hazard_type: "Landslide",
                        severity: sev,
                        title: &format!("Landslide {sev}: {loc_name}"),
                        message: message.as_deref().unwrap_or(""),
                        inputs: Some(json!({
                            "observed_rainfall_24h_mm": rain,
                            "hazard_index": index,
                            "observed_at": observed_at,
                        })),
                    },
                )
                .await;
            }
        }

        json!({
            "breach": breach,
            "evaluated": true,
            "alert_level": level,
            "weather_status": weather_status,
            "inputs": {
                "observed_rainfall_24h_mm": rain,
                "observed_at": observed_at,
                "rainfall_source": weather.get("source").cloned().unwrap_or(Value::Null),
                "hazard_index": index,
            },
            "message": message,
            "note": "Interim thresholds pending M6/M7. Not a calibrated warning.",
            "advisory": ADVISORY_NOTICE,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cooldown_dedupes_same_severity_and_escalates_higher() {
        let svc = AlertService::new();
        let a1 = svc
            .create_alert(
                None,
                CreateAlertInput {
                    location_id: 5,
                    location_name: "Gangtok",
                    state: "Sikkim",
                    hazard_type: "Landslide",
                    severity: "WARNING",
                    title: "T1",
                    message: "M1",
                    inputs: None,
                },
            )
            .await;
        let a2 = svc
            .create_alert(
                None,
                CreateAlertInput {
                    location_id: 5,
                    location_name: "Gangtok",
                    state: "Sikkim",
                    hazard_type: "Landslide",
                    severity: "WARNING",
                    title: "T2",
                    message: "M2",
                    inputs: None,
                },
            )
            .await;
        assert_eq!(a1["id"], a2["id"]);

        let a3 = svc
            .create_alert(
                None,
                CreateAlertInput {
                    location_id: 5,
                    location_name: "Gangtok",
                    state: "Sikkim",
                    hazard_type: "Landslide",
                    severity: "CRITICAL",
                    title: "T3",
                    message: "M3",
                    inputs: None,
                },
            )
            .await;
        assert_ne!(a1["id"], a3["id"]);
        let recent = svc.get_recent_alerts(None, 10).await;
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0]["severity"], "CRITICAL");
    }

    #[tokio::test]
    async fn threshold_evaluation_refuses_stale_weather() {
        let svc = AlertService::new();
        let loc = json!({"id": 1, "name": "Test"});
        let weather = json!({"status": "STALE", "observed": {"rainfall_24h": 200.0}});
        let risk = json!({"hazard_index": 0.9});
        let res = svc
            .evaluate_threshold_breach(None, &loc, &weather, &risk, false)
            .await;
        assert_eq!(res["evaluated"], false);
        assert_eq!(res["breach"], false);
    }
}
