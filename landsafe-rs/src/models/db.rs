//! Dual-backend (PostgreSQL + SQLite) async SQLx database layer.
//!
//! Uses PostgreSQL in production (Neon/Render) and SQLite for offline tests or local files.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{
    postgres::PgPoolOptions,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    PgPool, Row, SqlitePool,
};
use std::str::FromStr;

use crate::config::Settings;
use crate::error::AppError;

#[derive(Debug, Clone)]
pub enum DbPool {
    Postgres(PgPool),
    Sqlite(SqlitePool),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DistrictRow {
    pub id: i64,
    pub state_id: i64,
    pub state_name: String,
    pub name: String,
    pub lgd_code: Option<i64>,
    pub lgd_state_code: Option<i64>,
    pub tier: i32,
    pub physiography_zone: String,
    pub mean_elevation_m: f64,
    pub mean_slope_deg: f64,
    pub dominant_lithology: String,
    pub is_1893_seismic_zone: i32,
    pub latitude: f64,
    pub longitude: f64,
    pub geometry_status: String,
    pub terrain_provenance: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSourceRow {
    pub id: String,
    pub name: String,
    pub provider: String,
    pub cadence_minutes: i32,
    pub licence: String,
    pub api_endpoint: Option<String>,
    pub is_active: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceHealthRow {
    pub source_id: String,
    pub status: String,
    pub last_successful_fetch: Option<DateTime<Utc>>,
    pub last_attempt_status: Option<String>,
    pub consecutive_failures: i32,
    pub average_latency_ms: f64,
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherObsRow {
    pub id: i64,
    pub district_id: i64,
    pub source_id: String,
    pub observation_time: DateTime<Utc>,
    pub ingestion_time: Option<DateTime<Utc>>,
    pub temperature_c: Option<f64>,
    pub relative_humidity_pct: Option<f64>,
    pub wind_speed_kmh: Option<f64>,
    pub rainfall_1h_mm: Option<f64>,
    pub rainfall_24h_mm: Option<f64>,
    pub rainfall_7d_cumulative_mm: Option<f64>,
    pub antecedent_saturation_index: Option<f64>,
    pub quality_flag: String,
    pub is_forecast: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WeatherObsInsert {
    pub district_id: i64,
    pub source_id: String,
    pub observation_time: DateTime<Utc>,
    pub temperature_c: Option<f64>,
    pub relative_humidity_pct: Option<f64>,
    pub wind_speed_kmh: Option<f64>,
    pub rainfall_1h_mm: Option<f64>,
    pub rainfall_24h_mm: Option<f64>,
    pub rainfall_7d_cumulative_mm: Option<f64>,
    pub antecedent_saturation_index: Option<f64>,
    pub quality_flag: String,
    pub is_forecast: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HazardEventRow {
    pub id: String,
    pub hazard_type: String,
    pub event_time: DateTime<Utc>,
    pub magnitude: Option<f64>,
    pub depth_km: Option<f64>,
    pub latitude: f64,
    pub longitude: f64,
    pub district_id: Option<i64>,
    pub pga_estimate_g: Option<f64>,
    pub source: String,
    pub disclosure: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRow {
    pub id: i64,
    pub district_id: i64,
    pub district_name: Option<String>,
    pub state_name: Option<String>,
    pub hazard_type: String,
    pub severity: String,
    pub title: String,
    pub message_en: String,
    pub cap_identifier: String,
    pub is_active: bool,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub cooldown_until: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubscriberRow {
    pub id: i64,
    pub phone_number: String,
    pub district: String,
    pub name: String,
    pub is_active: bool,
    pub subscribed_at: DateTime<Utc>,
}

const SQLITE_SCHEMA_STATEMENTS: &[&str] = &[
    "CREATE TABLE IF NOT EXISTS states (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        name TEXT NOT NULL UNIQUE,
        lgd_code INTEGER UNIQUE,
        iso_code TEXT UNIQUE,
        state_type TEXT NOT NULL DEFAULT 'STATE',
        geom TEXT,
        created_at TEXT DEFAULT CURRENT_TIMESTAMP
    )",
    "CREATE TABLE IF NOT EXISTS districts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        state_id INTEGER NOT NULL REFERENCES states(id) ON DELETE RESTRICT,
        name TEXT NOT NULL,
        lgd_code INTEGER,
        lgd_state_code INTEGER,
        census_2011_code TEXT,
        tier INTEGER NOT NULL DEFAULT 1,
        physiography_zone TEXT NOT NULL DEFAULT 'ne_hills',
        mean_elevation_m REAL NOT NULL DEFAULT 1000.0,
        mean_slope_deg REAL NOT NULL DEFAULT 25.0,
        dominant_lithology TEXT NOT NULL DEFAULT 'lesser_himalaya',
        is_1893_seismic_zone INTEGER NOT NULL DEFAULT 5,
        latitude REAL NOT NULL,
        longitude REAL NOT NULL,
        geometry_status TEXT NOT NULL DEFAULT 'AVAILABLE',
        terrain_provenance TEXT NOT NULL DEFAULT 'ESTIMATED / HEURISTIC — pending Copernicus GLO-30 DEM ingestion (see ARCHITECTURE.md)',
        headquarters TEXT,
        geom TEXT,
        centroid TEXT,
        boundary_source TEXT DEFAULT 'Local Government Directory (LGD) / Survey of India',
        licence TEXT DEFAULT 'Open Government Data (OGD) India',
        created_at TEXT DEFAULT CURRENT_TIMESTAMP
    )",
    "CREATE INDEX IF NOT EXISTS idx_district_state_name ON districts (state_id, name)",
    "CREATE INDEX IF NOT EXISTS idx_district_lgd_code ON districts (lgd_code)",
    "CREATE TABLE IF NOT EXISTS grid_cells (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
        cell_code TEXT NOT NULL UNIQUE,
        resolution_m REAL DEFAULT 1000.0,
        elevation_m REAL,
        slope_deg REAL,
        geom TEXT
    )",
    "CREATE TABLE IF NOT EXISTS data_sources (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        provider TEXT NOT NULL,
        cadence_minutes INTEGER NOT NULL,
        licence TEXT NOT NULL,
        api_endpoint TEXT,
        is_active INTEGER DEFAULT 1
    )",
    "CREATE TABLE IF NOT EXISTS source_health (
        source_id TEXT PRIMARY KEY REFERENCES data_sources(id) ON DELETE CASCADE,
        status TEXT NOT NULL DEFAULT 'FRESH',
        last_successful_fetch TEXT,
        last_attempt_status TEXT,
        consecutive_failures INTEGER DEFAULT 0,
        average_latency_ms REAL DEFAULT 0.0,
        updated_at TEXT DEFAULT CURRENT_TIMESTAMP
    )",
    "CREATE TABLE IF NOT EXISTS weather_observations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
        source_id TEXT NOT NULL REFERENCES data_sources(id) ON DELETE RESTRICT,
        observation_time TEXT NOT NULL,
        ingestion_time TEXT DEFAULT CURRENT_TIMESTAMP,
        temperature_c REAL,
        relative_humidity_pct REAL,
        wind_speed_kmh REAL,
        rainfall_1h_mm REAL,
        rainfall_24h_mm REAL,
        rainfall_7d_cumulative_mm REAL,
        antecedent_saturation_index REAL,
        quality_flag TEXT DEFAULT 'NOMINAL',
        is_forecast INTEGER DEFAULT 0,
        UNIQUE (district_id, source_id, observation_time, is_forecast)
    )",
    "CREATE INDEX IF NOT EXISTS idx_weather_district_obs_time ON weather_observations (district_id, observation_time)",
    "CREATE TABLE IF NOT EXISTS satellite_observations (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
        source_id TEXT NOT NULL REFERENCES data_sources(id) ON DELETE RESTRICT,
        granule_id TEXT NOT NULL,
        capture_time TEXT NOT NULL,
        snow_cover_fraction REAL,
        snowmelt_mm_day REAL,
        bare_soil_index REAL,
        ndvi REAL,
        sar_inundation_km2 REAL,
        cloud_cover_pct REAL,
        raster_s3_path TEXT,
        quality_flag TEXT DEFAULT 'NOMINAL'
    )",
    "CREATE TABLE IF NOT EXISTS hazard_events (
        id TEXT PRIMARY KEY,
        hazard_type TEXT NOT NULL,
        event_time TEXT NOT NULL,
        magnitude REAL,
        depth_km REAL,
        latitude REAL NOT NULL,
        longitude REAL NOT NULL,
        epicenter TEXT,
        district_id INTEGER REFERENCES districts(id) ON DELETE SET NULL,
        pga_estimate_g REAL,
        source TEXT NOT NULL,
        disclosure TEXT
    )",
    "CREATE TABLE IF NOT EXISTS model_versions (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        hazard_type TEXT NOT NULL,
        description TEXT,
        trained_at TEXT DEFAULT CURRENT_TIMESTAMP,
        features_used TEXT,
        metrics TEXT,
        is_active INTEGER DEFAULT 1
    )",
    "CREATE TABLE IF NOT EXISTS risk_assessments (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
        model_version_id TEXT NOT NULL REFERENCES model_versions(id) ON DELETE RESTRICT,
        calculated_at TEXT DEFAULT CURRENT_TIMESTAMP,
        factor_of_safety REAL,
        susceptibility_score REAL,
        trigger_score REAL,
        composite_hazard_index REAL NOT NULL,
        hazard_level TEXT NOT NULL,
        model_uncertainty REAL,
        linear_shap_factors TEXT,
        glof_risk_level TEXT,
        flash_flood_level TEXT,
        input_quality_flag TEXT DEFAULT 'NOMINAL'
    )",
    "CREATE TABLE IF NOT EXISTS predictions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
        model_version_id TEXT NOT NULL REFERENCES model_versions(id) ON DELETE RESTRICT,
        predicted_at TEXT DEFAULT CURRENT_TIMESTAMP,
        landslide_probability REAL,
        risk_category TEXT NOT NULL,
        flood_probability REAL,
        flood_category TEXT,
        top_factors TEXT,
        is_simulated INTEGER DEFAULT 0
    )",
    "CREATE TABLE IF NOT EXISTS alerts (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
        hazard_type TEXT NOT NULL,
        severity TEXT NOT NULL,
        title TEXT NOT NULL,
        message_en TEXT NOT NULL,
        message_hi TEXT,
        message_bn TEXT,
        message_as TEXT,
        message_ml TEXT,
        cap_identifier TEXT NOT NULL UNIQUE,
        is_active INTEGER DEFAULT 1,
        issued_at TEXT DEFAULT CURRENT_TIMESTAMP,
        expires_at TEXT NOT NULL,
        cooldown_until TEXT NOT NULL
    )",
    "CREATE TABLE IF NOT EXISTS subscribers (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        phone_number TEXT NOT NULL UNIQUE,
        district TEXT NOT NULL DEFAULT 'All Districts',
        name TEXT NOT NULL DEFAULT 'Citizen',
        is_active INTEGER NOT NULL DEFAULT 1,
        subscribed_at TEXT DEFAULT CURRENT_TIMESTAMP
    )",
    "CREATE TABLE IF NOT EXISTS reports (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        scope TEXT NOT NULL,
        scope_id INTEGER,
        title TEXT NOT NULL,
        generated_at TEXT DEFAULT CURRENT_TIMESTAMP,
        report_data TEXT NOT NULL,
        pdf_path TEXT,
        disclaimer TEXT NOT NULL
    )",
];

fn parse_dt_opt(raw: Option<String>) -> Option<DateTime<Utc>> {
    raw.and_then(|s| parse_dt(&s).ok())
}

fn parse_dt(raw: &str) -> Result<DateTime<Utc>, AppError> {
    if let Ok(dt) = DateTime::parse_from_rfc3339(raw) {
        return Ok(dt.with_timezone(&Utc));
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S") {
        return Ok(naive.and_utc());
    }
    if let Ok(naive) = chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f") {
        return Ok(naive.and_utc());
    }
    Err(AppError::internal(format!("Unparseable timestamp '{raw}'")))
}

#[derive(Debug, Clone)]
pub struct NewAlertParams<'a> {
    pub district_id: i64,
    pub hazard_type: &'a str,
    pub sev_upper: &'a str,
    pub title: &'a str,
    pub message_en: &'a str,
    pub cap_identifier: &'a str,
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub cooldown_until: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct NewSatelliteObs<'a> {
    pub district_id: i64,
    pub source_id: &'a str,
    pub granule_id: &'a str,
    pub capture_time: DateTime<Utc>,
    pub snow_cover_fraction: Option<f64>,
    pub snowmelt_mm_day: Option<f64>,
    pub bare_soil_index: Option<f64>,
    pub ndvi: Option<f64>,
    pub sar_inundation_km2: Option<f64>,
    pub quality_flag: &'a str,
}

impl DbPool {
    pub async fn connect(settings: &Settings) -> Result<Self, AppError> {
        if settings.is_postgres() {
            let pool = PgPoolOptions::new()
                .max_connections(5)
                .test_before_acquire(true)
                .connect(&settings.database_url)
                .await
                .map_err(|e| AppError::internal(format!("Postgres connect error: {e}")))?;
            Ok(Self::Postgres(pool))
        } else {
            let opts = SqliteConnectOptions::from_str(&settings.database_url)
                .map_err(|e| AppError::internal(format!("SQLite URL error: {e}")))?
                .create_if_missing(true);
            let pool = SqlitePoolOptions::new()
                .max_connections(5)
                .connect_with(opts)
                .await
                .map_err(|e| AppError::internal(format!("SQLite connect error: {e}")))?;
            Ok(Self::Sqlite(pool))
        }
    }

    pub async fn in_memory_sqlite() -> Result<Self, AppError> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .map_err(|e| AppError::internal(format!("SQLite memory error: {e}")))?;
        let db = Self::Sqlite(pool);
        db.init_schema().await?;
        Ok(db)
    }

    pub async fn init_schema(&self) -> Result<(), AppError> {
        match self {
            Self::Postgres(pool) => {
                sqlx::migrate!("./migrations")
                    .run(pool)
                    .await
                    .map_err(|e| AppError::internal(format!("Postgres migration error: {e}")))?;
                Ok(())
            }
            Self::Sqlite(pool) => {
                for stmt in SQLITE_SCHEMA_STATEMENTS {
                    sqlx::query(*stmt).execute(pool).await?;
                }
                Ok(())
            }
        }
    }

    pub async fn ping(&self) -> bool {
        match self {
            Self::Postgres(pool) => sqlx::query("SELECT 1").execute(pool).await.is_ok(),
            Self::Sqlite(pool) => sqlx::query("SELECT 1").execute(pool).await.is_ok(),
        }
    }

    pub async fn upsert_state(
        &self,
        name: &str,
        lgd_code: Option<i64>,
        iso_code: Option<&str>,
        state_type: &str,
    ) -> Result<i64, AppError> {
        match self {
            Self::Postgres(pool) => {
                let row = sqlx::query(
                    "INSERT INTO states (name, lgd_code, iso_code, state_type)
                     VALUES ($1, $2, $3, $4)
                     ON CONFLICT (name) DO UPDATE
                     SET lgd_code = COALESCE(EXCLUDED.lgd_code, states.lgd_code),
                         iso_code = COALESCE(EXCLUDED.iso_code, states.iso_code),
                         state_type = EXCLUDED.state_type
                     RETURNING id",
                )
                .bind(name)
                .bind(lgd_code.map(|v| v as i32))
                .bind(iso_code)
                .bind(state_type)
                .fetch_one(pool)
                .await?;
                let id: i32 = row.try_get("id")?;
                Ok(id as i64)
            }
            Self::Sqlite(pool) => {
                sqlx::query(
                    "INSERT INTO states (name, lgd_code, iso_code, state_type)
                     VALUES ($1, $2, $3, $4)
                     ON CONFLICT (name) DO UPDATE
                     SET lgd_code = COALESCE(excluded.lgd_code, states.lgd_code),
                         iso_code = COALESCE(excluded.iso_code, states.iso_code),
                         state_type = excluded.state_type",
                )
                .bind(name)
                .bind(lgd_code)
                .bind(iso_code)
                .bind(state_type)
                .execute(pool)
                .await?;
                let row = sqlx::query("SELECT id FROM states WHERE name = $1")
                    .bind(name)
                    .fetch_one(pool)
                    .await?;
                let id: i64 = row.try_get("id")?;
                Ok(id)
            }
        }
    }

    pub async fn upsert_district(&self, d: &DistrictRow) -> Result<(), AppError> {
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO districts (
                        id, state_id, name, lgd_code, lgd_state_code, tier,
                        physiography_zone, mean_elevation_m, mean_slope_deg, dominant_lithology,
                        is_1893_seismic_zone, latitude, longitude, geometry_status, terrain_provenance
                     ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)
                     ON CONFLICT (id) DO UPDATE SET
                        state_id = EXCLUDED.state_id,
                        name = EXCLUDED.name,
                        lgd_code = EXCLUDED.lgd_code,
                        lgd_state_code = EXCLUDED.lgd_state_code,
                        tier = EXCLUDED.tier,
                        physiography_zone = EXCLUDED.physiography_zone,
                        mean_elevation_m = EXCLUDED.mean_elevation_m,
                        mean_slope_deg = EXCLUDED.mean_slope_deg,
                        dominant_lithology = EXCLUDED.dominant_lithology,
                        is_1893_seismic_zone = EXCLUDED.is_1893_seismic_zone,
                        latitude = EXCLUDED.latitude,
                        longitude = EXCLUDED.longitude,
                        geometry_status = EXCLUDED.geometry_status,
                        terrain_provenance = EXCLUDED.terrain_provenance",
                )
                .bind(d.id as i32)
                .bind(d.state_id as i32)
                .bind(&d.name)
                .bind(d.lgd_code.map(|v| v as i32))
                .bind(d.lgd_state_code.map(|v| v as i32))
                .bind(d.tier as i16)
                .bind(&d.physiography_zone)
                .bind(d.mean_elevation_m)
                .bind(d.mean_slope_deg)
                .bind(&d.dominant_lithology)
                .bind(d.is_1893_seismic_zone as i16)
                .bind(d.latitude)
                .bind(d.longitude)
                .bind(&d.geometry_status)
                .bind(&d.terrain_provenance)
                .execute(pool)
                .await?;
                Ok(())
            }
            Self::Sqlite(pool) => {
                sqlx::query(
                    "INSERT INTO districts (
                        id, state_id, name, lgd_code, lgd_state_code, tier,
                        physiography_zone, mean_elevation_m, mean_slope_deg, dominant_lithology,
                        is_1893_seismic_zone, latitude, longitude, geometry_status, terrain_provenance
                     ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)
                     ON CONFLICT (id) DO UPDATE SET
                        state_id = excluded.state_id,
                        name = excluded.name,
                        lgd_code = excluded.lgd_code,
                        lgd_state_code = excluded.lgd_state_code,
                        tier = excluded.tier,
                        physiography_zone = excluded.physiography_zone,
                        mean_elevation_m = excluded.mean_elevation_m,
                        mean_slope_deg = excluded.mean_slope_deg,
                        dominant_lithology = excluded.dominant_lithology,
                        is_1893_seismic_zone = excluded.is_1893_seismic_zone,
                        latitude = excluded.latitude,
                        longitude = excluded.longitude,
                        geometry_status = excluded.geometry_status,
                        terrain_provenance = excluded.terrain_provenance",
                )
                .bind(d.id)
                .bind(d.state_id)
                .bind(&d.name)
                .bind(d.lgd_code)
                .bind(d.lgd_state_code)
                .bind(d.tier)
                .bind(&d.physiography_zone)
                .bind(d.mean_elevation_m)
                .bind(d.mean_slope_deg)
                .bind(&d.dominant_lithology)
                .bind(d.is_1893_seismic_zone)
                .bind(d.latitude)
                .bind(d.longitude)
                .bind(&d.geometry_status)
                .bind(&d.terrain_provenance)
                .execute(pool)
                .await?;
                Ok(())
            }
        }
    }

    pub async fn upsert_data_source(&self, s: &DataSourceRow) -> Result<(), AppError> {
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO data_sources (id, name, provider, cadence_minutes, licence, api_endpoint, is_active)
                     VALUES ($1,$2,$3,$4,$5,$6,$7)
                     ON CONFLICT (id) DO NOTHING",
                )
                .bind(&s.id)
                .bind(&s.name)
                .bind(&s.provider)
                .bind(s.cadence_minutes)
                .bind(&s.licence)
                .bind(&s.api_endpoint)
                .bind(s.is_active)
                .execute(pool)
                .await?;
            }
            Self::Sqlite(pool) => {
                sqlx::query(
                    "INSERT INTO data_sources (id, name, provider, cadence_minutes, licence, api_endpoint, is_active)
                     VALUES ($1,$2,$3,$4,$5,$6,$7)
                     ON CONFLICT (id) DO NOTHING",
                )
                .bind(&s.id)
                .bind(&s.name)
                .bind(&s.provider)
                .bind(s.cadence_minutes)
                .bind(&s.licence)
                .bind(&s.api_endpoint)
                .bind(if s.is_active { 1 } else { 0 })
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn init_source_health_if_missing(
        &self,
        source_id: &str,
        status: &str,
        last_successful_fetch: Option<DateTime<Utc>>,
        last_attempt_status: &str,
        average_latency_ms: f64,
    ) -> Result<(), AppError> {
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO source_health (source_id, status, last_successful_fetch, last_attempt_status, consecutive_failures, average_latency_ms)
                     VALUES ($1,$2,$3,$4,0,$5)
                     ON CONFLICT (source_id) DO NOTHING",
                )
                .bind(source_id)
                .bind(status)
                .bind(last_successful_fetch)
                .bind(last_attempt_status)
                .bind(average_latency_ms)
                .execute(pool)
                .await?;
            }
            Self::Sqlite(pool) => {
                let ts = last_successful_fetch.map(|d| d.to_rfc3339());
                sqlx::query(
                    "INSERT INTO source_health (source_id, status, last_successful_fetch, last_attempt_status, consecutive_failures, average_latency_ms)
                     VALUES ($1,$2,$3,$4,0,$5)
                     ON CONFLICT (source_id) DO NOTHING",
                )
                .bind(source_id)
                .bind(status)
                .bind(ts)
                .bind(last_attempt_status)
                .bind(average_latency_ms)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn update_source_health(
        &self,
        source_id: &str,
        success: bool,
        latency_ms: Option<f64>,
        attempt_status: &str,
        status_override: Option<&str>,
    ) -> Result<(), AppError> {
        let now = Utc::now();
        let new_status = status_override.unwrap_or(if success { "FRESH" } else { "OFFLINE" });
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO source_health (source_id, status, last_successful_fetch, last_attempt_status, consecutive_failures, average_latency_ms, updated_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (source_id) DO UPDATE SET
                        status = EXCLUDED.status,
                        last_successful_fetch = COALESCE(EXCLUDED.last_successful_fetch, source_health.last_successful_fetch),
                        last_attempt_status = EXCLUDED.last_attempt_status,
                        consecutive_failures = CASE WHEN $8 THEN 0 ELSE COALESCE(source_health.consecutive_failures, 0) + 1 END,
                        average_latency_ms = CASE WHEN $6 > 0.0 THEN COALESCE(source_health.average_latency_ms, $6) * 0.7 + $6 * 0.3 ELSE source_health.average_latency_ms END,
                        updated_at = EXCLUDED.updated_at",
                )
                .bind(source_id)
                .bind(new_status)
                .bind(if success { Some(now) } else { None })
                .bind(attempt_status)
                .bind(if success { 0_i32 } else { 1_i32 })
                .bind(latency_ms.unwrap_or(0.0))
                .bind(now)
                .bind(success)
                .execute(pool)
                .await?;
            }
            Self::Sqlite(pool) => {
                let now_s = now.to_rfc3339();
                let succ_s = if success { Some(now_s.clone()) } else { None };
                let lat = latency_ms.unwrap_or(0.0);
                sqlx::query(
                    "INSERT INTO source_health (source_id, status, last_successful_fetch, last_attempt_status, consecutive_failures, average_latency_ms, updated_at)
                     VALUES ($1, $2, $3, $4, $5, $6, $7)
                     ON CONFLICT (source_id) DO UPDATE SET
                        status = excluded.status,
                        last_successful_fetch = COALESCE(excluded.last_successful_fetch, source_health.last_successful_fetch),
                        last_attempt_status = excluded.last_attempt_status,
                        consecutive_failures = CASE WHEN $8 THEN 0 ELSE COALESCE(source_health.consecutive_failures, 0) + 1 END,
                        average_latency_ms = CASE WHEN $6 > 0.0 THEN COALESCE(source_health.average_latency_ms, $6) * 0.7 + $6 * 0.3 ELSE source_health.average_latency_ms END,
                        updated_at = excluded.updated_at",
                )
                .bind(source_id)
                .bind(new_status)
                .bind(succ_s)
                .bind(attempt_status)
                .bind(if success { 0_i64 } else { 1_i64 })
                .bind(lat)
                .bind(&now_s)
                .bind(if success { 1_i64 } else { 0_i64 })
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn upsert_model_version(
        &self,
        id: &str,
        name: &str,
        hazard_type: &str,
        description: &str,
        features_used: &Value,
    ) -> Result<(), AppError> {
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO model_versions (id, name, hazard_type, description, features_used, is_active)
                     VALUES ($1,$2,$3,$4,$5,TRUE)
                     ON CONFLICT (id) DO NOTHING",
                )
                .bind(id)
                .bind(name)
                .bind(hazard_type)
                .bind(description)
                .bind(features_used)
                .execute(pool)
                .await?;
            }
            Self::Sqlite(pool) => {
                let feats = serde_json::to_string(features_used).unwrap_or_else(|_| "[]".into());
                sqlx::query(
                    "INSERT INTO model_versions (id, name, hazard_type, description, features_used, is_active)
                     VALUES ($1,$2,$3,$4,$5,1)
                     ON CONFLICT (id) DO NOTHING",
                )
                .bind(id)
                .bind(name)
                .bind(hazard_type)
                .bind(description)
                .bind(feats)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn resolve_district(
        &self,
        district_id: i64,
        by_lgd: bool,
    ) -> Result<Option<DistrictRow>, AppError> {
        const BY_ID_SQL: &str =
            "SELECT d.id, d.state_id, s.name AS state_name, d.name, d.lgd_code, d.lgd_state_code,
            d.tier, d.physiography_zone, d.mean_elevation_m, d.mean_slope_deg, d.dominant_lithology,
            d.is_1893_seismic_zone, d.latitude, d.longitude, d.geometry_status, d.terrain_provenance
            FROM districts d JOIN states s ON s.id = d.state_id WHERE d.id = $1 LIMIT 1";
        const BY_LGD_SQL: &str =
            "SELECT d.id, d.state_id, s.name AS state_name, d.name, d.lgd_code, d.lgd_state_code,
            d.tier, d.physiography_zone, d.mean_elevation_m, d.mean_slope_deg, d.dominant_lithology,
            d.is_1893_seismic_zone, d.latitude, d.longitude, d.geometry_status, d.terrain_provenance
            FROM districts d JOIN states s ON s.id = d.state_id WHERE d.lgd_code = $1 ORDER BY d.id ASC LIMIT 1";

        if !by_lgd {
            if let Some(d) = self.fetch_district_where(BY_ID_SQL, district_id).await? {
                return Ok(Some(d));
            }
        }
        self.fetch_district_where(BY_LGD_SQL, district_id).await
    }

    async fn fetch_district_where(
        &self,
        sql: &'static str,
        param: i64,
    ) -> Result<Option<DistrictRow>, AppError> {
        match self {
            Self::Postgres(pool) => {
                let row = sqlx::query(sql)
                    .bind(param as i32)
                    .fetch_optional(pool)
                    .await?;
                Ok(match row {
                    Some(r) => Some(DistrictRow {
                        id: r.try_get::<i32, _>("id")? as i64,
                        state_id: r.try_get::<i32, _>("state_id")? as i64,
                        state_name: r.try_get("state_name")?,
                        name: r.try_get("name")?,
                        lgd_code: r.try_get::<Option<i32>, _>("lgd_code")?.map(|v| v as i64),
                        lgd_state_code: r
                            .try_get::<Option<i32>, _>("lgd_state_code")?
                            .map(|v| v as i64),
                        tier: r.try_get::<i16, _>("tier")? as i32,
                        physiography_zone: r.try_get("physiography_zone")?,
                        mean_elevation_m: r.try_get("mean_elevation_m")?,
                        mean_slope_deg: r.try_get("mean_slope_deg")?,
                        dominant_lithology: r.try_get("dominant_lithology")?,
                        is_1893_seismic_zone: r.try_get::<i16, _>("is_1893_seismic_zone")? as i32,
                        latitude: r.try_get("latitude")?,
                        longitude: r.try_get("longitude")?,
                        geometry_status: r.try_get("geometry_status")?,
                        terrain_provenance: r.try_get("terrain_provenance")?,
                    }),
                    None => None,
                })
            }
            Self::Sqlite(pool) => {
                let row = sqlx::query(sql).bind(param).fetch_optional(pool).await?;
                Ok(match row {
                    Some(r) => Some(DistrictRow {
                        id: r.try_get("id")?,
                        state_id: r.try_get("state_id")?,
                        state_name: r.try_get("state_name")?,
                        name: r.try_get("name")?,
                        lgd_code: r.try_get("lgd_code")?,
                        lgd_state_code: r.try_get("lgd_state_code")?,
                        tier: r.try_get::<i64, _>("tier")? as i32,
                        physiography_zone: r.try_get("physiography_zone")?,
                        mean_elevation_m: r.try_get("mean_elevation_m")?,
                        mean_slope_deg: r.try_get("mean_slope_deg")?,
                        dominant_lithology: r.try_get("dominant_lithology")?,
                        is_1893_seismic_zone: r.try_get::<i64, _>("is_1893_seismic_zone")? as i32,
                        latitude: r.try_get("latitude")?,
                        longitude: r.try_get("longitude")?,
                        geometry_status: r.try_get("geometry_status")?,
                        terrain_provenance: r.try_get("terrain_provenance")?,
                    }),
                    None => None,
                })
            }
        }
    }

    pub async fn list_all_districts(&self) -> Result<Vec<DistrictRow>, AppError> {
        let sql =
            "SELECT d.id, d.state_id, s.name AS state_name, d.name, d.lgd_code, d.lgd_state_code,
            d.tier, d.physiography_zone, d.mean_elevation_m, d.mean_slope_deg, d.dominant_lithology,
            d.is_1893_seismic_zone, d.latitude, d.longitude, d.geometry_status, d.terrain_provenance
            FROM districts d JOIN states s ON s.id = d.state_id ORDER BY d.id ASC";
        match self {
            Self::Postgres(pool) => {
                let rows = sqlx::query(sql).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    out.push(DistrictRow {
                        id: r.try_get::<i32, _>("id")? as i64,
                        state_id: r.try_get::<i32, _>("state_id")? as i64,
                        state_name: r.try_get("state_name")?,
                        name: r.try_get("name")?,
                        lgd_code: r.try_get::<Option<i32>, _>("lgd_code")?.map(|v| v as i64),
                        lgd_state_code: r
                            .try_get::<Option<i32>, _>("lgd_state_code")?
                            .map(|v| v as i64),
                        tier: r.try_get::<i16, _>("tier")? as i32,
                        physiography_zone: r.try_get("physiography_zone")?,
                        mean_elevation_m: r.try_get("mean_elevation_m")?,
                        mean_slope_deg: r.try_get("mean_slope_deg")?,
                        dominant_lithology: r.try_get("dominant_lithology")?,
                        is_1893_seismic_zone: r.try_get::<i16, _>("is_1893_seismic_zone")? as i32,
                        latitude: r.try_get("latitude")?,
                        longitude: r.try_get("longitude")?,
                        geometry_status: r.try_get("geometry_status")?,
                        terrain_provenance: r.try_get("terrain_provenance")?,
                    });
                }
                Ok(out)
            }
            Self::Sqlite(pool) => {
                let rows = sqlx::query(sql).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    out.push(DistrictRow {
                        id: r.try_get("id")?,
                        state_id: r.try_get("state_id")?,
                        state_name: r.try_get("state_name")?,
                        name: r.try_get("name")?,
                        lgd_code: r.try_get("lgd_code")?,
                        lgd_state_code: r.try_get("lgd_state_code")?,
                        tier: r.try_get::<i64, _>("tier")? as i32,
                        physiography_zone: r.try_get("physiography_zone")?,
                        mean_elevation_m: r.try_get("mean_elevation_m")?,
                        mean_slope_deg: r.try_get("mean_slope_deg")?,
                        dominant_lithology: r.try_get("dominant_lithology")?,
                        is_1893_seismic_zone: r.try_get::<i64, _>("is_1893_seismic_zone")? as i32,
                        latitude: r.try_get("latitude")?,
                        longitude: r.try_get("longitude")?,
                        geometry_status: r.try_get("geometry_status")?,
                        terrain_provenance: r.try_get("terrain_provenance")?,
                    });
                }
                Ok(out)
            }
        }
    }

    pub async fn count_states(&self) -> Result<i64, AppError> {
        match self {
            Self::Postgres(pool) => {
                let r = sqlx::query("SELECT COUNT(*) AS cnt FROM states")
                    .fetch_one(pool)
                    .await?;
                Ok(r.try_get("cnt")?)
            }
            Self::Sqlite(pool) => {
                let r = sqlx::query("SELECT COUNT(*) AS cnt FROM states")
                    .fetch_one(pool)
                    .await?;
                Ok(r.try_get("cnt")?)
            }
        }
    }

    pub async fn count_districts(&self) -> Result<i64, AppError> {
        match self {
            Self::Postgres(pool) => {
                let r = sqlx::query("SELECT COUNT(*) AS cnt FROM districts")
                    .fetch_one(pool)
                    .await?;
                Ok(r.try_get("cnt")?)
            }
            Self::Sqlite(pool) => {
                let r = sqlx::query("SELECT COUNT(*) AS cnt FROM districts")
                    .fetch_one(pool)
                    .await?;
                Ok(r.try_get("cnt")?)
            }
        }
    }

    pub async fn list_sources_with_health(
        &self,
    ) -> Result<Vec<(DataSourceRow, Option<SourceHealthRow>)>, AppError> {
        let sql = "SELECT ds.id, ds.name, ds.provider, ds.cadence_minutes, ds.licence, ds.api_endpoint, ds.is_active,
            sh.source_id, sh.status, sh.last_successful_fetch, sh.last_attempt_status, sh.consecutive_failures, sh.average_latency_ms, sh.updated_at
            FROM data_sources ds LEFT JOIN source_health sh ON sh.source_id = ds.id ORDER BY ds.id ASC";
        match self {
            Self::Postgres(pool) => {
                let rows = sqlx::query(sql).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    let ds = DataSourceRow {
                        id: r.try_get("id")?,
                        name: r.try_get("name")?,
                        provider: r.try_get("provider")?,
                        cadence_minutes: r.try_get("cadence_minutes")?,
                        licence: r.try_get("licence")?,
                        api_endpoint: r.try_get("api_endpoint")?,
                        is_active: r.try_get::<Option<bool>, _>("is_active")?.unwrap_or(true),
                    };
                    let sid: Option<String> = r.try_get("source_id")?;
                    let sh = if let Some(source_id) = sid {
                        Some(SourceHealthRow {
                            source_id,
                            status: r.try_get("status")?,
                            last_successful_fetch: r.try_get("last_successful_fetch")?,
                            last_attempt_status: r.try_get("last_attempt_status")?,
                            consecutive_failures: r
                                .try_get::<Option<i32>, _>("consecutive_failures")?
                                .unwrap_or(0),
                            average_latency_ms: r
                                .try_get::<Option<f64>, _>("average_latency_ms")?
                                .unwrap_or(0.0),
                            updated_at: r.try_get("updated_at")?,
                        })
                    } else {
                        None
                    };
                    out.push((ds, sh));
                }
                Ok(out)
            }
            Self::Sqlite(pool) => {
                let rows = sqlx::query(sql).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    let ds = DataSourceRow {
                        id: r.try_get("id")?,
                        name: r.try_get("name")?,
                        provider: r.try_get("provider")?,
                        cadence_minutes: r.try_get::<i64, _>("cadence_minutes")? as i32,
                        licence: r.try_get("licence")?,
                        api_endpoint: r.try_get("api_endpoint")?,
                        is_active: r.try_get::<Option<i64>, _>("is_active")?.unwrap_or(1) != 0,
                    };
                    let sid: Option<String> = r.try_get("source_id")?;
                    let sh = if let Some(source_id) = sid {
                        Some(SourceHealthRow {
                            source_id,
                            status: r.try_get("status")?,
                            last_successful_fetch: parse_dt_opt(
                                r.try_get("last_successful_fetch")?,
                            ),
                            last_attempt_status: r.try_get("last_attempt_status")?,
                            consecutive_failures: r
                                .try_get::<Option<i64>, _>("consecutive_failures")?
                                .unwrap_or(0)
                                as i32,
                            average_latency_ms: r
                                .try_get::<Option<f64>, _>("average_latency_ms")?
                                .unwrap_or(0.0),
                            updated_at: parse_dt_opt(r.try_get("updated_at")?),
                        })
                    } else {
                        None
                    };
                    out.push((ds, sh));
                }
                Ok(out)
            }
        }
    }

    pub async fn upsert_weather_batch(
        &self,
        records: &[WeatherObsInsert],
    ) -> Result<usize, AppError> {
        use std::collections::HashMap;
        let mut deduped: HashMap<(i64, String, DateTime<Utc>, bool), WeatherObsInsert> =
            HashMap::new();
        for r in records {
            let key = (
                r.district_id,
                r.source_id.clone(),
                r.observation_time,
                r.is_forecast,
            );
            deduped
                .entry(key)
                .and_modify(|prev| {
                    if r.temperature_c.is_some() {
                        prev.temperature_c = r.temperature_c;
                    }
                    if r.relative_humidity_pct.is_some() {
                        prev.relative_humidity_pct = r.relative_humidity_pct;
                    }
                    if r.wind_speed_kmh.is_some() {
                        prev.wind_speed_kmh = r.wind_speed_kmh;
                    }
                    if r.rainfall_1h_mm.is_some() {
                        prev.rainfall_1h_mm = r.rainfall_1h_mm;
                    }
                    if r.rainfall_24h_mm.is_some() {
                        prev.rainfall_24h_mm = r.rainfall_24h_mm;
                    }
                    if r.rainfall_7d_cumulative_mm.is_some() {
                        prev.rainfall_7d_cumulative_mm = r.rainfall_7d_cumulative_mm;
                    }
                    if r.antecedent_saturation_index.is_some() {
                        prev.antecedent_saturation_index = r.antecedent_saturation_index;
                    }
                    prev.quality_flag = r.quality_flag.clone();
                })
                .or_insert_with(|| r.clone());
        }

        let mut count = 0_usize;
        for rec in deduped.into_values() {
            match self {
                Self::Postgres(pool) => {
                    sqlx::query(
                        "INSERT INTO weather_observations (
                            district_id, source_id, observation_time, ingestion_time,
                            temperature_c, relative_humidity_pct, wind_speed_kmh,
                            rainfall_1h_mm, rainfall_24h_mm, rainfall_7d_cumulative_mm,
                            antecedent_saturation_index, quality_flag, is_forecast
                         ) VALUES ($1,$2,$3,NOW(),$4,$5,$6,$7,$8,$9,$10,$11,$12)
                         ON CONFLICT (district_id, source_id, observation_time, is_forecast) DO UPDATE SET
                            ingestion_time = NOW(),
                            temperature_c = COALESCE(EXCLUDED.temperature_c, weather_observations.temperature_c),
                            relative_humidity_pct = COALESCE(EXCLUDED.relative_humidity_pct, weather_observations.relative_humidity_pct),
                            wind_speed_kmh = COALESCE(EXCLUDED.wind_speed_kmh, weather_observations.wind_speed_kmh),
                            rainfall_1h_mm = COALESCE(EXCLUDED.rainfall_1h_mm, weather_observations.rainfall_1h_mm),
                            rainfall_24h_mm = COALESCE(EXCLUDED.rainfall_24h_mm, weather_observations.rainfall_24h_mm),
                            rainfall_7d_cumulative_mm = COALESCE(EXCLUDED.rainfall_7d_cumulative_mm, weather_observations.rainfall_7d_cumulative_mm),
                            antecedent_saturation_index = COALESCE(EXCLUDED.antecedent_saturation_index, weather_observations.antecedent_saturation_index),
                            quality_flag = EXCLUDED.quality_flag",
                    )
                    .bind(rec.district_id as i32)
                    .bind(&rec.source_id)
                    .bind(rec.observation_time)
                    .bind(rec.temperature_c)
                    .bind(rec.relative_humidity_pct)
                    .bind(rec.wind_speed_kmh)
                    .bind(rec.rainfall_1h_mm)
                    .bind(rec.rainfall_24h_mm)
                    .bind(rec.rainfall_7d_cumulative_mm)
                    .bind(rec.antecedent_saturation_index)
                    .bind(&rec.quality_flag)
                    .bind(rec.is_forecast)
                    .execute(pool)
                    .await?;
                }
                Self::Sqlite(pool) => {
                    let obs_s = rec.observation_time.to_rfc3339();
                    let ing_s = Utc::now().to_rfc3339();
                    sqlx::query(
                        "INSERT INTO weather_observations (
                            district_id, source_id, observation_time, ingestion_time,
                            temperature_c, relative_humidity_pct, wind_speed_kmh,
                            rainfall_1h_mm, rainfall_24h_mm, rainfall_7d_cumulative_mm,
                            antecedent_saturation_index, quality_flag, is_forecast
                         ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)
                         ON CONFLICT (district_id, source_id, observation_time, is_forecast) DO UPDATE SET
                            ingestion_time = excluded.ingestion_time,
                            temperature_c = COALESCE(excluded.temperature_c, weather_observations.temperature_c),
                            relative_humidity_pct = COALESCE(excluded.relative_humidity_pct, weather_observations.relative_humidity_pct),
                            wind_speed_kmh = COALESCE(excluded.wind_speed_kmh, weather_observations.wind_speed_kmh),
                            rainfall_1h_mm = COALESCE(excluded.rainfall_1h_mm, weather_observations.rainfall_1h_mm),
                            rainfall_24h_mm = COALESCE(excluded.rainfall_24h_mm, weather_observations.rainfall_24h_mm),
                            rainfall_7d_cumulative_mm = COALESCE(excluded.rainfall_7d_cumulative_mm, weather_observations.rainfall_7d_cumulative_mm),
                            antecedent_saturation_index = COALESCE(excluded.antecedent_saturation_index, weather_observations.antecedent_saturation_index),
                            quality_flag = excluded.quality_flag",
                    )
                    .bind(rec.district_id)
                    .bind(&rec.source_id)
                    .bind(&obs_s)
                    .bind(&ing_s)
                    .bind(rec.temperature_c)
                    .bind(rec.relative_humidity_pct)
                    .bind(rec.wind_speed_kmh)
                    .bind(rec.rainfall_1h_mm)
                    .bind(rec.rainfall_24h_mm)
                    .bind(rec.rainfall_7d_cumulative_mm)
                    .bind(rec.antecedent_saturation_index)
                    .bind(&rec.quality_flag)
                    .bind(if rec.is_forecast { 1_i64 } else { 0_i64 })
                    .execute(pool)
                    .await?;
                }
            }
            count += 1;
        }
        Ok(count)
    }

    pub async fn fetch_district_weather_window(
        &self,
        district_id: i64,
        since: DateTime<Utc>,
        is_forecast: Option<bool>,
    ) -> Result<Vec<WeatherObsRow>, AppError> {
        const PG_TRUE: &str =
            "SELECT id, district_id, source_id, observation_time, ingestion_time, temperature_c,
                 relative_humidity_pct, wind_speed_kmh, rainfall_1h_mm, rainfall_24h_mm,
                 rainfall_7d_cumulative_mm, antecedent_saturation_index, quality_flag, is_forecast
                 FROM weather_observations
                 WHERE district_id = $1 AND observation_time >= $2 AND is_forecast = TRUE
                 ORDER BY observation_time DESC";
        const PG_FALSE: &str =
            "SELECT id, district_id, source_id, observation_time, ingestion_time, temperature_c,
                 relative_humidity_pct, wind_speed_kmh, rainfall_1h_mm, rainfall_24h_mm,
                 rainfall_7d_cumulative_mm, antecedent_saturation_index, quality_flag, is_forecast
                 FROM weather_observations
                 WHERE district_id = $1 AND observation_time >= $2 AND is_forecast = FALSE
                 ORDER BY observation_time DESC";
        const ALL_SQL: &str =
            "SELECT id, district_id, source_id, observation_time, ingestion_time, temperature_c,
                 relative_humidity_pct, wind_speed_kmh, rainfall_1h_mm, rainfall_24h_mm,
                 rainfall_7d_cumulative_mm, antecedent_saturation_index, quality_flag, is_forecast
                 FROM weather_observations
                 WHERE district_id = $1 AND observation_time >= $2
                 ORDER BY observation_time DESC";
        const SQ_TRUE: &str = "SELECT id, district_id, source_id, observation_time, ingestion_time, temperature_c,
                         relative_humidity_pct, wind_speed_kmh, rainfall_1h_mm, rainfall_24h_mm,
                         rainfall_7d_cumulative_mm, antecedent_saturation_index, quality_flag, is_forecast
                         FROM weather_observations
                         WHERE district_id = $1 AND observation_time >= $2 AND is_forecast = 1
                         ORDER BY observation_time DESC";
        const SQ_FALSE: &str = "SELECT id, district_id, source_id, observation_time, ingestion_time, temperature_c,
                         relative_humidity_pct, wind_speed_kmh, rainfall_1h_mm, rainfall_24h_mm,
                         rainfall_7d_cumulative_mm, antecedent_saturation_index, quality_flag, is_forecast
                         FROM weather_observations
                         WHERE district_id = $1 AND observation_time >= $2 AND is_forecast = 0
                         ORDER BY observation_time DESC";

        match self {
            Self::Postgres(pool) => {
                let sql_pg = match is_forecast {
                    Some(true) => PG_TRUE,
                    Some(false) => PG_FALSE,
                    None => ALL_SQL,
                };
                let rows = sqlx::query(sql_pg)
                    .bind(district_id as i32)
                    .bind(since)
                    .fetch_all(pool)
                    .await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    out.push(WeatherObsRow {
                        id: r.try_get("id")?,
                        district_id: r.try_get::<i32, _>("district_id")? as i64,
                        source_id: r.try_get("source_id")?,
                        observation_time: r.try_get("observation_time")?,
                        ingestion_time: r.try_get("ingestion_time")?,
                        temperature_c: r.try_get("temperature_c")?,
                        relative_humidity_pct: r.try_get("relative_humidity_pct")?,
                        wind_speed_kmh: r.try_get("wind_speed_kmh")?,
                        rainfall_1h_mm: r.try_get("rainfall_1h_mm")?,
                        rainfall_24h_mm: r.try_get("rainfall_24h_mm")?,
                        rainfall_7d_cumulative_mm: r.try_get("rainfall_7d_cumulative_mm")?,
                        antecedent_saturation_index: r.try_get("antecedent_saturation_index")?,
                        quality_flag: r
                            .try_get::<Option<String>, _>("quality_flag")?
                            .unwrap_or_else(|| "NOMINAL".to_string()),
                        is_forecast: r
                            .try_get::<Option<bool>, _>("is_forecast")?
                            .unwrap_or(false),
                    });
                }
                Ok(out)
            }
            Self::Sqlite(pool) => {
                let sql_sq = match is_forecast {
                    Some(true) => SQ_TRUE,
                    Some(false) => SQ_FALSE,
                    None => ALL_SQL,
                };
                let rows = sqlx::query(sql_sq)
                    .bind(district_id)
                    .bind(since.to_rfc3339())
                    .fetch_all(pool)
                    .await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    let obs_raw: String = r.try_get("observation_time")?;
                    out.push(WeatherObsRow {
                        id: r.try_get("id")?,
                        district_id: r.try_get("district_id")?,
                        source_id: r.try_get("source_id")?,
                        observation_time: parse_dt(&obs_raw)?,
                        ingestion_time: parse_dt_opt(r.try_get("ingestion_time")?),
                        temperature_c: r.try_get("temperature_c")?,
                        relative_humidity_pct: r.try_get("relative_humidity_pct")?,
                        wind_speed_kmh: r.try_get("wind_speed_kmh")?,
                        rainfall_1h_mm: r.try_get("rainfall_1h_mm")?,
                        rainfall_24h_mm: r.try_get("rainfall_24h_mm")?,
                        rainfall_7d_cumulative_mm: r.try_get("rainfall_7d_cumulative_mm")?,
                        antecedent_saturation_index: r.try_get("antecedent_saturation_index")?,
                        quality_flag: r
                            .try_get::<Option<String>, _>("quality_flag")?
                            .unwrap_or_else(|| "NOMINAL".to_string()),
                        is_forecast: r.try_get::<Option<i64>, _>("is_forecast")?.unwrap_or(0) != 0,
                    });
                }
                Ok(out)
            }
        }
    }

    pub async fn upsert_hazard_events(&self, events: &[HazardEventRow]) -> Result<usize, AppError> {
        use std::collections::HashMap;
        let mut deduped = HashMap::new();
        for ev in events {
            deduped.insert(ev.id.clone(), ev.clone());
        }
        let mut count = 0_usize;
        for ev in deduped.into_values() {
            match self {
                Self::Postgres(pool) => {
                    sqlx::query(
                        "INSERT INTO hazard_events (id, hazard_type, event_time, magnitude, depth_km, latitude, longitude, district_id, pga_estimate_g, source, disclosure)
                         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
                         ON CONFLICT (id) DO NOTHING",
                    )
                    .bind(&ev.id)
                    .bind(&ev.hazard_type)
                    .bind(ev.event_time)
                    .bind(ev.magnitude)
                    .bind(ev.depth_km)
                    .bind(ev.latitude)
                    .bind(ev.longitude)
                    .bind(ev.district_id.map(|v| v as i32))
                    .bind(ev.pga_estimate_g)
                    .bind(&ev.source)
                    .bind(&ev.disclosure)
                    .execute(pool)
                    .await?;
                }
                Self::Sqlite(pool) => {
                    sqlx::query(
                        "INSERT INTO hazard_events (id, hazard_type, event_time, magnitude, depth_km, latitude, longitude, district_id, pga_estimate_g, source, disclosure)
                         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
                         ON CONFLICT (id) DO NOTHING",
                    )
                    .bind(&ev.id)
                    .bind(&ev.hazard_type)
                    .bind(ev.event_time.to_rfc3339())
                    .bind(ev.magnitude)
                    .bind(ev.depth_km)
                    .bind(ev.latitude)
                    .bind(ev.longitude)
                    .bind(ev.district_id)
                    .bind(ev.pga_estimate_g)
                    .bind(&ev.source)
                    .bind(&ev.disclosure)
                    .execute(pool)
                    .await?;
                }
            }
            count += 1;
        }
        Ok(count)
    }

    pub async fn recent_earthquakes(&self, limit: i64) -> Result<Vec<HazardEventRow>, AppError> {
        let sql = "SELECT id, hazard_type, event_time, magnitude, depth_km, latitude, longitude, district_id, pga_estimate_g, source, disclosure
                   FROM hazard_events WHERE hazard_type = 'EARTHQUAKE' ORDER BY event_time DESC LIMIT $1";
        match self {
            Self::Postgres(pool) => {
                let rows = sqlx::query(sql).bind(limit).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    out.push(HazardEventRow {
                        id: r.try_get("id")?,
                        hazard_type: r.try_get("hazard_type")?,
                        event_time: r.try_get("event_time")?,
                        magnitude: r.try_get("magnitude")?,
                        depth_km: r.try_get("depth_km")?,
                        latitude: r.try_get("latitude")?,
                        longitude: r.try_get("longitude")?,
                        district_id: r
                            .try_get::<Option<i32>, _>("district_id")?
                            .map(|v| v as i64),
                        pga_estimate_g: r.try_get("pga_estimate_g")?,
                        source: r.try_get("source")?,
                        disclosure: r.try_get("disclosure")?,
                    });
                }
                Ok(out)
            }
            Self::Sqlite(pool) => {
                let rows = sqlx::query(sql).bind(limit).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    let ev_s: String = r.try_get("event_time")?;
                    out.push(HazardEventRow {
                        id: r.try_get("id")?,
                        hazard_type: r.try_get("hazard_type")?,
                        event_time: parse_dt(&ev_s)?,
                        magnitude: r.try_get("magnitude")?,
                        depth_km: r.try_get("depth_km")?,
                        latitude: r.try_get("latitude")?,
                        longitude: r.try_get("longitude")?,
                        district_id: r.try_get("district_id")?,
                        pga_estimate_g: r.try_get("pga_estimate_g")?,
                        source: r.try_get("source")?,
                        disclosure: r.try_get("disclosure")?,
                    });
                }
                Ok(out)
            }
        }
    }

    pub async fn upsert_subscriber(
        &self,
        phone_number: &str,
        district: &str,
        name: &str,
    ) -> Result<(SubscriberRow, bool), AppError> {
        let now = Utc::now();
        match self {
            Self::Postgres(pool) => {
                let existing = sqlx::query(
                    "SELECT id, is_active FROM subscribers WHERE phone_number = $1 LIMIT 1",
                )
                .bind(phone_number)
                .fetch_optional(pool)
                .await?;
                let was_new = existing.is_none();
                let row = sqlx::query(
                    "INSERT INTO subscribers (phone_number, district, name, is_active, subscribed_at)
                     VALUES ($1, $2, $3, TRUE, $4)
                     ON CONFLICT (phone_number) DO UPDATE SET
                        district = EXCLUDED.district,
                        name = EXCLUDED.name,
                        is_active = TRUE
                     RETURNING id, phone_number, district, name, is_active, subscribed_at",
                )
                .bind(phone_number)
                .bind(district)
                .bind(name)
                .bind(now)
                .fetch_one(pool)
                .await?;
                Ok((
                    SubscriberRow {
                        id: row.try_get("id")?,
                        phone_number: row.try_get("phone_number")?,
                        district: row.try_get("district")?,
                        name: row.try_get("name")?,
                        is_active: row.try_get("is_active")?,
                        subscribed_at: row.try_get("subscribed_at")?,
                    },
                    was_new,
                ))
            }
            Self::Sqlite(pool) => {
                let existing =
                    sqlx::query("SELECT id FROM subscribers WHERE phone_number = $1 LIMIT 1")
                        .bind(phone_number)
                        .fetch_optional(pool)
                        .await?;
                let was_new = existing.is_none();
                let now_s = now.to_rfc3339();
                sqlx::query(
                    "INSERT INTO subscribers (phone_number, district, name, is_active, subscribed_at)
                     VALUES ($1, $2, $3, 1, $4)
                     ON CONFLICT (phone_number) DO UPDATE SET
                        district = excluded.district,
                        name = excluded.name,
                        is_active = 1",
                )
                .bind(phone_number)
                .bind(district)
                .bind(name)
                .bind(&now_s)
                .execute(pool)
                .await?;
                let row = sqlx::query(
                    "SELECT id, phone_number, district, name, is_active, subscribed_at FROM subscribers WHERE phone_number = $1",
                )
                .bind(phone_number)
                .fetch_one(pool)
                .await?;
                let sub_s: String = row.try_get("subscribed_at")?;
                Ok((
                    SubscriberRow {
                        id: row.try_get("id")?,
                        phone_number: row.try_get("phone_number")?,
                        district: row.try_get("district")?,
                        name: row.try_get("name")?,
                        is_active: row.try_get::<i64, _>("is_active")? != 0,
                        subscribed_at: parse_dt(&sub_s)?,
                    },
                    was_new,
                ))
            }
        }
    }

    pub async fn deactivate_subscriber(&self, phone_number: &str) -> Result<bool, AppError> {
        match self {
            Self::Postgres(pool) => {
                let res = sqlx::query(
                    "UPDATE subscribers SET is_active = FALSE WHERE phone_number = $1 AND is_active = TRUE",
                )
                .bind(phone_number)
                .execute(pool)
                .await?;
                Ok(res.rows_affected() > 0)
            }
            Self::Sqlite(pool) => {
                let res = sqlx::query(
                    "UPDATE subscribers SET is_active = 0 WHERE phone_number = $1 AND is_active = 1",
                )
                .bind(phone_number)
                .execute(pool)
                .await?;
                Ok(res.rows_affected() > 0)
            }
        }
    }

    pub async fn list_active_subscribers(&self) -> Result<Vec<SubscriberRow>, AppError> {
        match self {
            Self::Postgres(pool) => {
                let rows = sqlx::query(
                    "SELECT id, phone_number, district, name, is_active, subscribed_at
                     FROM subscribers WHERE is_active = TRUE ORDER BY id ASC",
                )
                .fetch_all(pool)
                .await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    out.push(SubscriberRow {
                        id: r.try_get("id")?,
                        phone_number: r.try_get("phone_number")?,
                        district: r.try_get("district")?,
                        name: r.try_get("name")?,
                        is_active: r.try_get("is_active")?,
                        subscribed_at: r.try_get("subscribed_at")?,
                    });
                }
                Ok(out)
            }
            Self::Sqlite(pool) => {
                let rows = sqlx::query(
                    "SELECT id, phone_number, district, name, is_active, subscribed_at
                     FROM subscribers WHERE is_active = 1 ORDER BY id ASC",
                )
                .fetch_all(pool)
                .await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    let sub_s: String = r.try_get("subscribed_at")?;
                    out.push(SubscriberRow {
                        id: r.try_get("id")?,
                        phone_number: r.try_get("phone_number")?,
                        district: r.try_get("district")?,
                        name: r.try_get("name")?,
                        is_active: r.try_get::<i64, _>("is_active")? != 0,
                        subscribed_at: parse_dt(&sub_s)?,
                    });
                }
                Ok(out)
            }
        }
    }

    pub async fn list_active_db_alerts(
        &self,
        limit: i64,
        district_id: Option<i64>,
    ) -> Result<Vec<AlertRow>, AppError> {
        let now = Utc::now();
        match self {
            Self::Postgres(pool) => {
                let sql = if district_id.is_some() {
                    "SELECT a.id, a.district_id, d.name AS district_name, s.name AS state_name,
                            a.hazard_type, a.severity, a.title, a.message_en, a.cap_identifier,
                            a.is_active, a.issued_at, a.expires_at, a.cooldown_until
                     FROM alerts a
                     LEFT JOIN districts d ON d.id = a.district_id
                     LEFT JOIN states s ON s.id = d.state_id
                     WHERE a.is_active = TRUE AND a.expires_at > $1 AND a.district_id = $2
                     ORDER BY a.issued_at DESC LIMIT $3"
                } else {
                    "SELECT a.id, a.district_id, d.name AS district_name, s.name AS state_name,
                            a.hazard_type, a.severity, a.title, a.message_en, a.cap_identifier,
                            a.is_active, a.issued_at, a.expires_at, a.cooldown_until
                     FROM alerts a
                     LEFT JOIN districts d ON d.id = a.district_id
                     LEFT JOIN states s ON s.id = d.state_id
                     WHERE a.is_active = TRUE AND a.expires_at > $1
                     ORDER BY a.issued_at DESC LIMIT $2"
                };
                let mut q = sqlx::query(sql).bind(now);
                if let Some(did) = district_id {
                    q = q.bind(did as i32);
                }
                let rows = q.bind(limit).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    out.push(AlertRow {
                        id: r.try_get("id")?,
                        district_id: r.try_get::<i32, _>("district_id")? as i64,
                        district_name: r.try_get("district_name")?,
                        state_name: r.try_get("state_name")?,
                        hazard_type: r.try_get("hazard_type")?,
                        severity: r.try_get("severity")?,
                        title: r.try_get("title")?,
                        message_en: r.try_get("message_en")?,
                        cap_identifier: r.try_get("cap_identifier")?,
                        is_active: r.try_get("is_active")?,
                        issued_at: r.try_get("issued_at")?,
                        expires_at: r.try_get("expires_at")?,
                        cooldown_until: r.try_get("cooldown_until")?,
                    });
                }
                Ok(out)
            }
            Self::Sqlite(pool) => {
                let now_s = now.to_rfc3339();
                let sql = if district_id.is_some() {
                    "SELECT a.id, a.district_id, d.name AS district_name, s.name AS state_name,
                            a.hazard_type, a.severity, a.title, a.message_en, a.cap_identifier,
                            a.is_active, a.issued_at, a.expires_at, a.cooldown_until
                     FROM alerts a
                     LEFT JOIN districts d ON d.id = a.district_id
                     LEFT JOIN states s ON s.id = d.state_id
                     WHERE a.is_active = 1 AND a.expires_at > $1 AND a.district_id = $2
                     ORDER BY a.issued_at DESC LIMIT $3"
                } else {
                    "SELECT a.id, a.district_id, d.name AS district_name, s.name AS state_name,
                            a.hazard_type, a.severity, a.title, a.message_en, a.cap_identifier,
                            a.is_active, a.issued_at, a.expires_at, a.cooldown_until
                     FROM alerts a
                     LEFT JOIN districts d ON d.id = a.district_id
                     LEFT JOIN states s ON s.id = d.state_id
                     WHERE a.is_active = 1 AND a.expires_at > $1
                     ORDER BY a.issued_at DESC LIMIT $2"
                };
                let mut q = sqlx::query(sql).bind(&now_s);
                if let Some(did) = district_id {
                    q = q.bind(did);
                }
                let rows = q.bind(limit).fetch_all(pool).await?;
                let mut out = Vec::with_capacity(rows.len());
                for r in rows {
                    let issued_s: String = r.try_get("issued_at")?;
                    let exp_s: String = r.try_get("expires_at")?;
                    let cd_s: String = r.try_get("cooldown_until")?;
                    out.push(AlertRow {
                        id: r.try_get("id")?,
                        district_id: r.try_get("district_id")?,
                        district_name: r.try_get("district_name")?,
                        state_name: r.try_get("state_name")?,
                        hazard_type: r.try_get("hazard_type")?,
                        severity: r.try_get("severity")?,
                        title: r.try_get("title")?,
                        message_en: r.try_get("message_en")?,
                        cap_identifier: r.try_get("cap_identifier")?,
                        is_active: r.try_get::<i64, _>("is_active")? != 0,
                        issued_at: parse_dt(&issued_s)?,
                        expires_at: parse_dt(&exp_s)?,
                        cooldown_until: parse_dt(&cd_s)?,
                    });
                }
                Ok(out)
            }
        }
    }

    pub async fn create_or_escalate_db_alert(
        &self,
        params: &NewAlertParams<'_>,
        rank_fn: impl Fn(&str) -> i32,
    ) -> Result<Option<AlertRow>, AppError> {
        let active_for_district = self
            .list_active_db_alerts(50, Some(params.district_id))
            .await?
            .into_iter()
            .filter(|a| a.hazard_type == params.hazard_type)
            .collect::<Vec<_>>();

        if let Some(in_cd) = active_for_district
            .iter()
            .find(|a| a.cooldown_until > params.issued_at)
        {
            if rank_fn(params.sev_upper) <= rank_fn(&in_cd.severity) {
                return Ok(Some(in_cd.clone()));
            }
        }

        // Deactivate any prior active alerts for this district & hazard (escalation or post-cooldown)
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "UPDATE alerts SET is_active = FALSE WHERE district_id = $1 AND hazard_type = $2 AND is_active = TRUE",
                )
                .bind(params.district_id as i32)
                .bind(params.hazard_type)
                .execute(pool)
                .await?;
                let row = sqlx::query(
                    "INSERT INTO alerts (district_id, hazard_type, severity, title, message_en, cap_identifier, is_active, issued_at, expires_at, cooldown_until)
                     VALUES ($1,$2,$3,$4,$5,$6,TRUE,$7,$8,$9)
                     RETURNING id",
                )
                .bind(params.district_id as i32)
                .bind(params.hazard_type)
                .bind(params.sev_upper)
                .bind(params.title)
                .bind(params.message_en)
                .bind(params.cap_identifier)
                .bind(params.issued_at)
                .bind(params.expires_at)
                .bind(params.cooldown_until)
                .fetch_optional(pool)
                .await;
                match row {
                    Ok(Some(r)) => {
                        let id: i64 = r.try_get("id")?;
                        let dist = self.resolve_district(params.district_id, false).await?;
                        Ok(Some(AlertRow {
                            id,
                            district_id: params.district_id,
                            district_name: dist.as_ref().map(|d| d.name.clone()),
                            state_name: dist.as_ref().map(|d| d.state_name.clone()),
                            hazard_type: params.hazard_type.to_string(),
                            severity: params.sev_upper.to_string(),
                            title: params.title.to_string(),
                            message_en: params.message_en.to_string(),
                            cap_identifier: params.cap_identifier.to_string(),
                            is_active: true,
                            issued_at: params.issued_at,
                            expires_at: params.expires_at,
                            cooldown_until: params.cooldown_until,
                        }))
                    }
                    _ => Ok(None),
                }
            }
            Self::Sqlite(pool) => {
                sqlx::query(
                    "UPDATE alerts SET is_active = 0 WHERE district_id = $1 AND hazard_type = $2 AND is_active = 1",
                )
                .bind(params.district_id)
                .bind(params.hazard_type)
                .execute(pool)
                .await?;
                let res = sqlx::query(
                    "INSERT INTO alerts (district_id, hazard_type, severity, title, message_en, cap_identifier, is_active, issued_at, expires_at, cooldown_until)
                     VALUES ($1,$2,$3,$4,$5,$6,1,$7,$8,$9)",
                )
                .bind(params.district_id)
                .bind(params.hazard_type)
                .bind(params.sev_upper)
                .bind(params.title)
                .bind(params.message_en)
                .bind(params.cap_identifier)
                .bind(params.issued_at.to_rfc3339())
                .bind(params.expires_at.to_rfc3339())
                .bind(params.cooldown_until.to_rfc3339())
                .execute(pool)
                .await;
                match res {
                    Ok(done) => {
                        let id = done.last_insert_rowid();
                        let dist = self.resolve_district(params.district_id, false).await?;
                        Ok(Some(AlertRow {
                            id,
                            district_id: params.district_id,
                            district_name: dist.as_ref().map(|d| d.name.clone()),
                            state_name: dist.as_ref().map(|d| d.state_name.clone()),
                            hazard_type: params.hazard_type.to_string(),
                            severity: params.sev_upper.to_string(),
                            title: params.title.to_string(),
                            message_en: params.message_en.to_string(),
                            cap_identifier: params.cap_identifier.to_string(),
                            is_active: true,
                            issued_at: params.issued_at,
                            expires_at: params.expires_at,
                            cooldown_until: params.cooldown_until,
                        }))
                    }
                    Err(_) => Ok(None),
                }
            }
        }
    }

    pub async fn insert_report(
        &self,
        scope: &str,
        scope_id: Option<i64>,
        title: &str,
        report_data: &Value,
        disclaimer: &str,
    ) -> Result<(), AppError> {
        let now = Utc::now();
        match self {
            Self::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO reports (scope, scope_id, title, generated_at, report_data, disclaimer)
                     VALUES ($1,$2,$3,$4,$5,$6)",
                )
                .bind(scope)
                .bind(scope_id.map(|v| v as i32))
                .bind(title)
                .bind(now)
                .bind(report_data)
                .bind(disclaimer)
                .execute(pool)
                .await?;
            }
            Self::Sqlite(pool) => {
                let json_s = serde_json::to_string(report_data).unwrap_or_else(|_| "{}".into());
                sqlx::query(
                    "INSERT INTO reports (scope, scope_id, title, generated_at, report_data, disclaimer)
                     VALUES ($1,$2,$3,$4,$5,$6)",
                )
                .bind(scope)
                .bind(scope_id)
                .bind(title)
                .bind(now.to_rfc3339())
                .bind(json_s)
                .bind(disclaimer)
                .execute(pool)
                .await?;
            }
        }
        Ok(())
    }

    pub async fn get_source_health(
        &self,
        source_id: &str,
    ) -> Result<Option<(DataSourceRow, Option<SourceHealthRow>)>, AppError> {
        let all = self.list_sources_with_health().await?;
        let needle = source_id.to_ascii_lowercase();
        Ok(all
            .into_iter()
            .find(|(ds, _)| ds.id.to_ascii_lowercase() == needle))
    }

    pub async fn upsert_satellite_observation(
        &self,
        obs: &NewSatelliteObs<'_>,
    ) -> Result<(), AppError> {
        match self {
            Self::Postgres(pool) => {
                let exists = sqlx::query(
                    "SELECT id FROM satellite_observations WHERE district_id = $1 AND source_id = $2 AND granule_id = $3 LIMIT 1",
                )
                .bind(obs.district_id as i32)
                .bind(obs.source_id)
                .bind(obs.granule_id)
                .fetch_optional(pool)
                .await?;
                if exists.is_none() {
                    sqlx::query(
                        "INSERT INTO satellite_observations (district_id, source_id, granule_id, capture_time, snow_cover_fraction, snowmelt_mm_day, bare_soil_index, ndvi, sar_inundation_km2, quality_flag)
                         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
                    )
                    .bind(obs.district_id as i32)
                    .bind(obs.source_id)
                    .bind(obs.granule_id)
                    .bind(obs.capture_time)
                    .bind(obs.snow_cover_fraction)
                    .bind(obs.snowmelt_mm_day)
                    .bind(obs.bare_soil_index)
                    .bind(obs.ndvi)
                    .bind(obs.sar_inundation_km2)
                    .bind(obs.quality_flag)
                    .execute(pool)
                    .await?;
                }
            }
            Self::Sqlite(pool) => {
                let exists = sqlx::query(
                    "SELECT id FROM satellite_observations WHERE district_id = $1 AND source_id = $2 AND granule_id = $3 LIMIT 1",
                )
                .bind(obs.district_id)
                .bind(obs.source_id)
                .bind(obs.granule_id)
                .fetch_optional(pool)
                .await?;
                if exists.is_none() {
                    sqlx::query(
                        "INSERT INTO satellite_observations (district_id, source_id, granule_id, capture_time, snow_cover_fraction, snowmelt_mm_day, bare_soil_index, ndvi, sar_inundation_km2, quality_flag)
                         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
                    )
                    .bind(obs.district_id)
                    .bind(obs.source_id)
                    .bind(obs.granule_id)
                    .bind(obs.capture_time.to_rfc3339())
                    .bind(obs.snow_cover_fraction)
                    .bind(obs.snowmelt_mm_day)
                    .bind(obs.bare_soil_index)
                    .bind(obs.ndvi)
                    .bind(obs.sar_inundation_km2)
                    .bind(obs.quality_flag)
                    .execute(pool)
                    .await?;
                }
            }
        }
        Ok(())
    }
}
