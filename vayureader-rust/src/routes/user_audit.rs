use crate::{
    error::ApiError,
    response::success,
    services::{audit, auth},
    state::AppState,
};
use axum::{
    Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, Method},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;
use uuid::Uuid;

#[derive(Deserialize, Default)]
struct UserAuditQuery {
    action: Option<String>,
    phone: Option<String>,
    #[serde(rename = "deviceId")]
    device_id: Option<String>,
    #[serde(rename = "startDate")]
    start_date: Option<String>,
    #[serde(rename = "endDate")]
    end_date: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}

#[derive(Deserialize, Default)]
struct UserSpecificAuditQuery {
    action: Option<String>,
    #[serde(rename = "deviceId")]
    device_id: Option<String>,
    #[serde(rename = "startDate")]
    start_date: Option<String>,
    #[serde(rename = "endDate")]
    end_date: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/logs", get(logs))
        .route("/stats", get(stats))
        .route("/user/{user_id}", get(user_logs))
}

async fn logs(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<UserAuditQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "view_user_audit")?;
    let data = audit::list_user_audit_logs(
        &state,
        &audit::UserAuditFilter {
            action: query.action,
            phone: query.phone,
            device_id: query.device_id,
            start_date: query.start_date,
            end_date: query.end_date,
            ..Default::default()
        },
        query.page.unwrap_or(1),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(success(data))
}

async fn stats(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "view_user_audit")?;
    let data: Value = audit::user_audit_stats(&state).await?;
    Ok(success(data))
}

async fn user_logs(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(user_id): Path<String>,
    Query(query): Query<UserSpecificAuditQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "view_user_audit")?;
    let user_id = Uuid::parse_str(&user_id)
        .map_err(|_| ApiError::bad_request("Invalid user id format"))?
        .to_string();
    let data = audit::list_user_audit_logs_for_user(
        &state,
        &user_id,
        &audit::UserAuditFilter {
            action: query.action,
            device_id: query.device_id,
            start_date: query.start_date,
            end_date: query.end_date,
            ..Default::default()
        },
        query.page.unwrap_or(1),
        query.limit.unwrap_or(50),
    )
    .await?;
    Ok(success(data))
}
