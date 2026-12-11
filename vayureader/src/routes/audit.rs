use crate::{
    error::ApiError,
    response::success,
    services::{audit, auth},
    state::AppState,
};
use axum::{
    Router,
    extract::{OriginalUri, Query, State},
    http::{HeaderMap, Method},
    response::IntoResponse,
    routing::get,
};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize, Default)]
struct AuditQuery {
    action: Option<String>,
    #[serde(rename = "resourceType")]
    resource_type: Option<String>,
    #[serde(rename = "adminName")]
    admin_name: Option<String>,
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
}

async fn logs(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<AuditQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "view_audit")?;
    let data = audit::list_admin_audit_logs(
        &state,
        &audit::AdminAuditFilter {
            action: query.action,
            resource_type: query.resource_type,
            admin_name: query.admin_name,
            start_date: query.start_date,
            end_date: query.end_date,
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
    auth::require_permission(&admin, "view_audit")?;
    let data: Value = audit::admin_audit_stats(&state).await?;
    Ok(success(data))
}
