//! Shared Application State for Axum Handlers & Background Tasks.

use serde_json::Value;
use std::sync::Arc;

use crate::config::Settings;
use crate::core::rate_limit::RateLimiter;
use crate::ingestion::rate_limiter::RateLimiterRegistry;
use crate::ingestion::registry::SourceRegistry;
use crate::ingestion::scheduler::IngestionScheduler;
use crate::ml::MlEngine;
use crate::models::db::DbPool;
use crate::services::alert_service::AlertService;
use crate::services::evacuation_service::{load_shelters, ShelterRecord};
use crate::services::locations::load_all_locations;
use crate::services::notification_service::NotificationService;
use crate::services::satellite_service::SatelliteService;
use crate::services::weather_service::WeatherService;

pub struct AppState {
    pub settings: Settings,
    pub db: DbPool,
    pub ml_engine: Option<MlEngine>,
    pub rate_limiter: RateLimiter,
    pub source_limiters: Arc<RateLimiterRegistry>,
    pub weather_service: Arc<WeatherService>,
    pub satellite_service: Arc<SatelliteService>,
    pub alert_service: AlertService,
    pub notification_service: NotificationService,
    pub shelters: Vec<ShelterRecord>,
    pub locations: Vec<Value>,
    pub source_registry: Arc<SourceRegistry>,
    pub scheduler: IngestionScheduler,
    pub otps: dashmap::DashMap<String, (String, std::time::Instant, u8)>,
}

impl AppState {
    pub fn new(settings: Settings, db: DbPool) -> Arc<Self> {
        let ml_engine = MlEngine::try_load(&settings);
        let rate_limiter = RateLimiter::new();
        let source_limiters = Arc::new(RateLimiterRegistry::with_defaults());
        let weather_service = Arc::new(WeatherService::new(
            &settings,
            source_limiters.get("open_meteo"),
        ));
        let satellite_service = Arc::new(SatelliteService::new(settings.clone()));
        let alert_service = AlertService::new();
        let notification_service = NotificationService::new();
        let shelters = load_shelters(&settings.data_dir);
        let locations = load_all_locations(&settings.data_dir);
        let source_registry = Arc::new(SourceRegistry::with_defaults(
            &settings,
            Arc::clone(&weather_service),
            Arc::clone(&satellite_service),
        ));
        let scheduler =
            IngestionScheduler::new(Arc::clone(&source_registry), Arc::clone(&source_limiters));

        Arc::new(Self {
            settings,
            db,
            ml_engine,
            rate_limiter,
            source_limiters,
            weather_service,
            satellite_service,
            alert_service,
            notification_service,
            shelters,
            locations,
            source_registry,
            scheduler,
            otps: dashmap::DashMap::new(),
        })
    }
}
