//! Operational mode helpers (production vs demo).

use crate::config::{LandsafeMode, Settings};

pub const DEMO_LABEL: &str = "DEMO DATA";

pub fn is_demo(settings: &Settings) -> bool {
    settings.landsafe_mode == LandsafeMode::Demo
}

pub fn is_production(settings: &Settings) -> bool {
    settings.landsafe_mode == LandsafeMode::Production
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_helpers_distinguish_production_and_demo() {
        let mut settings = Settings::from_env();
        settings.landsafe_mode = LandsafeMode::Production;
        assert!(is_production(&settings));
        assert!(!is_demo(&settings));

        settings.landsafe_mode = LandsafeMode::Demo;
        assert!(!is_production(&settings));
        assert!(is_demo(&settings));
    }
}
