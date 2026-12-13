//! API request & response schemas matching `backend/app/models/schema.py` field-for-field.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::AppError;

pub fn normalize_phone(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if trimmed.len() < 7 || trimmed.len() > 20 {
        return Err(AppError::UnprocessableEntity(
            "Invalid phone number".to_string(),
        ));
    }
    let parsed = phonenumber::parse(Some(phonenumber::country::Id::IN), trimmed)
        .map_err(|_| AppError::UnprocessableEntity("Invalid phone number".to_string()))?;
    if !phonenumber::is_valid(&parsed) {
        return Err(AppError::UnprocessableEntity(
            "Invalid phone number".to_string(),
        ));
    }
    Ok(parsed.format().mode(phonenumber::Mode::E164).to_string())
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct KeyRiskFactors {
    pub heavy_rainfall: Option<i64>,
    pub steep_slope: Option<i64>,
    pub land_cover_change: Option<i64>,
    pub historical_landslide: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocationResponse {
    pub id: i64,
    pub name: String,
    pub state: String,
    pub district: Option<String>,
    pub coverage_tier: Option<String>,
    pub has_prediction: Option<bool>,
    pub latitude: f64,
    pub longitude: f64,
    pub elevation: f64,
    pub slope: f64,
    pub aspect: Option<String>,
    pub soil_type: Option<String>,
    pub geology: Option<String>,
    pub land_cover: Option<String>,
    pub distance_road: Option<f64>,
    pub distance_river: Option<f64>,
    pub historical_landslides: Option<i64>,
    pub image_url: Option<String>,
    pub hazard_index: Option<f64>,
    pub risk_category: Option<String>,
    pub flood_risk_category: Option<String>,
    pub snow_cover_pct: Option<f64>,
    pub snowmelt_rate: Option<f64>,
    pub bare_soil_pct: Option<f64>,
    pub vegetation_index: Option<f64>,
    pub farm_change_flag: Option<bool>,
    pub flood_extent_flag: Option<bool>,
    pub rainfall_24h: Option<f64>,
    pub key_risk_factors: Option<KeyRiskFactors>,
    pub satellite_source: Option<String>,
    pub data_status: String,
    pub provenance: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StateDistrictHierarchyItem {
    pub state: String,
    pub districts: Vec<String>,
    pub total_locations: usize,
    pub hazard_monitoring_active: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PredictRequest {
    pub latitude: f64,
    pub longitude: f64,
    pub elevation: f64,
    pub slope: f64,
    pub rainfall_1h: f64,
    pub rainfall_24h: f64,
    pub rainfall_7d_cumulative: f64,
    pub rainfall_intensity: f64,
    #[serde(default = "default_soil_type")]
    pub soil_type: String,
    #[serde(default = "default_geology")]
    pub geology: String,
    #[serde(default = "default_land_cover")]
    pub land_cover: String,
    #[serde(default = "default_aspect")]
    pub aspect: String,
    #[serde(default = "default_distance_road")]
    pub distance_road: f64,
    #[serde(default = "default_distance_river")]
    pub distance_river: f64,
    #[serde(default = "default_hist_landslides")]
    pub historical_landslides: i64,
    #[serde(default)]
    pub snow_cover_pct: f64,
    #[serde(default)]
    pub snowmelt_rate: f64,
    #[serde(default = "default_bare_soil")]
    pub bare_soil_pct: f64,
    #[serde(default = "default_vegetation")]
    pub vegetation_index: f64,
    #[serde(default)]
    pub farm_change_flag: bool,
    #[serde(default)]
    pub flood_extent_flag: bool,
}

fn default_soil_type() -> String {
    "Loam".to_string()
}
fn default_geology() -> String {
    "Phyllite & Schist".to_string()
}
fn default_land_cover() -> String {
    "Dense Forest".to_string()
}
fn default_aspect() -> String {
    "N".to_string()
}
fn default_distance_road() -> f64 {
    150.0
}
fn default_distance_river() -> f64 {
    400.0
}
fn default_hist_landslides() -> i64 {
    2
}
fn default_bare_soil() -> f64 {
    20.0
}
fn default_vegetation() -> f64 {
    0.60
}

impl PredictRequest {
    pub fn validate(&self) -> Result<(), AppError> {
        let checks = [
            ("latitude", self.latitude, -90.0, 90.0),
            ("longitude", self.longitude, -180.0, 180.0),
            ("elevation", self.elevation, -500.0, 9000.0),
            ("slope", self.slope, 0.0, 90.0),
            ("rainfall_1h", self.rainfall_1h, 0.0, f64::INFINITY),
            ("rainfall_24h", self.rainfall_24h, 0.0, f64::INFINITY),
            (
                "rainfall_7d_cumulative",
                self.rainfall_7d_cumulative,
                0.0,
                f64::INFINITY,
            ),
            (
                "rainfall_intensity",
                self.rainfall_intensity,
                0.0,
                f64::INFINITY,
            ),
            (
                "distance_road",
                self.distance_road,
                f64::NEG_INFINITY,
                f64::INFINITY,
            ),
            (
                "distance_river",
                self.distance_river,
                f64::NEG_INFINITY,
                f64::INFINITY,
            ),
            (
                "snow_cover_pct",
                self.snow_cover_pct,
                f64::NEG_INFINITY,
                f64::INFINITY,
            ),
            (
                "snowmelt_rate",
                self.snowmelt_rate,
                f64::NEG_INFINITY,
                f64::INFINITY,
            ),
            (
                "bare_soil_pct",
                self.bare_soil_pct,
                f64::NEG_INFINITY,
                f64::INFINITY,
            ),
            (
                "vegetation_index",
                self.vegetation_index,
                f64::NEG_INFINITY,
                f64::INFINITY,
            ),
        ];
        for (name, val, min_v, max_v) in checks {
            if !val.is_finite() {
                return Err(AppError::UnprocessableEntity(format!(
                    "Input field '{name}' must be a finite number"
                )));
            }
            if val < min_v || val > max_v {
                return Err(AppError::UnprocessableEntity(format!(
                    "Input field '{name}' out of range [{min_v}, {max_v}]"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimulationRequest {
    pub location_id: Option<i64>,
    #[serde(default)]
    pub rainfall_24h_delta: f64,
    pub slope_override: Option<f64>,
    pub snowmelt_rate_override: Option<f64>,
    pub bare_soil_pct_override: Option<f64>,
    pub farm_change_flag_override: Option<bool>,
}

impl SimulationRequest {
    pub fn validate(&self) -> Result<(), AppError> {
        for (name, v) in [
            ("rainfall_24h_delta", Some(self.rainfall_24h_delta)),
            ("slope_override", self.slope_override),
            ("snowmelt_rate_override", self.snowmelt_rate_override),
            ("bare_soil_pct_override", self.bare_soil_pct_override),
        ] {
            if let Some(val) = v {
                if !val.is_finite() {
                    return Err(AppError::UnprocessableEntity(format!(
                        "Input field '{name}' must be a finite number"
                    )));
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct SimulateWhatIfRequest {
    #[serde(default = "default_whatif_rain")]
    pub rainfall_intensity: f64,
    #[serde(default = "default_whatif_soil")]
    pub soil_moisture: f64,
    #[serde(default = "default_whatif_slope")]
    pub slope: f64,
    #[serde(default)]
    pub earthquake_magnitude: f64,
    #[serde(default = "default_whatif_veg")]
    pub vegetation_cover: f64,
    #[serde(default = "default_whatif_dur")]
    pub duration: f64,
    pub location_id: Option<i64>,
}

fn default_whatif_rain() -> f64 {
    80.0
}
fn default_whatif_soil() -> f64 {
    50.0
}
fn default_whatif_slope() -> f64 {
    30.0
}
fn default_whatif_veg() -> f64 {
    50.0
}
fn default_whatif_dur() -> f64 {
    24.0
}

impl SimulateWhatIfRequest {
    pub fn validate(&self) -> Result<(), AppError> {
        let checks = [
            ("rainfall_intensity", self.rainfall_intensity, 0.0, 600.0),
            ("soil_moisture", self.soil_moisture, 0.0, 100.0),
            ("slope", self.slope, 0.0, 90.0),
            ("earthquake_magnitude", self.earthquake_magnitude, 0.0, 10.0),
            ("vegetation_cover", self.vegetation_cover, 0.0, 100.0),
            ("duration", self.duration, 1.0, 120.0),
        ];
        for (name, val, min_v, max_v) in checks {
            if !val.is_finite() || val < min_v || val > max_v {
                return Err(AppError::UnprocessableEntity(format!(
                    "Input field '{name}' must be a finite value in [{min_v}, {max_v}]"
                )));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct NotificationSubscribeRequest {
    pub phone_number: String,
    pub district: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NotificationTestRequest {
    pub phone_number: String,
    pub district: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct NotificationUnsubscribeRequest {
    pub phone_number: String,
    #[serde(default)]
    pub code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertCreateRequest {
    pub location_id: i64,
    pub location_name: Option<String>,
    pub state: Option<String>,
    pub district: Option<String>,
    #[serde(default = "default_hazard_type")]
    pub hazard_type: String,
    #[serde(default = "default_severity")]
    pub severity: String,
    pub title: String,
    pub message: String,
}

fn default_hazard_type() -> String {
    "Landslide".to_string()
}
fn default_severity() -> String {
    "ADVISORY".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertItem {
    pub id: i64,
    pub location_id: i64,
    pub location_name: String,
    pub state: String,
    pub district: Option<String>,
    pub hazard_type: String,
    pub severity: String,
    pub title: String,
    pub message: String,
    pub created_at: String,
    pub is_active: bool,
    pub is_read: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct AssistantChatRequest {
    pub message: String,
    pub current_location: Option<HashMap<String, Value>>,
    #[serde(default)]
    pub history: Vec<HashMap<String, String>>,
}

impl AssistantChatRequest {
    pub fn validate(&self) -> Result<String, AppError> {
        let trimmed = self.message.trim();
        if trimmed.is_empty() {
            return Err(AppError::UnprocessableEntity(
                "Message cannot be empty or whitespace-only".to_string(),
            ));
        }
        Ok(trimmed.to_string())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantChatResponse {
    pub reply: String,
    pub sources: Vec<String>,
    pub tools_used: Vec<String>,
    pub timestamp_ist: String,
    pub context_location: Option<Value>,
    pub advisory: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phone_normalization_validates_indian_and_e164_numbers() {
        assert_eq!(
            normalize_phone("9876543210").expect("valid"),
            "+919876543210"
        );
        assert_eq!(
            normalize_phone("+91 98765 43210").expect("valid"),
            "+919876543210"
        );
        assert!(normalize_phone("abcdefgh").is_err());
        assert!(normalize_phone("12345678").is_err());
        assert!(normalize_phone("+1234567").is_err());
        assert!(normalize_phone("+91 12345").is_err());
    }

    #[test]
    fn assistant_chat_rejects_whitespace_only() {
        let req = AssistantChatRequest {
            message: "   \t\n ".to_string(),
            current_location: None,
            history: vec![],
        };
        assert!(req.validate().is_err());
    }
}
