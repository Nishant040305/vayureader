use crate::state::AppState;
use redis::AsyncCommands;
use serde::{Serialize, de::DeserializeOwned};

pub async fn get_json<T: DeserializeOwned>(state: &AppState, key: &str) -> Option<T> {
    let mut redis = state.0.redis.clone();
    match redis.get::<_, Option<String>>(key).await {
        Ok(Some(value)) => match serde_json::from_str(&value) {
            Ok(value) => Some(value),
            Err(error) => {
                tracing::warn!(%error, key, "discarding invalid cache entry");
                None
            }
        },
        Ok(None) => None,
        Err(error) => {
            tracing::warn!(%error, "redis cache read failed; bypassing cache");
            None
        }
    }
}

pub async fn set_json<T: Serialize>(state: &AppState, key: &str, value: &T, ttl_seconds: u64) {
    let Ok(encoded) = serde_json::to_string(value) else {
        return;
    };
    let mut redis = state.0.redis.clone();
    if let Err(error) = redis.set_ex::<_, _, ()>(key, encoded, ttl_seconds).await {
        tracing::warn!(%error, "redis cache write failed");
    }
}

pub async fn delete(state: &AppState, key: &str) {
    let mut redis = state.0.redis.clone();
    if let Err(error) = redis.del::<_, ()>(key).await {
        tracing::warn!(%error, "redis cache delete failed");
    }
}

pub async fn delete_pattern(state: &AppState, pattern: &str) {
    let mut redis = state.0.redis.clone();
    let mut cursor = 0_u64;
    loop {
        let result: Result<(u64, Vec<String>), _> = redis::cmd("SCAN")
            .arg(cursor)
            .arg("MATCH")
            .arg(pattern)
            .arg("COUNT")
            .arg(256)
            .query_async(&mut redis)
            .await;
        let Ok((next, keys)) = result else {
            return;
        };
        if !keys.is_empty() {
            let _: Result<(), _> = redis.del(keys).await;
        }
        cursor = next;
        if cursor == 0 {
            break;
        }
    }
}
