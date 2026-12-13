//! Idempotent database seeder for 36 States/UTs, 788 LGD districts, 9 data sources, and 2 models.

use std::collections::HashMap;

use chrono::Utc;
use serde::Deserialize;
use serde_json::json;

use crate::config::Settings;
use crate::error::AppError;
use crate::models::db::{DataSourceRow, DbPool, DistrictRow};

#[derive(Debug, Deserialize)]
struct LgdDataset {
    #[serde(default)]
    states: Vec<LgdState>,
    #[serde(default)]
    districts: Vec<LgdDistrict>,
}

#[derive(Debug, Deserialize)]
struct LgdState {
    name: String,
    lgd_code: Option<i64>,
    iso: Option<String>,
    #[serde(rename = "type")]
    state_type: Option<String>,
}

#[derive(Debug, Deserialize)]
struct LgdDistrict {
    name: Option<String>,
    n: Option<String>,
    state: Option<String>,
    s: Option<String>,
    lgd_code: Option<i64>,
    lgd_state_code: Option<i64>,
    tier: Option<i32>,
    physiography_zone: Option<String>,
    z: Option<String>,
    elevation_m: Option<f64>,
    e: Option<f64>,
    slope_deg: Option<f64>,
    sl: Option<f64>,
    is_1893_seismic_zone: Option<i32>,
    ll: Option<Vec<f64>>,
    latitude: Option<f64>,
    longitude: Option<f64>,
    geometry_status: Option<String>,
    status: Option<String>,
}

fn initial_sources() -> Vec<DataSourceRow> {
    vec![
        DataSourceRow {
            id: "MOSDAC_INSAT3D_QPE".into(),
            name: "INSAT-3D/3DR Quantitative Precipitation Estimation (QPE & IMSRA)".into(),
            provider: "ISRO / SAC / MOSDAC".into(),
            cadence_minutes: 30,
            licence: "Open Government Data (OGD) / Research Non-Commercial".into(),
            api_endpoint: Some("https://www.mosdac.gov.in".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "NASA_GPM_IMERG".into(),
            name: "NASA Global Precipitation Measurement (GPM IMERG Early/Late Run)".into(),
            provider: "NASA Earthdata / GSFC".into(),
            cadence_minutes: 30,
            licence: "NASA Open Data Policy (Free / Unrestricted)".into(),
            api_endpoint: Some("https://gpm.nasa.gov".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "OPEN_METEO".into(),
            name: "Open-Meteo Weather API (Ground-Model Cross-Check)".into(),
            provider: "Open-Meteo".into(),
            cadence_minutes: 60,
            licence: "Non-Commercial / Free Tier (<10k calls/day)".into(),
            api_endpoint: Some("https://api.open-meteo.com/v1".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "COPERNICUS_S1_SAR".into(),
            name: "Sentinel-1 Synthetic Aperture Radar (SAR Ground Moisture / Flood Inundation)"
                .into(),
            provider: "European Space Agency (ESA) / Copernicus CDSE".into(),
            cadence_minutes: 8640,
            licence: "Copernicus Open Access Policy".into(),
            api_endpoint: Some("https://catalogue.dataspace.copernicus.eu".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "COPERNICUS_S2_OPTICAL".into(),
            name: "Sentinel-2 MultiSpectral Instrument (NDVI & Bare Soil Exposure)".into(),
            provider: "European Space Agency (ESA) / Copernicus CDSE".into(),
            cadence_minutes: 7200,
            licence: "Copernicus Open Access Policy".into(),
            api_endpoint: Some("https://catalogue.dataspace.copernicus.eu".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "COPERNICUS_DEM_GLO30".into(),
            name: "Copernicus Digital Elevation Model (GLO-30 30m Global Grid)".into(),
            provider: "ESA / Airbus".into(),
            cadence_minutes: 525600,
            licence: "Copernicus Open Access Policy".into(),
            api_endpoint: Some("https://registry.opendata.aws/copernicus-dem".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "USGS_FDSN".into(),
            name: "USGS Earthquake Hazards Program FDSN Real-Time Feed".into(),
            provider: "USGS".into(),
            cadence_minutes: 15,
            licence: "US Public Domain (Free)".into(),
            api_endpoint: Some("https://earthquake.usgs.gov/fdsnws/event/1".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "NASA_FIRMS".into(),
            name: "NASA Fire Information for Resource Management System (FIRMS Near-Real-Time)"
                .into(),
            provider: "NASA LANCE / FIRMS".into(),
            cadence_minutes: 60,
            licence: "NASA Open Data Policy (MAP_KEY)".into(),
            api_endpoint: Some("https://firms.modaps.eosdis.nasa.gov".into()),
            is_active: true,
        },
        DataSourceRow {
            id: "NASA_COOLR".into(),
            name: "NASA Cooperative Open Online Landslide Repository (COOLR / GLC)".into(),
            provider: "NASA GSFC".into(),
            cadence_minutes: 43200,
            licence: "NASA Open Data Policy (Research / Media-Reporting Bias Disclosed)".into(),
            api_endpoint: Some("https://maps.nccs.nasa.gov".into()),
            is_active: true,
        },
    ]
}

fn source_has_creds(settings: &Settings, id: &str) -> bool {
    match id {
        "OPEN_METEO" | "USGS_FDSN" => true,
        "MOSDAC_INSAT3D_QPE" => {
            !settings.mosdac_auth_token.is_empty()
                || (!settings.mosdac_username.is_empty() && !settings.mosdac_password.is_empty())
        }
        "NASA_GPM_IMERG" => {
            !settings.earthdata_token.is_empty()
                || (!settings.earthdata_username.is_empty()
                    && !settings.earthdata_password.is_empty())
        }
        "COPERNICUS_S1_SAR" | "COPERNICUS_S2_OPTICAL" | "COPERNICUS_DEM_GLO30" => {
            !settings.cdse_client_id.is_empty() && !settings.cdse_client_secret.is_empty()
        }
        "NASA_FIRMS" => !settings.nasa_firms_map_key.is_empty(),
        "NASA_COOLR" => !settings.earthdata_token.is_empty(),
        _ => false,
    }
}

pub async fn seed_database(db: &DbPool, settings: &Settings) -> Result<(), AppError> {
    db.init_schema().await?;

    for src in initial_sources() {
        db.upsert_data_source(&src).await?;
        let is_open_meteo = src.id == "OPEN_METEO";
        let has_creds = source_has_creds(settings, &src.id);
        let status = if is_open_meteo { "FRESH" } else { "OFFLINE" };
        let last_ok = if is_open_meteo {
            Some(Utc::now())
        } else {
            None
        };
        let attempt = if is_open_meteo {
            "INITIALIZED"
        } else if has_creds {
            "CREDENTIALS_OK"
        } else {
            "AWAITING_CREDENTIALS"
        };
        let latency = if is_open_meteo { 85.0 } else { 0.0 };
        db.init_source_health_if_missing(&src.id, status, last_ok, attempt, latency)
            .await?;
    }

    db.upsert_model_version(
        "LANDSAFE_PHYS_V1",
        "Infinite-Slope Geotechnical Safety Model (FoS + IS 1893 Seismicity)",
        "Landslide",
        "Deterministic infinite-slope factor of safety calculation incorporating dynamic pore water pressure, root cohesion, and pseudo-static seismic acceleration.",
        &json!(["slope_deg", "lithology", "effective_cohesion", "friction_angle", "soil_saturation", "seismic_zone_kh"]),
    )
    .await?;

    db.upsert_model_version(
        "LANDSAFE_SUSC_TRIG_V1",
        "Terrain Susceptibility x Dynamic Meteorological Trigger Model",
        "Landslide",
        "Multiplicative interaction model combining static geological susceptibility with dynamic 24h rainfall, 10-day antecedent saturation, and snowmelt triggers with TreeSHAP attribution.",
        &json!(["slope_deg", "elevation", "lithology", "rainfall_24h", "asi_10d", "snowmelt_rate", "road_cut_distance"]),
    )
    .await?;

    let lgd_path = settings.data_dir.join("lgd_administrative_units.json");
    if !lgd_path.exists() {
        return Err(AppError::internal(format!(
            "Missing LGD dataset at {}",
            lgd_path.display()
        )));
    }
    let raw = std::fs::read_to_string(&lgd_path)
        .map_err(|e| AppError::internal(format!("Failed reading {}: {e}", lgd_path.display())))?;
    let dataset: LgdDataset = serde_json::from_str(&raw)
        .map_err(|e| AppError::internal(format!("Invalid LGD JSON: {e}")))?;

    let mut state_ids: HashMap<String, i64> = HashMap::new();
    for st in &dataset.states {
        if st.name.trim().is_empty() {
            continue;
        }
        let id = db
            .upsert_state(
                &st.name,
                st.lgd_code,
                st.iso.as_deref(),
                st.state_type.as_deref().unwrap_or("STATE"),
            )
            .await?;
        state_ids.insert(st.name.clone(), id);
    }

    for (idx, d) in dataset.districts.iter().enumerate() {
        let name = d
            .name
            .as_deref()
            .or(d.n.as_deref())
            .unwrap_or("Unknown")
            .to_string();
        let state_name = d
            .state
            .as_deref()
            .or(d.s.as_deref())
            .unwrap_or("India")
            .to_string();

        let state_id = if let Some(&sid) = state_ids.get(&state_name) {
            sid
        } else {
            let sid = db.upsert_state(&state_name, None, None, "STATE").await?;
            state_ids.insert(state_name.clone(), sid);
            sid
        };

        let (lat, lon) = if let Some(ll) = &d.ll {
            if ll.len() >= 2 {
                (ll[0], ll[1])
            } else {
                (d.latitude.unwrap_or(20.0), d.longitude.unwrap_or(78.0))
            }
        } else {
            (d.latitude.unwrap_or(20.0), d.longitude.unwrap_or(78.0))
        };

        let elev = d.elevation_m.or(d.e).unwrap_or(500.0);
        let slope = d.slope_deg.or(d.sl).unwrap_or(10.0);
        let p_zone = d
            .physiography_zone
            .as_deref()
            .or(d.z.as_deref())
            .unwrap_or("plateau")
            .to_string();
        let geom_status = d
            .geometry_status
            .as_deref()
            .or(d.status.as_deref())
            .unwrap_or("AVAILABLE")
            .to_string();
        let sz = d.is_1893_seismic_zone.unwrap_or(
            if matches!(
                state_name.as_str(),
                "Assam"
                    | "Nagaland"
                    | "Manipur"
                    | "Mizoram"
                    | "Tripura"
                    | "Arunachal Pradesh"
                    | "Meghalaya"
            ) {
                5
            } else if matches!(
                state_name.as_str(),
                "Sikkim" | "Uttarakhand" | "Himachal Pradesh" | "Jammu and Kashmir" | "Ladakh"
            ) {
                4
            } else {
                3
            },
        );

        let row = DistrictRow {
            id: (idx + 1) as i64,
            state_id,
            state_name,
            name,
            lgd_code: d.lgd_code,
            lgd_state_code: d.lgd_state_code,
            tier: d.tier.unwrap_or(1),
            physiography_zone: p_zone.clone(),
            mean_elevation_m: elev,
            mean_slope_deg: slope,
            dominant_lithology: p_zone,
            is_1893_seismic_zone: sz,
            latitude: lat,
            longitude: lon,
            geometry_status: geom_status,
            terrain_provenance:
                "ESTIMATED / HEURISTIC — pending Copernicus GLO-30 DEM ingestion (see ARCHITECTURE.md)"
                    .to_string(),
        };
        db.upsert_district(&row).await?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[tokio::test]
    async fn seeder_loads_all_36_states_and_788_districts() {
        let db = DbPool::in_memory_sqlite().await.expect("db");
        let mut settings = Settings::from_env();
        settings.data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data");

        seed_database(&db, &settings).await.expect("seed");
        assert_eq!(db.count_states().await.expect("states"), 36);
        assert_eq!(db.count_districts().await.expect("districts"), 788);
        assert_eq!(
            db.list_sources_with_health().await.expect("sources").len(),
            9
        );
    }
}
