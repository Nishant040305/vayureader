use crate::{config::Config, error::ApiError, queue::BullMqQueues};
use redis::aio::ConnectionManager;
use sqlx::{PgPool, postgres::PgPoolOptions};
use std::{sync::Arc, time::Duration};
use tokio::sync::broadcast;

#[derive(Clone)]
pub struct AppState(pub Arc<InnerState>);

pub struct InnerState {
    pub config: Arc<Config>,
    pub db: PgPool,
    pub redis: ConnectionManager,
    pub redis_client: redis::Client,
    pub bullmq: BullMqQueues,
    pub http: reqwest::Client,
    pub events: broadcast::Sender<DomainEvent>,
    pub file_work: Arc<tokio::sync::Semaphore>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DomainEvent {
    #[serde(rename = "event")]
    pub name: String,
    pub data: serde_json::Value,
}

impl AppState {
    pub async fn connect(config: Arc<Config>) -> Result<Self, ApiError> {
        let db = PgPoolOptions::new()
            .max_connections(config.db_max_connections)
            .min_connections(config.db_min_connections)
            .acquire_timeout(Duration::from_secs(5))
            .connect(&config.database_url)
            .await?;
        sqlx::query("SELECT 1").execute(&db).await?;

        let redis_client =
            redis::Client::open(config.redis_url.as_str()).map_err(ApiError::from)?;
        let redis = ConnectionManager::new(redis_client.clone())
            .await
            .map_err(ApiError::from)?;
        let bullmq = BullMqQueues::connect(
            &config.redis_url,
            config.queue_max_attempts,
            Duration::from_millis(config.queue_retry_delay_ms),
        )
        .await
        .map_err(|error| {
            tracing::error!(%error, "cannot initialize native BullMQ queues");
            ApiError::internal()
        })?;

        tokio::fs::create_dir_all(&config.upload_dir)
            .await
            .map_err(|error| {
                tracing::error!(%error, "cannot create upload directory");
                ApiError::internal()
            })?;

        let (events, _) = broadcast::channel(512);
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(10))
            .user_agent(concat!("vayureader-rust/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|error| {
                tracing::error!(%error, "cannot create http client");
                ApiError::internal()
            })?;

        Ok(Self(Arc::new(InnerState {
            config,
            db,
            redis,
            redis_client,
            bullmq,
            http,
            events,
            file_work: Arc::new(tokio::sync::Semaphore::new(2)),
        })))
    }
}
