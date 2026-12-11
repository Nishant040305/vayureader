use crate::{
    error::ApiError,
    state::{AppState, DomainEvent},
};
use redis::AsyncCommands;
use serde_json::Value;

const CHANNEL: &str = "pdf:events";

pub async fn publish_pdf(state: &AppState, name: &str, data: Value) -> Result<(), ApiError> {
    let mut data = data;
    data["timestamp"] = serde_json::json!(chrono::Utc::now());
    let event = DomainEvent {
        name: name.to_owned(),
        data,
    };
    let serialized = serde_json::to_string(&event).map_err(|_| ApiError::internal())?;
    let mut redis = state.0.redis.clone();
    let _: i64 = redis
        .publish(CHANNEL, serialized)
        .await
        .map_err(ApiError::from)?;
    Ok(())
}

pub async fn subscribe(state: AppState) {
    loop {
        let mut pubsub = match state.0.redis_client.get_async_pubsub().await {
            Ok(pubsub) => pubsub,
            Err(error) => {
                tracing::error!(%error, "redis pubsub connection failed; retrying");
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                continue;
            }
        };
        if let Err(error) = pubsub.subscribe(CHANNEL).await {
            tracing::error!(%error, "redis pubsub subscribe failed; retrying");
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            continue;
        }
        let mut stream = pubsub.on_message();
        use futures_util::StreamExt;
        while let Some(message) = stream.next().await {
            let Ok(payload) = message.get_payload::<String>() else {
                continue;
            };
            let Ok(event) = serde_json::from_str::<DomainEvent>(&payload) else {
                continue;
            };
            let _ = state.0.events.send(event);
        }
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
}
