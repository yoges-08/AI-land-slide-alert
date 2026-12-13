//! Ingestion Source Registry (`backend/app/ingestion/registry.py`).

use dashmap::DashMap;
use std::sync::Arc;

use crate::config::{is_source_verified, Settings};
use crate::ingestion::base::IngestionSource;
use crate::ingestion::sources::{
    CopernicusSentinel1Source, CopernicusSentinel2Source, MosdacInsat3dSource, NasaFirmsSource,
    NasaGpmSource, OpenMeteoSource, UsgsEarthquakeSource,
};
use crate::services::satellite_service::SatelliteService;
use crate::services::weather_service::WeatherService;

#[derive(Default)]
pub struct SourceRegistry {
    sources: DashMap<String, Arc<dyn IngestionSource>>,
}

impl SourceRegistry {
    pub fn with_defaults(
        settings: &Settings,
        weather_service: Arc<WeatherService>,
        satellite_service: Arc<SatelliteService>,
    ) -> Self {
        let reg = Self::default();
        reg.register(Arc::new(MosdacInsat3dSource::new(settings.clone())));
        reg.register(Arc::new(NasaGpmSource::new(settings.clone())));
        reg.register(Arc::new(OpenMeteoSource::new(settings, weather_service)));
        reg.register(Arc::new(UsgsEarthquakeSource::default()));
        reg.register(Arc::new(CopernicusSentinel1Source {
            settings: settings.clone(),
            satellite_service: Arc::clone(&satellite_service),
        }));
        reg.register(Arc::new(CopernicusSentinel2Source {
            settings: settings.clone(),
            satellite_service: Arc::clone(&satellite_service),
        }));
        reg.register(Arc::new(NasaFirmsSource {
            settings: settings.clone(),
            satellite_service,
        }));
        reg
    }

    pub fn register(&self, source: Arc<dyn IngestionSource>) {
        let key = source.source_id().trim().to_ascii_lowercase();
        self.sources.insert(key, source);
    }

    pub fn get(&self, source_id: &str) -> Option<Arc<dyn IngestionSource>> {
        let key = source_id.trim().to_ascii_lowercase();
        self.sources.get(&key).map(|e| Arc::clone(e.value()))
    }

    pub fn is_verified(&self, source_id: &str) -> bool {
        is_source_verified(source_id)
    }

    pub fn list_sources(&self) -> Vec<Arc<dyn IngestionSource>> {
        self.sources.iter().map(|e| Arc::clone(e.value())).collect()
    }

    pub fn list_active_sources(&self) -> Vec<Arc<dyn IngestionSource>> {
        self.sources
            .iter()
            .filter(|e| e.value().is_active() && self.is_verified(e.value().source_id()))
            .map(|e| Arc::clone(e.value()))
            .collect()
    }
}
