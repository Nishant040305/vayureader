use crate::{
    error::ApiError,
    models::{AdminAction, NewAuditLog, NewUserAudit, ResourceType, UserAction},
    queue::{AUDIT_LOGS, USER_AUDIT_LOGS},
    repositories::clickhouse::{
        AdminAuditFilter as RepositoryAdminAuditFilter, AdminAuditRepository, AuditPageRequest,
        ClickHouseClient, ClickHouseError, DateRange, UserAuditFilter as RepositoryUserAuditFilter,
        UserAuditRepository,
    },
    state::AppState,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde_json::{Value, json};

const ADMIN_ACTIONS: &[&str] = &["CREATE", "UPDATE", "DELETE", "READ"];
const RESOURCE_TYPES: &[&str] = &["PDF", "DICTIONARY_WORD", "ABBREVIATION", "ADMIN"];
const USER_ACTIONS: &[&str] = &["LOGIN", "DEVICE_CHANGE", "NAME_CHANGE", "READ_PDF"];

#[derive(Clone, Debug, Default)]
pub struct AdminAuditFilter {
    pub action: Option<String>,
    pub resource_type: Option<String>,
    pub admin_name: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct UserAuditFilter {
    pub action: Option<String>,
    pub phone: Option<String>,
    pub device_id: Option<String>,
    pub user_id: Option<String>,
    pub start_date: Option<String>,
    pub end_date: Option<String>,
}

#[derive(Clone, Debug)]
pub struct AdminAuditEntry {
    pub action: String,
    pub resource_type: String,
    pub resource_id: String,
    pub admin_id: String,
    pub admin_name: String,
    pub admin_contact: String,
    pub details: Value,
}

#[derive(Clone, Debug)]
pub struct UserAuditEntry {
    pub user_id: String,
    pub phone_number: String,
    pub action: String,
    pub device_id: String,
    pub metadata: Value,
    pub timestamp: Option<DateTime<Utc>>,
}

/// Paginated admin audit records, stored and queried in ClickHouse.
pub async fn list_admin_audit_logs(
    state: &AppState,
    filter: &AdminAuditFilter,
    page: i64,
    limit: i64,
) -> Result<Value, ApiError> {
    let request = AuditPageRequest::new(page, limit);
    let range = date_range(&filter.start_date, &filter.end_date)?;
    let action = match nonempty(&filter.action).map(admin_action).transpose() {
        Ok(action) => action,
        Err(()) => return Ok(empty_page(request)),
    };
    let resource_type = match nonempty(&filter.resource_type)
        .map(resource_type)
        .transpose()
    {
        Ok(resource_type) => resource_type,
        Err(()) => return Ok(empty_page(request)),
    };
    let repository_filter = RepositoryAdminAuditFilter {
        action,
        resource_type,
        admin_name: filter.admin_name.clone(),
        date_range: range,
    };
    let result = admin_repository(state)
        .find(&repository_filter, request)
        .await
        .map_err(clickhouse_error)?;
    let logs = result
        .logs
        .iter()
        .map(|log| log.to_api_json())
        .collect::<Vec<_>>();
    Ok(json!({
        "logs": logs,
        "pagination": {
            "page": result.page,
            "limit": result.limit,
            "total": result.total,
            "totalPages": result.total_pages
        }
    }))
}

pub async fn admin_audit_stats(state: &AppState) -> Result<Value, ApiError> {
    let stats = admin_repository(state)
        .stats()
        .await
        .map_err(clickhouse_error)?;
    let by_resource_type = stats
        .by_resource_type
        .into_iter()
        .map(|group| {
            json!({
                "_id": group.resource_type,
                "actions": group.actions.into_iter().map(|item| json!({
                    "action": item.action,
                    "count": item.count
                })).collect::<Vec<_>>(),
                "total": group.total
            })
        })
        .collect::<Vec<_>>();
    let top_admins = stats
        .top_admins
        .into_iter()
        .map(|item| json!({"_id": item.name, "count": item.count}))
        .collect::<Vec<_>>();
    Ok(json!({"byResourceType": by_resource_type, "topAdmins": top_admins}))
}

pub async fn list_user_audit_logs(
    state: &AppState,
    filter: &UserAuditFilter,
    page: i64,
    limit: i64,
) -> Result<Value, ApiError> {
    let request = AuditPageRequest::new(page, limit);
    let range = date_range(&filter.start_date, &filter.end_date)?;
    let action = match nonempty(&filter.action).map(user_action).transpose() {
        Ok(action) => action,
        Err(()) => return Ok(empty_page(request)),
    };
    let repository_filter = RepositoryUserAuditFilter {
        action,
        phone: filter.phone.clone(),
        device_id: filter.device_id.clone(),
        user_id: filter.user_id.clone(),
        date_range: range,
    };
    let result = user_repository(state)
        .find(&repository_filter, request)
        .await
        .map_err(clickhouse_error)?;
    let logs = result
        .logs
        .iter()
        .map(|log| log.to_api_json())
        .collect::<Vec<_>>();
    Ok(json!({
        "logs": logs,
        "pagination": {
            "page": result.page,
            "limit": result.limit,
            "total": result.total,
            "totalPages": result.total_pages
        }
    }))
}

pub async fn user_audit_stats(state: &AppState) -> Result<Value, ApiError> {
    let stats = user_repository(state)
        .stats(30)
        .await
        .map_err(clickhouse_error)?;
    let by_action = stats
        .by_action
        .into_iter()
        .map(|item| json!({"_id": item.key, "count": item.count}))
        .collect::<Vec<_>>();
    let logins_by_day = stats
        .logins_by_day
        .into_iter()
        .map(|item| json!({"_id": item.key, "count": item.count}))
        .collect::<Vec<_>>();
    let top_users = stats
        .top_users
        .into_iter()
        .map(|item| json!({"_id": item.key, "count": item.count}))
        .collect::<Vec<_>>();
    Ok(json!({"byAction": by_action, "loginsByDay": logins_by_day, "topUsers": top_users}))
}

/// Specific-user listing uses the same filter rules and response contract as the admin listing.
pub async fn list_user_audit_logs_for_user(
    state: &AppState,
    user_id: &str,
    filter: &UserAuditFilter,
    page: i64,
    limit: i64,
) -> Result<Value, ApiError> {
    let mut filter = filter.clone();
    filter.user_id = Some(user_id.to_owned());
    list_user_audit_logs(state, &filter, page, limit).await
}

/// Insert an admin action directly into ClickHouse. Callers may choose whether audit
/// failures should fail their primary operation; unlike the legacy queue helper this
/// function returns the error rather than silently discarding it.
pub async fn log_admin_action(
    state: &AppState,
    entry: &AdminAuditEntry,
) -> Result<Value, ApiError> {
    let entry = new_admin_audit(entry)?;
    let log = admin_repository(state)
        .create(&entry)
        .await
        .map_err(clickhouse_error)?;
    Ok(log.to_api_json())
}

/// Record an audit entry without turning an already-completed application write
/// into an HTTP failure when the analytics store is unavailable.
pub async fn record_admin_action(state: &AppState, entry: AdminAuditEntry) {
    if !ADMIN_ACTIONS.contains(&entry.action.as_str())
        || !RESOURCE_TYPES.contains(&entry.resource_type.as_str())
    {
        tracing::error!(action = %entry.action, resource_type = %entry.resource_type, "refusing invalid admin audit entry");
        return;
    }
    let payload = json!({
        "action": entry.action,
        "resourceType": entry.resource_type,
        "resourceId": entry.resource_id,
        "adminId": entry.admin_id,
        "adminName": entry.admin_name,
        "adminContact": entry.admin_contact,
        "details": entry.details
    });
    if let Err(error) = state.0.bullmq.enqueue(AUDIT_LOGS, &payload).await {
        tracing::error!(%error, action = %entry.action, resource_type = %entry.resource_type, resource_id = %entry.resource_id, "audit queue unavailable; falling back to direct ClickHouse insert");
        if let Err(fallback_error) = log_admin_action(state, &entry).await {
            tracing::error!(%fallback_error, action = %entry.action, resource_type = %entry.resource_type, resource_id = %entry.resource_id, "failed to persist admin audit entry");
        }
    }
}

/// Queue a user audit event. If Redis is unavailable, preserve the event by
/// writing it directly to ClickHouse rather than losing the audit record.
pub async fn record_user_action(state: &AppState, entry: UserAuditEntry) {
    if !USER_ACTIONS.contains(&entry.action.as_str()) {
        tracing::error!(action = %entry.action, "refusing invalid user audit entry");
        return;
    }
    let payload = json!({
        "userId": entry.user_id,
        "phoneNumber": entry.phone_number,
        "action": entry.action,
        "deviceId": entry.device_id,
        "metadata": entry.metadata,
        "timestamp": entry.timestamp
    });
    if let Err(error) = state.0.bullmq.enqueue(USER_AUDIT_LOGS, &payload).await {
        tracing::error!(%error, action = %entry.action, user_id = %entry.user_id, "user audit queue unavailable; falling back to direct ClickHouse insert");
        if let Err(fallback_error) = log_user_action(state, &entry).await {
            tracing::error!(%fallback_error, action = %entry.action, user_id = %entry.user_id, "failed to persist user audit entry");
        }
    }
}

pub async fn log_user_action(state: &AppState, entry: &UserAuditEntry) -> Result<Value, ApiError> {
    let entry = new_user_audit(entry)?;
    let log = user_repository(state)
        .create(&entry)
        .await
        .map_err(clickhouse_error)?;
    Ok(log.to_api_json())
}

pub async fn log_admin_actions(
    state: &AppState,
    entries: &[AdminAuditEntry],
) -> Result<Vec<Value>, ApiError> {
    let entries = entries
        .iter()
        .map(new_admin_audit)
        .collect::<Result<Vec<_>, _>>()?;
    let logs = admin_repository(state)
        .create_batch(&entries)
        .await
        .map_err(clickhouse_error)?;
    Ok(logs.iter().map(|log| log.to_api_json()).collect())
}

pub async fn log_user_actions(
    state: &AppState,
    entries: &[UserAuditEntry],
) -> Result<Vec<Value>, ApiError> {
    let entries = entries
        .iter()
        .map(new_user_audit)
        .collect::<Result<Vec<_>, _>>()?;
    let logs = user_repository(state)
        .create_batch(&entries)
        .await
        .map_err(clickhouse_error)?;
    Ok(logs.iter().map(|log| log.to_api_json()).collect())
}

pub(crate) fn admin_entry(payload: &Value) -> AdminAuditEntry {
    AdminAuditEntry {
        action: string(payload, &["action"]),
        resource_type: string(payload, &["resourceType", "resource_type"]),
        resource_id: string(payload, &["resourceId", "resource_id"]),
        admin_id: string(payload, &["adminId", "admin_id"]),
        admin_name: string_default(payload, &["adminName", "admin_name"], "Unknown"),
        admin_contact: string_default(payload, &["adminContact", "admin_contact"], "Unknown"),
        details: payload
            .get("details")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
    }
}

pub(crate) fn user_entry(payload: &Value) -> UserAuditEntry {
    let timestamp = payload
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
        .map(|datetime| datetime.with_timezone(&Utc));
    UserAuditEntry {
        user_id: string(payload, &["userId", "user_id"]),
        phone_number: string(payload, &["phone_number", "phoneNumber"]),
        action: string(payload, &["action"]),
        device_id: string(payload, &["deviceId", "device_id"]),
        metadata: payload
            .get("metadata")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({})),
        timestamp,
    }
}

fn string(payload: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| payload.get(key).and_then(Value::as_str))
        .unwrap_or_default()
        .to_owned()
}

fn string_default(payload: &Value, keys: &[&str], default: &str) -> String {
    keys.iter()
        .find_map(|key| payload.get(key).and_then(Value::as_str))
        .unwrap_or(default)
        .to_owned()
}

fn new_admin_audit(entry: &AdminAuditEntry) -> Result<NewAuditLog, ApiError> {
    Ok(NewAuditLog {
        action: admin_action(&entry.action)
            .map_err(|()| ApiError::bad_request("Invalid admin audit action or resource type"))?,
        resource_type: resource_type(&entry.resource_type)
            .map_err(|()| ApiError::bad_request("Invalid admin audit action or resource type"))?,
        resource_id: entry.resource_id.clone(),
        admin_id: entry.admin_id.clone(),
        admin_name: entry.admin_name.clone(),
        admin_contact: entry.admin_contact.clone(),
        details: entry.details.clone(),
    })
}

fn new_user_audit(entry: &UserAuditEntry) -> Result<NewUserAudit, ApiError> {
    Ok(NewUserAudit {
        user_id: entry.user_id.clone(),
        phone_number: entry.phone_number.clone(),
        action: user_action(&entry.action)
            .map_err(|()| ApiError::bad_request("Invalid user audit action"))?,
        device_id: Some(entry.device_id.clone()),
        metadata: entry.metadata.clone(),
        timestamp: entry.timestamp,
    })
}

fn admin_repository(state: &AppState) -> AdminAuditRepository {
    AdminAuditRepository::new(clickhouse_client(state))
}

fn user_repository(state: &AppState) -> UserAuditRepository {
    UserAuditRepository::new(clickhouse_client(state))
}

fn clickhouse_client(state: &AppState) -> ClickHouseClient {
    let config = &state.0.config;
    ClickHouseClient::new(
        state.0.http.clone(),
        config.clickhouse_url.clone(),
        config.clickhouse_database.clone(),
        config.clickhouse_user.clone(),
        config.clickhouse_password.clone(),
    )
}

fn clickhouse_error(error: ClickHouseError) -> ApiError {
    tracing::error!(%error, "ClickHouse audit repository operation failed");
    match error {
        ClickHouseError::Json(_) => ApiError::internal(),
        ClickHouseError::Http(_) | ClickHouseError::Response { .. } => ApiError::new(
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "DEPENDENCY_UNAVAILABLE",
            "ClickHouse is temporarily unavailable",
        ),
    }
}

fn admin_action(value: &str) -> Result<AdminAction, ()> {
    match value {
        "CREATE" => Ok(AdminAction::Create),
        "UPDATE" => Ok(AdminAction::Update),
        "DELETE" => Ok(AdminAction::Delete),
        "READ" => Ok(AdminAction::Read),
        _ => Err(()),
    }
}

fn resource_type(value: &str) -> Result<ResourceType, ()> {
    match value {
        "PDF" => Ok(ResourceType::Pdf),
        "DICTIONARY_WORD" => Ok(ResourceType::DictionaryWord),
        "ABBREVIATION" => Ok(ResourceType::Abbreviation),
        "ADMIN" => Ok(ResourceType::Admin),
        _ => Err(()),
    }
}

fn user_action(value: &str) -> Result<UserAction, ()> {
    match value {
        "LOGIN" => Ok(UserAction::Login),
        "DEVICE_CHANGE" => Ok(UserAction::DeviceChange),
        "NAME_CHANGE" => Ok(UserAction::NameChange),
        "READ_PDF" => Ok(UserAction::ReadPdf),
        _ => Err(()),
    }
}

fn date_range(start: &Option<String>, end: &Option<String>) -> Result<DateRange, ApiError> {
    Ok(DateRange {
        start: nonempty(start).map(parse_date).transpose()?,
        end: nonempty(end).map(parse_date).transpose()?,
    })
}

fn parse_date(value: &str) -> Result<DateTime<Utc>, ApiError> {
    DateTime::parse_from_rfc3339(value)
        .map(|date| date.with_timezone(&Utc))
        .or_else(|_| {
            NaiveDate::parse_from_str(value, "%Y-%m-%d")
                .map(|date| date.and_hms_opt(0, 0, 0).expect("valid time"))
                .map(|date| DateTime::from_naive_utc_and_offset(date, Utc))
        })
        .or_else(|_| {
            NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                .map(|date| DateTime::from_naive_utc_and_offset(date, Utc))
        })
        .map_err(|_| ApiError::bad_request("startDate and endDate must be valid dates"))
}

fn empty_page(request: AuditPageRequest) -> Value {
    let page = request.page.max(1);
    let limit = request.limit.clamp(1, 100);
    json!({
        "logs": [],
        "pagination": {"page": page, "limit": limit, "total": 0, "totalPages": 0}
    })
}

fn nonempty(value: &Option<String>) -> Option<&str> {
    value.as_deref().filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_normalized_and_invalid_dates_rejected() {
        assert_eq!(
            parse_date("2024-01-02")
                .unwrap()
                .format("%Y-%m-%d %H:%M:%S%.3f")
                .to_string(),
            "2024-01-02 00:00:00.000"
        );
        assert!(parse_date("not-a-date").is_err());
    }

    #[test]
    fn unknown_filter_values_match_no_rows_instead_of_being_ignored() {
        assert!(admin_action("PURGE").is_err());
        assert!(resource_type("OTHER").is_err());
        assert!(user_action("PURGE").is_err());
    }

    #[test]
    fn queue_entries_keep_their_action_allowlists() {
        assert_eq!(ADMIN_ACTIONS.len(), AdminAction::ALL.len());
        assert_eq!(RESOURCE_TYPES.len(), ResourceType::ALL.len());
        assert_eq!(USER_ACTIONS.len(), UserAction::ALL.len());
    }

    #[test]
    fn bullmq_admin_payload_is_mapped_from_legacy_camel_case_fields() {
        let entry = admin_entry(&json!({
            "action": "CREATE",
            "resourceType": "PDF",
            "resourceId": "pdf-1",
            "adminId": "admin-1",
            "adminName": "Operator",
            "adminContact": "operator@example.test",
            "details": {"title": "Manual"}
        }));
        assert_eq!(entry.resource_type, "PDF");
        assert_eq!(entry.resource_id, "pdf-1");
        assert_eq!(entry.admin_contact, "operator@example.test");
        assert_eq!(entry.details["title"], "Manual");
    }

    #[test]
    fn bullmq_user_payload_maps_legacy_aliases_and_timestamp() {
        let entry = user_entry(&json!({
            "user_id": "user-1",
            "phoneNumber": "+1000",
            "action": "LOGIN",
            "device_id": "device-1",
            "timestamp": "2024-01-02T03:04:05Z"
        }));
        assert_eq!(entry.user_id, "user-1");
        assert_eq!(entry.phone_number, "+1000");
        assert_eq!(entry.device_id, "device-1");
        assert!(entry.timestamp.is_some());
    }
}
