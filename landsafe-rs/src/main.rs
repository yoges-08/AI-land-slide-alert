use std::net::SocketAddr;
use std::sync::Arc;

use landsafe_rs::api::routes::build_router;
use landsafe_rs::config::Settings;
use landsafe_rs::models::db::DbPool;
use landsafe_rs::models::seeder::seed_database;
use landsafe_rs::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let settings = Settings::from_env();
    tracing::info!(
        "Starting LANDSAFE-NER Rust API (mode={})",
        settings.landsafe_mode.as_str()
    );

    let db = DbPool::connect(&settings).await?;
    db.init_schema().await?;

    if db.count_districts().await.unwrap_or(0) == 0 {
        tracing::info!("Empty districts table detected; running initial seeder...");
        if let Err(e) = seed_database(&db, &settings).await {
            tracing::warn!("Initial auto-seed failed (continuing): {e}");
        }
    }

    let state = AppState::new(settings.clone(), db);

    if state.settings.scheduler_autostart {
        state.scheduler.start(state.db.clone()).await;
    }

    tokio::spawn(landsafe_rs::services::auto_alert::run(Arc::clone(&state)));

    if state.settings.enable_keep_alive && !state.settings.self_ping_url.is_empty() {
        let ping_url = format!(
            "{}/health",
            state.settings.self_ping_url.trim_end_matches('/')
        );
        tokio::spawn(async move {
            let client = reqwest::Client::new();
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(600));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let _ = client.get(&ping_url).send().await;
            }
        });
    }

    let app = build_router(Arc::clone(&state));
    let addr: SocketAddr = format!("0.0.0.0:{}", settings.port).parse()?;
    tracing::info!("Listening on http://{addr}");
    let listener = tokio::net::TcpListener::bind(&addr).await?;
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await?;

    state.scheduler.shutdown().await;
    Ok(())
}
