-- Final 14-table LANDSAFE-NER PostgreSQL schema (aligned with audited ORM + Alembic head d9a3b4c5e6f7).

CREATE TABLE IF NOT EXISTS states (
    id SERIAL PRIMARY KEY,
    name VARCHAR(100) NOT NULL UNIQUE,
    lgd_code INTEGER UNIQUE,
    iso_code VARCHAR(10) UNIQUE,
    state_type VARCHAR(20) NOT NULL DEFAULT 'STATE',
    geom TEXT,
    created_at TIMESTAMPTZ DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS ix_states_name ON states (name);
CREATE INDEX IF NOT EXISTS ix_states_lgd_code ON states (lgd_code);

CREATE TABLE IF NOT EXISTS districts (
    id SERIAL PRIMARY KEY,
    state_id INTEGER NOT NULL REFERENCES states(id) ON DELETE RESTRICT,
    name VARCHAR(100) NOT NULL,
    lgd_code INTEGER,
    lgd_state_code INTEGER,
    census_2011_code VARCHAR(20),
    tier SMALLINT NOT NULL DEFAULT 1,
    physiography_zone VARCHAR(50) NOT NULL DEFAULT 'ne_hills',
    mean_elevation_m DOUBLE PRECISION NOT NULL DEFAULT 1000.0,
    mean_slope_deg DOUBLE PRECISION NOT NULL DEFAULT 25.0,
    dominant_lithology VARCHAR(50) NOT NULL DEFAULT 'lesser_himalaya',
    is_1893_seismic_zone SMALLINT NOT NULL DEFAULT 5,
    latitude DOUBLE PRECISION NOT NULL,
    longitude DOUBLE PRECISION NOT NULL,
    geometry_status VARCHAR(30) NOT NULL DEFAULT 'AVAILABLE',
    terrain_provenance VARCHAR(150) NOT NULL DEFAULT 'ESTIMATED / HEURISTIC — pending Copernicus GLO-30 DEM ingestion (see ARCHITECTURE.md)',
    headquarters VARCHAR(100),
    geom TEXT,
    centroid TEXT,
    boundary_source VARCHAR(100) DEFAULT 'Local Government Directory (LGD) / Survey of India',
    licence VARCHAR(100) DEFAULT 'Open Government Data (OGD) India',
    created_at TIMESTAMPTZ DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS ix_districts_state_id ON districts (state_id);
CREATE INDEX IF NOT EXISTS ix_districts_name ON districts (name);
CREATE INDEX IF NOT EXISTS idx_district_state_name ON districts (state_id, name);
CREATE INDEX IF NOT EXISTS idx_district_tier ON districts (tier);
CREATE INDEX IF NOT EXISTS idx_district_lgd_code ON districts (lgd_code);
CREATE INDEX IF NOT EXISTS ix_districts_lgd_state_code ON districts (lgd_state_code);

CREATE TABLE IF NOT EXISTS grid_cells (
    id SERIAL PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
    cell_code VARCHAR(50) NOT NULL UNIQUE,
    resolution_m DOUBLE PRECISION DEFAULT 1000.0,
    elevation_m DOUBLE PRECISION,
    slope_deg DOUBLE PRECISION,
    geom TEXT
);
CREATE INDEX IF NOT EXISTS ix_grid_cells_district_id ON grid_cells (district_id);

CREATE TABLE IF NOT EXISTS data_sources (
    id VARCHAR(50) PRIMARY KEY,
    name VARCHAR(150) NOT NULL,
    provider VARCHAR(100) NOT NULL,
    cadence_minutes INTEGER NOT NULL,
    licence VARCHAR(100) NOT NULL,
    api_endpoint VARCHAR(255),
    is_active BOOLEAN DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS source_health (
    source_id VARCHAR(50) PRIMARY KEY REFERENCES data_sources(id) ON DELETE CASCADE,
    status VARCHAR(20) NOT NULL DEFAULT 'FRESH',
    last_successful_fetch TIMESTAMPTZ,
    last_attempt_status VARCHAR(50),
    consecutive_failures INTEGER DEFAULT 0,
    average_latency_ms DOUBLE PRECISION DEFAULT 0.0,
    updated_at TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE IF NOT EXISTS weather_observations (
    id BIGSERIAL PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
    source_id VARCHAR(50) NOT NULL REFERENCES data_sources(id) ON DELETE RESTRICT,
    observation_time TIMESTAMPTZ NOT NULL,
    ingestion_time TIMESTAMPTZ DEFAULT NOW(),
    temperature_c DOUBLE PRECISION,
    relative_humidity_pct DOUBLE PRECISION,
    wind_speed_kmh DOUBLE PRECISION,
    rainfall_1h_mm DOUBLE PRECISION,
    rainfall_24h_mm DOUBLE PRECISION,
    rainfall_7d_cumulative_mm DOUBLE PRECISION,
    antecedent_saturation_index DOUBLE PRECISION,
    quality_flag VARCHAR(20) DEFAULT 'NOMINAL',
    is_forecast BOOLEAN DEFAULT FALSE,
    CONSTRAINT uq_district_weather_slot UNIQUE (district_id, source_id, observation_time, is_forecast)
);
CREATE INDEX IF NOT EXISTS idx_weather_district_obs_time ON weather_observations (district_id, observation_time);

CREATE TABLE IF NOT EXISTS satellite_observations (
    id BIGSERIAL PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
    source_id VARCHAR(50) NOT NULL REFERENCES data_sources(id) ON DELETE RESTRICT,
    granule_id VARCHAR(150) NOT NULL,
    capture_time TIMESTAMPTZ NOT NULL,
    snow_cover_fraction DOUBLE PRECISION,
    snowmelt_mm_day DOUBLE PRECISION,
    bare_soil_index DOUBLE PRECISION,
    ndvi DOUBLE PRECISION,
    sar_inundation_km2 DOUBLE PRECISION,
    cloud_cover_pct DOUBLE PRECISION,
    raster_s3_path VARCHAR(255),
    quality_flag VARCHAR(20) DEFAULT 'NOMINAL'
);
CREATE INDEX IF NOT EXISTS idx_satellite_district_capture_time ON satellite_observations (district_id, capture_time);

CREATE TABLE IF NOT EXISTS hazard_events (
    id VARCHAR(50) PRIMARY KEY,
    hazard_type VARCHAR(50) NOT NULL,
    event_time TIMESTAMPTZ NOT NULL,
    magnitude DOUBLE PRECISION,
    depth_km DOUBLE PRECISION,
    latitude DOUBLE PRECISION NOT NULL,
    longitude DOUBLE PRECISION NOT NULL,
    epicenter TEXT,
    district_id INTEGER REFERENCES districts(id) ON DELETE SET NULL,
    pga_estimate_g DOUBLE PRECISION,
    source VARCHAR(50) NOT NULL,
    disclosure VARCHAR(255)
);
CREATE INDEX IF NOT EXISTS ix_hazard_events_event_time ON hazard_events (event_time);

CREATE TABLE IF NOT EXISTS model_versions (
    id VARCHAR(50) PRIMARY KEY,
    name VARCHAR(100) NOT NULL,
    hazard_type VARCHAR(50) NOT NULL,
    description TEXT,
    trained_at TIMESTAMPTZ DEFAULT NOW(),
    features_used JSONB,
    metrics JSONB,
    is_active BOOLEAN DEFAULT TRUE
);

CREATE TABLE IF NOT EXISTS risk_assessments (
    id BIGSERIAL PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
    model_version_id VARCHAR(50) NOT NULL REFERENCES model_versions(id) ON DELETE RESTRICT,
    calculated_at TIMESTAMPTZ DEFAULT NOW(),
    factor_of_safety DOUBLE PRECISION,
    susceptibility_score DOUBLE PRECISION,
    trigger_score DOUBLE PRECISION,
    composite_hazard_index DOUBLE PRECISION NOT NULL,
    hazard_level VARCHAR(20) NOT NULL,
    model_uncertainty DOUBLE PRECISION,
    linear_shap_factors JSONB,
    glof_risk_level VARCHAR(20),
    flash_flood_level VARCHAR(20),
    input_quality_flag VARCHAR(20) DEFAULT 'NOMINAL'
);
CREATE INDEX IF NOT EXISTS idx_risk_district_calculated_at ON risk_assessments (district_id, calculated_at);

CREATE TABLE IF NOT EXISTS predictions (
    id BIGSERIAL PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
    model_version_id VARCHAR(50) NOT NULL REFERENCES model_versions(id) ON DELETE RESTRICT,
    predicted_at TIMESTAMPTZ DEFAULT NOW(),
    landslide_probability DOUBLE PRECISION,
    risk_category VARCHAR(50) NOT NULL,
    flood_probability DOUBLE PRECISION,
    flood_category VARCHAR(50),
    top_factors JSONB,
    is_simulated BOOLEAN DEFAULT FALSE
);

CREATE TABLE IF NOT EXISTS alerts (
    id BIGSERIAL PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts(id) ON DELETE CASCADE,
    hazard_type VARCHAR(50) NOT NULL,
    severity VARCHAR(20) NOT NULL,
    title VARCHAR(200) NOT NULL,
    message_en TEXT NOT NULL,
    message_hi TEXT,
    message_bn TEXT,
    message_as TEXT,
    message_ml TEXT,
    cap_identifier VARCHAR(100) NOT NULL UNIQUE,
    is_active BOOLEAN DEFAULT TRUE,
    issued_at TIMESTAMPTZ DEFAULT NOW(),
    expires_at TIMESTAMPTZ NOT NULL,
    cooldown_until TIMESTAMPTZ NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_alerts_district_id ON alerts (district_id);
CREATE INDEX IF NOT EXISTS ix_alerts_is_active ON alerts (is_active);
CREATE INDEX IF NOT EXISTS ix_alerts_issued_at ON alerts (issued_at);

CREATE TABLE IF NOT EXISTS subscribers (
    id BIGSERIAL PRIMARY KEY,
    phone_number VARCHAR(20) NOT NULL UNIQUE,
    district VARCHAR(100) NOT NULL DEFAULT 'All Districts',
    name VARCHAR(100) NOT NULL DEFAULT 'Citizen',
    is_active BOOLEAN NOT NULL DEFAULT TRUE,
    subscribed_at TIMESTAMPTZ DEFAULT NOW()
);
CREATE INDEX IF NOT EXISTS ix_subscribers_is_active ON subscribers (is_active);

CREATE TABLE IF NOT EXISTS reports (
    id BIGSERIAL PRIMARY KEY,
    scope VARCHAR(20) NOT NULL,
    scope_id INTEGER,
    title VARCHAR(200) NOT NULL,
    generated_at TIMESTAMPTZ DEFAULT NOW(),
    report_data JSONB NOT NULL,
    pdf_path VARCHAR(255),
    disclaimer TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS ix_reports_generated_at ON reports (generated_at);
