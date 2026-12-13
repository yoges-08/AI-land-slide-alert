//! Freshness tiers and canonical unavailable-source payloads.

use chrono::{DateTime, Utc};
use serde::Serialize;

use crate::config::{
    AGING_MULTIPLIER, FRESH_MULTIPLIER, RECENT_MULTIPLIER, SOURCE_CADENCE, SOURCE_ID_ALIASES,
};

pub const FRESH: &str = "FRESH";
pub const RECENT: &str = "RECENT";
pub const AGING: &str = "AGING";
pub const STALE: &str = "STALE";
pub const OFFLINE: &str = "OFFLINE";
pub const NO_DATA: &str = "NO_DATA";

pub fn canonical_source_key(source_key: &str) -> String {
    let key = source_key.trim().to_ascii_lowercase();
    if let Some(mapped) = SOURCE_ID_ALIASES.get(key.as_str()) {
        return (*mapped).to_string();
    }
    if SOURCE_CADENCE.contains_key(key.as_str()) {
        return key;
    }
    let normalized = key.replace('-', "_");
    SOURCE_ID_ALIASES
        .get(normalized.as_str())
        .map(|s| (*s).to_string())
        .unwrap_or(normalized)
}

pub fn freshness_tier(
    source_key: &str,
    observed_at: Option<DateTime<Utc>>,
    now: Option<DateTime<Utc>>,
) -> &'static str {
    let Some(obs_utc) = observed_at else {
        return NO_DATA;
    };
    let canonical = canonical_source_key(source_key);
    let Some(cfg) = SOURCE_CADENCE.get(canonical.as_str()) else {
        return NO_DATA;
    };
    let ref_utc = now.unwrap_or_else(Utc::now);
    let age_s = (ref_utc - obs_utc).num_seconds();
    let cadence = cfg.cadence_s;
    if age_s <= cadence * FRESH_MULTIPLIER {
        FRESH
    } else if age_s <= cadence * RECENT_MULTIPLIER {
        RECENT
    } else if age_s <= cadence * AGING_MULTIPLIER {
        AGING
    } else {
        STALE
    }
}

pub fn liveness(source_key: &str) -> &'static str {
    let canonical = canonical_source_key(source_key);
    SOURCE_CADENCE
        .get(canonical.as_str())
        .map(|cfg| cfg.liveness)
        .unwrap_or("LATEST_AVAILABLE")
}

#[derive(Debug, Clone, Serialize)]
pub struct UnavailablePayload {
    pub status: &'static str,
    pub source: String,
    pub liveness: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<String>,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending: Option<String>,
}

pub fn no_data(
    source: &str,
    reason: &str,
    last_success_at: Option<String>,
    pending: Option<String>,
    offline: bool,
) -> UnavailablePayload {
    UnavailablePayload {
        status: if offline { OFFLINE } else { NO_DATA },
        source: source.to_string(),
        liveness: liveness(source),
        last_success_at,
        reason: reason.to_string(),
        pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn canonical_key_resolves_aliases_and_hyphens() {
        assert_eq!(canonical_source_key("Open-Meteo"), "open_meteo");
        assert_eq!(canonical_source_key("NASA_GPM_IMERG"), "gpm_imerg");
        assert_eq!(canonical_source_key("MOSDAC_INSAT3D_QPE"), "insat_3d_qpe");
    }

    #[test]
    fn freshness_tiers_follow_cadence_multipliers() {
        let now = Utc::now();
        assert_eq!(
            freshness_tier("open_meteo", Some(now - Duration::minutes(30)), Some(now)),
            FRESH
        );
        assert_eq!(
            freshness_tier("open_meteo", Some(now - Duration::minutes(90)), Some(now)),
            RECENT
        );
        assert_eq!(
            freshness_tier("open_meteo", Some(now - Duration::hours(4)), Some(now)),
            AGING
        );
        assert_eq!(
            freshness_tier("open_meteo", Some(now - Duration::hours(7)), Some(now)),
            STALE
        );
        assert_eq!(freshness_tier("open_meteo", None, Some(now)), NO_DATA);
    }

    #[test]
    fn no_data_never_emits_numeric_values() {
        let val = serde_json::to_value(no_data("Open-Meteo", "timeout", None, None, true))
            .expect("serialize");
        assert_eq!(val["status"], "OFFLINE");
        assert_eq!(val["reason"], "timeout");
        assert!(val.get("rainfall_24h").is_none());
    }
}
