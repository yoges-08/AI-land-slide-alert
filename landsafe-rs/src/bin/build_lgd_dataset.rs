use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Deserialize)]
struct LgdMetadata {
    source: String,
    source_url: String,
    licence: String,
    total_states_uts: usize,
    total_districts: usize,
    terrain_provenance: String,
}

#[derive(Debug, Deserialize)]
struct LgdState {
    name: String,
    lgd_code: i64,
    iso: String,
    #[serde(rename = "type")]
    state_type: String,
}

#[derive(Debug, Deserialize)]
struct LgdDistrict {
    lgd_code: i64,
    lgd_state_code: i64,
    state: String,
    name: String,
    latitude: f64,
    longitude: f64,
    tier: i64,
    elevation_m: f64,
    slope_deg: f64,
    physiography_zone: String,
    geometry_status: String,
    image_url: String,
}

#[derive(Debug, Deserialize)]
struct LgdDataset {
    metadata: LgdMetadata,
    states: Vec<LgdState>,
    districts: Vec<LgdDistrict>,
}

#[derive(Debug, Serialize)]
struct GeoMetadata {
    source: String,
    source_url: String,
    licence: String,
    total_states_uts: usize,
    total_districts: usize,
    terrain_provenance: String,
}

#[derive(Debug, Serialize)]
struct GeoStateEntry {
    iso: String,
    lgd_code: i64,
    #[serde(rename = "type")]
    state_type: String,
    image_url: Option<String>,
}

#[derive(Debug, Serialize)]
struct GeoDistrictEntry {
    n: String,
    s: String,
    lgd_code: i64,
    lgd_state_code: i64,
    ll: [f64; 2],
    tier: i64,
    e: f64,
    sl: f64,
    z: String,
    status: String,
    image_url: String,
}

#[derive(Debug, Serialize)]
struct FrontendGeoData {
    metadata: GeoMetadata,
    states: BTreeMap<String, GeoStateEntry>,
    districts: Vec<GeoDistrictEntry>,
}

fn state_image_url(state: &str) -> Option<&'static str> {
    match state {
        "Jammu and Kashmir" => Some("https://images.unsplash.com/photo-1595815771614-ade9d652a65d?w=600&auto=format&fit=crop&q=70"),
        "Himachal Pradesh" => Some("https://images.unsplash.com/photo-1580655653885-65763b2597d0?w=600&auto=format&fit=crop&q=70"),
        "Punjab" | "Chandigarh" => Some("https://images.unsplash.com/photo-1588096344356-91b48b943285?w=600&auto=format&fit=crop&q=70"),
        "Uttarakhand" => Some("https://images.unsplash.com/photo-1506744038136-46273834b3fb?w=600&auto=format&fit=crop&q=70"),
        "Haryana" | "Telangana" => Some("https://images.unsplash.com/photo-1605649487212-47bdab064df8?w=600&auto=format&fit=crop&q=70"),
        "Delhi" => Some("https://images.unsplash.com/photo-1587474260584-136574528ed5?w=600&auto=format&fit=crop&q=70"),
        "Rajasthan" => Some("https://images.unsplash.com/photo-1477587458883-47145ed94245?w=600&auto=format&fit=crop&q=70"),
        "Uttar Pradesh" => Some("https://images.unsplash.com/photo-1561361513-2d000a50f0dc?w=600&auto=format&fit=crop&q=70"),
        "Bihar" => Some("https://images.unsplash.com/photo-1622396481304-4b53e8a2d5c7?w=600&auto=format&fit=crop&q=70"),
        "Sikkim" => Some("https://images.unsplash.com/photo-1544735716-392fe2489ffa?w=600&auto=format&fit=crop&q=70"),
        "Arunachal Pradesh" => Some("https://images.unsplash.com/photo-1626014303757-6466249e0c18?w=600&auto=format&fit=crop&q=70"),
        "Nagaland" => Some("https://images.unsplash.com/photo-1589308078059-be1415eab4c3?w=600&auto=format&fit=crop&q=70"),
        "Manipur" => Some("https://images.unsplash.com/photo-1618773928121-c32242e63f39?w=600&auto=format&fit=crop&q=70"),
        "Mizoram" => Some("https://images.unsplash.com/photo-1571536802807-30451e3955d8?w=600&auto=format&fit=crop&q=70"),
        "Tripura" => Some("https://images.unsplash.com/photo-1596178065887-1198b6148b2b?w=600&auto=format&fit=crop&q=70"),
        "Meghalaya" => Some("https://images.unsplash.com/photo-1609137144827-02bf7045b1e6?w=600&auto=format&fit=crop&q=70"),
        "Assam" => Some("https://images.unsplash.com/photo-1548013146-72479768bada?w=600&auto=format&fit=crop&q=70"),
        "West Bengal" => Some("https://images.unsplash.com/photo-1558431382-27e303142255?w=600&auto=format&fit=crop&q=70"),
        "Jharkhand" => Some("https://images.unsplash.com/photo-1598890777032-bde13fba5be3?w=600&auto=format&fit=crop&q=70"),
        "Odisha" => Some("https://images.unsplash.com/photo-1600100397608-f010f443b749?w=600&auto=format&fit=crop&q=70"),
        "Chhattisgarh" => Some("https://images.unsplash.com/photo-1589182373726-e4f658ab50f0?w=600&auto=format&fit=crop&q=70"),
        "Madhya Pradesh" => Some("https://images.unsplash.com/photo-1609766857041-ed402ea8069a?w=600&auto=format&fit=crop&q=70"),
        "Gujarat" => Some("https://images.unsplash.com/photo-1599831104321-736021272719?w=600&auto=format&fit=crop&q=70"),
        "Maharashtra" => Some("https://images.unsplash.com/photo-1570168007204-dfb528c6958f?w=600&auto=format&fit=crop&q=70"),
        "Andhra Pradesh" | "Tamil Nadu" => Some("https://images.unsplash.com/photo-1582510003544-4d00b7f74220?w=600&auto=format&fit=crop&q=70"),
        "Karnataka" => Some("https://images.unsplash.com/photo-1596176530529-78163a4f7af2?w=600&auto=format&fit=crop&q=70"),
        "Goa" => Some("https://images.unsplash.com/photo-1512343879784-a960bf40e7f2?w=600&auto=format&fit=crop&q=70"),
        "Lakshadweep" => Some("https://images.unsplash.com/photo-1544551763-46a013bb70d5?w=600&auto=format&fit=crop&q=70"),
        "Kerala" => Some("https://images.unsplash.com/photo-1602216056096-3b40cc0c9944?w=600&auto=format&fit=crop&q=70"),
        "Puducherry" => Some("https://images.unsplash.com/photo-1589802829985-817e51171b92?w=600&auto=format&fit=crop&q=70"),
        "Andaman and Nicobar Islands" | "The Dadra and Nagar Haveli and Daman and Diu" => {
            Some("https://images.unsplash.com/photo-1507525428034-b723cf961d3e?w=600&auto=format&fit=crop&q=70")
        }
        "Ladakh" => Some("https://images.unsplash.com/photo-1506197603052-3cc9c3a201bd?w=600&auto=format&fit=crop&q=70"),
        _ => None,
    }
}

fn build_frontend_geo_data(input_path: &Path) -> anyhow::Result<FrontendGeoData> {
    let raw = std::fs::read_to_string(input_path)
        .with_context(|| format!("failed to read `{}`", input_path.display()))?;
    let lgd: LgdDataset = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse `{}`", input_path.display()))?;

    let mut seen_codes = HashSet::with_capacity(lgd.districts.len());
    for d in &lgd.districts {
        if !seen_codes.insert(d.lgd_code) {
            bail!("duplicate district lgd_code found: {}", d.lgd_code);
        }
        if !d.latitude.is_finite() || !d.longitude.is_finite() {
            bail!("non-finite coordinates on district `{}`", d.name);
        }
    }

    let mut states = BTreeMap::new();
    for s in lgd.states {
        let image_url = state_image_url(&s.name).map(str::to_string);
        states.insert(
            s.name,
            GeoStateEntry {
                iso: s.iso,
                lgd_code: s.lgd_code,
                state_type: s.state_type,
                image_url,
            },
        );
    }

    let districts = lgd
        .districts
        .into_iter()
        .map(|d| GeoDistrictEntry {
            n: d.name,
            s: d.state,
            lgd_code: d.lgd_code,
            lgd_state_code: d.lgd_state_code,
            ll: [d.latitude, d.longitude],
            tier: d.tier,
            e: d.elevation_m,
            sl: d.slope_deg,
            z: d.physiography_zone,
            status: d.geometry_status,
            image_url: d.image_url,
        })
        .collect::<Vec<_>>();

    Ok(FrontendGeoData {
        metadata: GeoMetadata {
            source: lgd.metadata.source,
            source_url: lgd.metadata.source_url,
            licence: lgd.metadata.licence,
            total_states_uts: lgd.metadata.total_states_uts,
            total_districts: lgd.metadata.total_districts,
            terrain_provenance: lgd.metadata.terrain_provenance,
        },
        states,
        districts,
    })
}

fn resolve_paths() -> anyhow::Result<(PathBuf, PathBuf)> {
    let cwd = std::env::current_dir().context("resolve current directory")?;
    let root = if cwd.file_name().and_then(|s| s.to_str()) == Some("landsafe-rs") {
        cwd.parent()
            .context("resolve workspace parent from landsafe-rs")?
            .to_path_buf()
    } else {
        cwd
    };
    let input = root
        .join("landsafe-rs")
        .join("data")
        .join("lgd_administrative_units.json");
    let output = root.join("frontend").join("data").join("geo_data.json");
    Ok((input, output))
}

fn main() -> anyhow::Result<()> {
    let (input, output) = resolve_paths()?;
    let geo = build_frontend_geo_data(&input)?;
    if let Some(parent) = output.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(&geo)?;
    std::fs::write(&output, json)?;
    println!(
        "Synchronized {} states/UTs and {} districts to {}",
        geo.states.len(),
        geo.districts.len(),
        output.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lgd_dataset_maps_cleanly_to_36_states_and_788_districts() {
        let input = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("data")
            .join("lgd_administrative_units.json");
        let geo = build_frontend_geo_data(&input).expect("valid LGD dataset");
        assert_eq!(geo.states.len(), 36);
        assert_eq!(geo.districts.len(), 788);
        assert_eq!(geo.metadata.total_states_uts, 36);
        assert_eq!(geo.metadata.total_districts, 788);
        assert!(geo.states.values().all(|s| s.image_url.is_some()));
    }
}
