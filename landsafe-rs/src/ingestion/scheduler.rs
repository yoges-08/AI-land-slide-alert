//! Background Ingestion Scheduler (`backend/app/ingestion/scheduler.py`).

use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

use crate::error::AppError;
use crate::ingestion::base::run_cycle;
use crate::ingestion::rate_limiter::RateLimiterRegistry;
use crate::ingestion::registry::SourceRegistry;
use crate::models::db::DbPool;

pub struct IngestionScheduler {
    pub registry: Arc<SourceRegistry>,
    pub rate_limiters: Arc<RateLimiterRegistry>,
    handles: Mutex<Vec<JoinHandle<()>>>,
}

impl IngestionScheduler {
    pub fn new(registry: Arc<SourceRegistry>, rate_limiters: Arc<RateLimiterRegistry>) -> Self {
        Self {
            registry,
            rate_limiters,
            handles: Mutex::new(Vec::new()),
        }
    }

    pub async fn start(&self, db: DbPool) {
        let mut guard = self.handles.lock().await;
        if !guard.is_empty() {
            return;
        }
        for src in self.registry.list_active_sources() {
            if !self.registry.is_verified(src.source_id()) {
                continue;
            }
            let cadence_mins = src.cadence_minutes().max(1) as u64;
            let db_c = db.clone();
            let lim_c = Arc::clone(&self.rate_limiters);
            let handle = tokio::spawn(async move {
                let mut ticker =
                    tokio::time::interval(std::time::Duration::from_secs(cadence_mins * 60));
                // Skip immediate fire at tick 0 if undesirable, or tick gently on schedule:
                ticker.tick().await;
                loop {
                    ticker.tick().await;
                    let _ = run_cycle(src.as_ref(), &db_c, &lim_c, None).await;
                }
            });
            guard.push(handle);
        }
    }

    pub async fn shutdown(&self) {
        let mut guard = self.handles.lock().await;
        for h in guard.drain(..) {
            h.abort();
        }
    }

    pub async fn trigger_now(&self, db: &DbPool, source_id: &str) -> Result<Value, AppError> {
        let Some(src) = self.registry.get(source_id) else {
            return Err(AppError::NotFound(format!(
                "Source '{source_id}' is not registered in source registry"
            )));
        };

        if !self.registry.is_verified(src.source_id()) {
            return Ok(json!({
                "source_id": source_id,
                "success": false,
                "status": "BLOCKED",
                "error": format!(
                    "Source '{source_id}' is PENDING_VERIFICATION and cannot be triggered until credentials/API are verified."
                ),
            }));
        }

        Ok(run_cycle(src.as_ref(), db, &self.rate_limiters, None).await)
    }
}
