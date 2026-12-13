//! Central configuration and documented source cadences for LANDSAFE-NER.

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;
use std::sync::LazyLock;

pub const ADVISORY_NOTICE: &str =
    "ADVISORY ONLY. LANDSAFE-NER is an academic, non-commercial monitoring aid. \
It is not an official warning system and carries no authority. \
The India Meteorological Department (IMD), the National Disaster Management \
Authority (NDMA) and the National Center for Seismology (NCS) are the sole \
official sources for warnings and emergency instructions. \
Always follow IMD/NDMA/NCS guidance over anything shown here.";

pub const ADVISORY_HEADER_VALUE: &str =
    "Advisory only. IMD, NDMA and NCS are the official authorities.";

pub const FRESH_MULTIPLIER: i64 = 1;
pub const RECENT_MULTIPLIER: i64 = 2;
pub const AGING_MULTIPLIER: i64 = 6;

#[derive(Debug, Clone, Copy)]
pub struct SourceCadenceInfo {
    pub cadence_s: i64,
    pub liveness: &'static str,
    pub pass_based: bool,
    pub licence: &'static str,
    pub verified: bool,
}

pub static SOURCE_CADENCE: LazyLock<HashMap<&'static str, SourceCadenceInfo>> =
    LazyLock::new(|| {
        HashMap::from([
            (
                "open_meteo",
                SourceCadenceInfo {
                    cadence_s: 3600,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: false,
                    licence: "Open-Meteo free tier, non-commercial",
                    verified: true,
                },
            ),
            (
                "insat_3d_qpe",
                SourceCadenceInfo {
                    cadence_s: 1800,
                    liveness: "NEAR_REAL_TIME",
                    pass_based: false,
                    licence: "MOSDAC research-only",
                    verified: true,
                },
            ),
            (
                "gpm_imerg",
                SourceCadenceInfo {
                    cadence_s: 1800,
                    liveness: "NEAR_REAL_TIME",
                    pass_based: false,
                    licence: "NASA open data",
                    verified: true,
                },
            ),
            (
                "firms",
                SourceCadenceInfo {
                    cadence_s: 10800,
                    liveness: "NEAR_REAL_TIME",
                    pass_based: false,
                    licence: "NASA FIRMS open data",
                    verified: true,
                },
            ),
            (
                "usgs_fdsn",
                SourceCadenceInfo {
                    cadence_s: 300,
                    liveness: "NEAR_REAL_TIME",
                    pass_based: false,
                    licence: "USGS public domain",
                    verified: true,
                },
            ),
            (
                "nisar_ssar",
                SourceCadenceInfo {
                    cadence_s: 12 * 86400,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: true,
                    licence: "India Space Policy 2023 open data",
                    verified: false,
                },
            ),
            (
                "sentinel1",
                SourceCadenceInfo {
                    cadence_s: 6 * 86400,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: true,
                    licence: "Copernicus free and open",
                    verified: true,
                },
            ),
            (
                "resourcesat_liss",
                SourceCadenceInfo {
                    cadence_s: 5 * 86400,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: true,
                    licence: "Bhoonidhi free tier",
                    verified: false,
                },
            ),
            (
                "sentinel2",
                SourceCadenceInfo {
                    cadence_s: 5 * 86400,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: true,
                    licence: "Copernicus free and open",
                    verified: true,
                },
            ),
            (
                "copernicus_dem_glo30",
                SourceCadenceInfo {
                    cadence_s: 365 * 86400,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: true,
                    licence: "Copernicus free and open",
                    verified: false,
                },
            ),
            (
                "nasa_coolr",
                SourceCadenceInfo {
                    cadence_s: 30 * 86400,
                    liveness: "LATEST_AVAILABLE",
                    pass_based: true,
                    licence: "NASA open data",
                    verified: false,
                },
            ),
        ])
    });

pub static SOURCE_ID_ALIASES: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    HashMap::from([
        ("open_meteo", "open_meteo"),
        ("mosdac_insat3d_qpe", "insat_3d_qpe"),
        ("insat_3d_qpe", "insat_3d_qpe"),
        ("nasa_gpm_imerg", "gpm_imerg"),
        ("gpm_imerg", "gpm_imerg"),
        ("nasa_firms", "firms"),
        ("firms", "firms"),
        ("usgs_fdsn", "usgs_fdsn"),
        ("copernicus_s1_sar", "sentinel1"),
        ("sentinel1", "sentinel1"),
        ("copernicus_s2_optical", "sentinel2"),
        ("sentinel2", "sentinel2"),
        ("nisar_ssar", "nisar_ssar"),
        ("resourcesat_liss", "resourcesat_liss"),
        ("copernicus_dem_glo30", "copernicus_dem_glo30"),
        ("nasa_coolr", "nasa_coolr"),
    ])
});

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LandsafeMode {
    Production,
    Demo,
}

impl LandsafeMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Production => "production",
            Self::Demo => "demo",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub project_name: String,
    pub api_v1_str: String,
    pub landsafe_mode: LandsafeMode,
    pub database_url: String,
    pub cors_origins: String,
    pub cors_origin_regex: String,
    pub admin_api_key: String,
    pub self_ping_url: String,
    pub open_meteo_base_url: String,
    pub open_meteo_timeout_s: u64,
    pub open_meteo_retries: u32,
    pub open_meteo_daily_call_budget: u32,
    pub nasa_gibs_wmts_url: String,
    pub scheduler_autostart: bool,
    pub earthdata_username: String,
    pub earthdata_password: String,
    pub earthdata_token: String,
    pub mosdac_username: String,
    pub mosdac_password: String,
    pub mosdac_auth_token: String,
    pub nasa_firms_map_key: String,
    pub cdse_client_id: String,
    pub cdse_client_secret: String,
    pub llm_provider: String,
    pub llm_api_key: String,
    pub llm_model: String,
    pub llm_temperature: f64,
    pub twilio_account_sid: String,
    pub twilio_auth_token: String,
    pub twilio_phone_number: String,
    pub notification_demo_mode: bool,
    pub bhoonidhi_api_key: String,
    pub bhoonidhi_user_id: String,
    pub bhoonidhi_password: String,
    pub jwt_secret_key: String,
    pub alert_admin_key: String,
    pub enable_keep_alive: bool,
    pub prototype_disclaimer: String,
    pub data_dir: PathBuf,
    pub models_dir: PathBuf,
    pub port: u16,
}

impl Settings {
    /// Load configuration from `.env` (if present) and process environment variables.
    pub fn from_env() -> Self {
        let _ = dotenvy::dotenv();

        let raw_db = env_or("DATABASE_URL", "sqlite://landsafe.db");
        let database_url = normalize_database_url(&raw_db);

        let llm_api_key = first_non_empty(&[
            env_or("LLM_API_KEY", ""),
            env_or("GEMINI_API_KEY", ""),
            env_or("OPENAI_API_KEY", ""),
            env_or("OPENROUTER_API_KEY", ""),
        ]);

        let mode_raw = env_or("LANDSAFE_MODE", "production").to_ascii_lowercase();
        let landsafe_mode = if mode_raw == "demo" {
            LandsafeMode::Demo
        } else {
            LandsafeMode::Production
        };

        let port = env::var("PORT")
            .ok()
            .and_then(|v| v.parse::<u16>().ok())
            .unwrap_or(8000);

        Self {
            project_name: "LANDSAFE-NER".to_string(),
            api_v1_str: "/api".to_string(),
            landsafe_mode,
            database_url,
            cors_origins: env_or(
                "CORS_ORIGINS",
                "http://localhost:5173,http://127.0.0.1:5173,https://ai-land-slide-alert.vercel.app",
            ),
            cors_origin_regex: env_or("CORS_ORIGIN_REGEX", ""),
            admin_api_key: env_or("ADMIN_API_KEY", ""),
            self_ping_url: env_or("RENDER_EXTERNAL_URL", ""),
            open_meteo_base_url: env_or(
                "OPEN_METEO_BASE_URL",
                "https://api.open-meteo.com/v1",
            ),
            open_meteo_timeout_s: env_or("OPEN_METEO_TIMEOUT_S", "15")
                .parse()
                .unwrap_or(15),
            open_meteo_retries: env_or("OPEN_METEO_RETRIES", "2").parse().unwrap_or(2),
            open_meteo_daily_call_budget: env_or("OPEN_METEO_DAILY_CALL_BUDGET", "10000")
                .parse()
                .unwrap_or(10000),
            nasa_gibs_wmts_url: env_or(
                "NASA_GIBS_WMTS_URL",
                "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best",
            ),
            scheduler_autostart: parse_bool_env("SCHEDULER_AUTOSTART", true),
            earthdata_username: env_or("EARTHDATA_USERNAME", ""),
            earthdata_password: env_or("EARTHDATA_PASSWORD", ""),
            earthdata_token: env_or("EARTHDATA_TOKEN", ""),
            mosdac_username: env_or("MOSDAC_USERNAME", ""),
            mosdac_password: env_or("MOSDAC_PASSWORD", ""),
            mosdac_auth_token: env_or("MOSDAC_AUTH_TOKEN", ""),
            nasa_firms_map_key: env_or("NASA_FIRMS_MAP_KEY", ""),
            cdse_client_id: env_or("CDSE_CLIENT_ID", ""),
            cdse_client_secret: env_or("CDSE_CLIENT_SECRET", ""),
            llm_provider: env_or("LLM_PROVIDER", "gemini"),
            llm_api_key,
            llm_model: env_or("LLM_MODEL", "gemini-1.5-flash"),
            llm_temperature: env_or("LLM_TEMPERATURE", "0.2")
                .parse()
                .unwrap_or(0.2),
            twilio_account_sid: env_or("TWILIO_ACCOUNT_SID", ""),
            twilio_auth_token: env_or("TWILIO_AUTH_TOKEN", ""),
            twilio_phone_number: env_or("TWILIO_PHONE_NUMBER", ""),
            notification_demo_mode: parse_bool_env("NOTIFICATION_DEMO_MODE", true),
            bhoonidhi_api_key: env_or("BHOONIDHI_API_KEY", ""),
            bhoonidhi_user_id: env_or("BHOONIDHI_USER_ID", ""),
            bhoonidhi_password: env_or("BHOONIDHI_PASSWORD", ""),
            jwt_secret_key: env_or("JWT_SECRET_KEY", ""),
            alert_admin_key: env_or("ALERT_ADMIN_KEY", ""),
            enable_keep_alive: parse_bool_env("ENABLE_KEEP_ALIVE", false),
            prototype_disclaimer: ADVISORY_NOTICE.to_string(),
            data_dir: PathBuf::from(env_or("LANDSAFE_DATA_DIR", "data")),
            models_dir: PathBuf::from(env_or("LANDSAFE_MODELS_DIR", "models")),
            port,
        }
    }

    pub fn cors_origin_list(&self) -> Vec<String> {
        self.cors_origins
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    }

    pub fn is_postgres(&self) -> bool {
        self.database_url.starts_with("postgres://")
            || self.database_url.starts_with("postgresql://")
    }
}

/// Normalize database URLs from Python/Neon/Render conventions into `sqlx`-compatible DSNs.
pub fn normalize_database_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("postgres://") {
        format!("postgresql://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("postgresql+psycopg2://") {
        format!("postgresql://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("postgresql+psycopg://") {
        format!("postgresql://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("sqlite:///") {
        format!("sqlite://{rest}")
    } else {
        trimmed.to_string()
    }
}

pub fn is_source_verified(canonical_key: &str) -> bool {
    SOURCE_CADENCE
        .get(canonical_key)
        .is_some_and(|cfg| cfg.verified)
}

fn env_or(key: &str, default: &str) -> String {
    env::var(key).unwrap_or_else(|_| default.to_string())
}

fn first_non_empty(vals: &[String]) -> String {
    vals.iter()
        .find(|v| !v.trim().is_empty())
        .cloned()
        .unwrap_or_default()
}

fn parse_bool_env(key: &str, default: bool) -> bool {
    match env::var(key) {
        Ok(val) => matches!(
            val.trim().to_ascii_lowercase().as_str(),
            "true" | "1" | "yes"
        ),
        Err(_) => default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_postgres_and_sqlite_urls() {
        assert_eq!(
            normalize_database_url("  postgres://u:p@host:5432/db?sslmode=require  "),
            "postgresql://u:p@host:5432/db?sslmode=require"
        );
        assert_eq!(
            normalize_database_url("postgresql+psycopg2://u:p@host/db"),
            "postgresql://u:p@host/db"
        );
        assert_eq!(
            normalize_database_url("postgresql://u:p@host/db"),
            "postgresql://u:p@host/db"
        );
        assert_eq!(
            normalize_database_url("sqlite:///./landsafe.db"),
            "sqlite://./landsafe.db"
        );
    }

    #[test]
    fn pending_verification_blocks_unverified_sources() {
        assert!(is_source_verified("open_meteo"));
        assert!(is_source_verified("gpm_imerg"));
        assert!(!is_source_verified("nisar_ssar"));
        assert!(!is_source_verified("copernicus_dem_glo30"));
    }
}
