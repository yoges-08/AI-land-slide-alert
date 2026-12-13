use landsafe_rs::config::Settings;
use landsafe_rs::models::db::DbPool;
use landsafe_rs::models::seeder::seed_database;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let settings = Settings::from_env();
    let db = DbPool::connect(&settings).await?;
    seed_database(&db, &settings).await?;
    let states = db.count_states().await?;
    let districts = db.count_districts().await?;
    println!("Database seeding completed: {states} states/UTs, {districts} districts.");
    Ok(())
}
