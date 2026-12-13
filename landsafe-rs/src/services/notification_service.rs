//! SMS & WhatsApp Notification Service (`backend/app/services/notification_service.py`).

use chrono::{FixedOffset, Offset, Utc};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex;

use crate::config::Settings;
use crate::error::AppError;
use crate::models::db::{DbPool, SubscriberRow};

pub fn is_demo_delivery(settings: &Settings) -> bool {
    settings.notification_demo_mode
        || settings.twilio_account_sid.is_empty()
        || settings.twilio_auth_token.is_empty()
        || settings.twilio_phone_number.is_empty()
}

pub fn mask_phone(phone: &str) -> String {
    let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() <= 4 {
        return "*".repeat(digits.len());
    }
    let has_in = phone.trim().starts_with("+91");
    let prefix = if has_in { "+91 " } else { "" };
    let stars = digits.len().saturating_sub(4 + if has_in { 2 } else { 0 });
    let last4 = &digits[digits.len() - 4..];
    format!("{prefix}{}{last4}", "*".repeat(stars))
}

fn ist_time_str() -> String {
    let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60).unwrap_or_else(|| Utc.fix());
    Utc::now()
        .with_timezone(&ist)
        .format("%Y-%m-%d %H:%M:%S IST")
        .to_string()
}

fn subscriber_to_json(sub: &SubscriberRow) -> Value {
    json!({
        "phone_number": sub.phone_number,
        "district": sub.district,
        "name": sub.name,
        "subscribed_at": sub.subscribed_at.to_rfc3339(),
        "is_active": sub.is_active,
    })
}

#[derive(Debug)]
pub struct NotificationService {
    seq: AtomicI64,
    log: Mutex<VecDeque<Value>>,
    client: reqwest::Client,
    pub twilio_base_url: String,
}

impl Default for NotificationService {
    fn default() -> Self {
        Self::new()
    }
}

impl NotificationService {
    pub fn new() -> Self {
        let now_iso = Utc::now().to_rfc3339();
        let initial = VecDeque::from(vec![
            json!({
                "id": "notif-init-1",
                "phone_number": "+91 98765 43210",
                "district": "Wayanad",
                "risk_level": "Critical",
                "risk_score": 88,
                "status": "DEMO_DELIVERED",
                "message": "🚨 LANDSAFE-NER ALERT\nDistrict: Wayanad\nHazard Index: Critical (88/100, Uncalibrated)\nAction: Move to designated NDRF relief shelter\nTime: 14:30 IST\n⚠️ Advisory prediction. Follow NDMA/IMD.",
                "timestamp_ist": "14:30 IST (Demo)",
                "created_at": now_iso,
            }),
            json!({
                "id": "notif-init-2",
                "phone_number": "+91 94120 12345",
                "district": "Chamoli",
                "risk_level": "High",
                "risk_score": 72,
                "status": "DEMO_DELIVERED",
                "message": "🚨 LANDSAFE-NER ALERT\nDistrict: Chamoli\nHazard Index: High (72/100, Uncalibrated)\nAction: Avoid hillside roads and riverbanks\nTime: 12:15 IST\n⚠️ Advisory prediction. Follow NDMA/IMD.",
                "timestamp_ist": "12:15 IST (Demo)",
                "created_at": now_iso,
            }),
        ]);
        Self {
            seq: AtomicI64::new(1),
            log: Mutex::new(initial),
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(12))
                .build()
                .unwrap_or_else(|_| reqwest::Client::new()),
            twilio_base_url: "https://api.twilio.com/2010-04-01".to_string(),
        }
    }

    pub async fn get_notification_log(&self, limit: usize, masked: bool) -> Vec<Value> {
        let guard = self.log.lock().await;
        guard
            .iter()
            .rev()
            .take(limit)
            .map(|entry| {
                if !masked {
                    return entry.clone();
                }
                let mut c = entry.clone();
                if let Some(obj) = c.as_object_mut() {
                    if let Some(p) = obj.get("phone_number").and_then(Value::as_str) {
                        obj.insert("phone_number".into(), json!(mask_phone(p)));
                    }
                }
                c
            })
            .collect()
    }

    pub async fn subscribe_phone(
        &self,
        db: &DbPool,
        phone_number: &str,
        district: Option<&str>,
        name: Option<&str>,
    ) -> Result<Value, AppError> {
        let clean = phone_number.trim();
        let dist = district.unwrap_or("All Districts");
        let n = name.unwrap_or("Citizen");
        let (sub, was_new) = db.upsert_subscriber(clean, dist, n).await?;
        Ok(json!({
            "status": if was_new { "subscribed" } else { "updated" },
            "subscriber": subscriber_to_json(&sub),
        }))
    }

    pub async fn unsubscribe_phone(
        &self,
        db: &DbPool,
        phone_number: &str,
    ) -> Result<bool, AppError> {
        db.deactivate_subscriber(phone_number.trim()).await
    }

    pub async fn get_subscribers(&self, db: &DbPool) -> Result<Vec<Value>, AppError> {
        let rows = db.list_active_subscribers().await?;
        Ok(rows.iter().map(subscriber_to_json).collect())
    }

    pub async fn send_sms_alert(
        &self,
        settings: &Settings,
        phone_number: &str,
        district_name: &str,
        risk_level: &str,
        risk_score: i64,
        recommended_action: Option<&str>,
    ) -> Value {
        let time_str = ist_time_str();
        let action = recommended_action.unwrap_or(if risk_score >= 80 {
            "Evacuate to nearest shelter immediately"
        } else {
            "Avoid steep hillside roads and monitor local stream levels"
        });
        let message_body = format!(
            "🚨 LANDSAFE-NER ALERT\n\
             District: {district_name}\n\
             Hazard Index: {risk_level} ({risk_score}/100, Uncalibrated)\n\
             Action: {action}\n\
             Time: {time_str}\n\
             ⚠️ This is an AI prediction. Follow official NDMA/IMD advisories."
        );

        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut entry = json!({
            "id": format!("notif-{now_ms}-{seq}"),
            "phone_number": phone_number,
            "district": district_name,
            "risk_level": risk_level,
            "risk_score": risk_score,
            "message": message_body,
            "timestamp_ist": time_str,
            "created_at": Utc::now().to_rfc3339(),
        });

        if is_demo_delivery(settings) {
            if let Some(m) = entry.as_object_mut() {
                m.insert("status".into(), json!("DEMO_DELIVERED"));
                m.insert("gateway".into(), json!("In-Memory Simulation (Demo Mode)"));
            }
            self.append_log(entry.clone()).await;
            return entry;
        }

        let url = format!(
            "{}/Accounts/{}/Messages.json",
            self.twilio_base_url.trim_end_matches('/'),
            settings.twilio_account_sid
        );
        let resp_res = self
            .client
            .post(&url)
            .basic_auth(
                &settings.twilio_account_sid,
                Some(&settings.twilio_auth_token),
            )
            .form(&[
                ("To", phone_number),
                ("From", settings.twilio_phone_number.as_str()),
                ("Body", message_body.as_str()),
            ])
            .send()
            .await;

        match resp_res {
            Ok(resp) if resp.status().is_success() => {
                let sid = resp
                    .json::<Value>()
                    .await
                    .ok()
                    .and_then(|v| v.get("sid").and_then(Value::as_str).map(|s| s.to_string()));
                if let Some(m) = entry.as_object_mut() {
                    m.insert("status".into(), json!("SENT"));
                    m.insert("gateway_sid".into(), json!(sid));
                }
            }
            Ok(resp) => {
                let status = resp.status().as_u16();
                let txt = resp.text().await.unwrap_or_default();
                if let Some(m) = entry.as_object_mut() {
                    m.insert("status".into(), json!("FAILED"));
                    m.insert(
                        "error".into(),
                        json!(format!("Twilio HTTP {status}: {txt}")),
                    );
                }
            }
            Err(e) => {
                if let Some(m) = entry.as_object_mut() {
                    m.insert("status".into(), json!("FAILED"));
                    m.insert("error".into(), json!(e.to_string()));
                }
            }
        }
        self.append_log(entry.clone()).await;
        entry
    }

    pub async fn send_test_alert(
        &self,
        settings: &Settings,
        phone_number: &str,
        district: Option<&str>,
    ) -> Value {
        self.send_sms_alert(
            settings,
            phone_number,
            district.unwrap_or("Wayanad"),
            "Critical",
            85,
            Some("TEST ALERT: Move to high ground if emergency is active."),
        )
        .await
    }

    /// Sends a one-time code. Never added to the public notification log.
    pub async fn send_code(
        &self,
        settings: &Settings,
        phone_number: &str,
        code: &str,
    ) -> Result<(), AppError> {
        if is_demo_delivery(settings) {
            tracing::info!(
                "DEMO unsubscribe code for {}: {code}",
                mask_phone(phone_number)
            );
            return Ok(());
        }
        let url = format!(
            "{}/Accounts/{}/Messages.json",
            self.twilio_base_url.trim_end_matches('/'),
            settings.twilio_account_sid
        );
        let body = format!("LANDSAFE-NER unsubscribe code: {code}");
        let resp = self
            .client
            .post(&url)
            .basic_auth(
                &settings.twilio_account_sid,
                Some(&settings.twilio_auth_token),
            )
            .form(&[
                ("To", phone_number),
                ("From", settings.twilio_phone_number.as_str()),
                ("Body", body.as_str()),
            ])
            .send()
            .await
            .map_err(|e| AppError::internal(format!("SMS error: {e}")))?;
        if !resp.status().is_success() {
            return Err(AppError::internal("SMS could not be sent.".to_string()));
        }
        Ok(())
    }

    async fn append_log(&self, entry: Value) {
        let mut guard = self.log.lock().await;
        guard.push_back(entry);
        while guard.len() > 50 {
            guard.pop_front();
        }
    }
}
