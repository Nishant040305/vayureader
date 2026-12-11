use crate::{
    error::ApiError,
    models::{Abbreviation, NewAbbreviation},
    repositories::postgres::{AbbreviationRepository, PageRequest},
    response::{success, success_message},
    services::{
        audit::{self, AdminAuditEntry},
        auth, cache,
    },
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

#[derive(Deserialize)]
struct SearchParams {
    search: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}
#[derive(Deserialize)]
struct Input {
    abbreviation: String,
    #[serde(rename = "fullForm")]
    full_form: String,
}
#[derive(Deserialize)]
struct BulkRow {
    abbreviation: String,
    #[serde(rename = "fullForm")]
    full_form: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(search).post(create))
        .route("/all", get(all))
        .route("/export/all", get(export_all))
        .route("/bulk", post(bulk))
        .route("/{value}", get(lookup).put(update).delete(remove))
}

async fn search(
    State(state): State<AppState>,
    Query(query): Query<SearchParams>,
) -> Result<impl IntoResponse, ApiError> {
    let term = query.search.unwrap_or_default().trim().to_owned();
    let key = if term.is_empty() {
        "abbr:all".to_owned()
    } else {
        format!("abbr:search:{}", term.to_uppercase())
    };
    if let Some(cached) = cache::get_json::<Value>(&state, &key).await {
        return Ok(success(cached));
    }
    let rows = if term.is_empty() {
        let repository = AbbreviationRepository::new(state.0.db.clone());
        let mut rows = Vec::new();
        let mut cursor = None;
        loop {
            let page = repository.find_page_after(cursor.as_deref(), 1000).await?;
            if page.is_empty() {
                break;
            }
            cursor = page.last().map(|row| row.abbreviation.clone());
            rows.extend(page);
        }
        rows
    } else {
        if term.chars().count() > 255 {
            return Err(ApiError::bad_request(
                "Search term must not exceed 255 characters",
            ));
        }
        let limit = query.limit.unwrap_or(100).clamp(1, 100);
        let page = query.page.unwrap_or(1).max(1);
        let offset = page.saturating_sub(1).saturating_mul(limit);
        AbbreviationRepository::new(state.0.db.clone())
            .search_ranked_page(&term, PageRequest::new(limit, offset))
            .await?
            .items
    };
    let result = rows.iter().map(to_json).collect::<Vec<_>>();
    cache::set_json(
        &state,
        &key,
        &result,
        if term.is_empty() { 3600 } else { 1800 },
    )
    .await;
    Ok(success(json!(result)))
}

async fn all(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<SearchParams>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &Method::GET, &uri).await?;
    let page = query.page.unwrap_or(1).clamp(1, 1_000_000);
    let limit = query.limit.unwrap_or(100).clamp(1, 500);
    let offset = (page - 1).saturating_mul(limit);
    let result = AbbreviationRepository::new(state.0.db.clone())
        .list_page_by_created_at(PageRequest::new(limit, offset))
        .await?;
    Ok(success(
        json!({"abbreviations":result.items.iter().map(to_json).collect::<Vec<_>>(),"pagination":{"page":page,"limit":limit,"total":result.total,"totalPages":(result.total+limit-1)/limit}}),
    ))
}

async fn lookup(
    State(state): State<AppState>,
    Path(value): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let term = value.trim().to_uppercase();
    let key = format!("abbr:{term}");
    if let Some(cached) = cache::get_json::<Value>(&state, &key).await {
        return Ok(success(cached));
    }
    let row = AbbreviationRepository::new(state.0.db.clone())
        .find_by_abbreviation(&term)
        .await?
        .ok_or_else(|| ApiError::not_found("Abbreviation not found"))?;
    let value = to_json(&row);
    cache::set_json(&state, &key, &value, 86_400).await;
    Ok(success(value))
}

async fn create(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(input): Json<Input>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_abbreviations")?;
    let item = NewAbbreviation {
        abbreviation: valid_abbr(&input.abbreviation)?,
        full_form: valid_full_form(&input.full_form)?,
    };
    let row = AbbreviationRepository::new(state.0.db.clone())
        .create(&item)
        .await?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "CREATE".into(),
            resource_type: "ABBREVIATION".into(),
            resource_id: row.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"abbreviation":row.abbreviation,"fullForm":row.full_form}),
        },
    )
    .await;
    invalidate(&state, &row.abbreviation).await;
    Ok((
        StatusCode::CREATED,
        success_message(to_json(&row), "Abbreviation created successfully"),
    ))
}

async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    Json(input): Json<Input>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_abbreviations")?;
    let id = Uuid::parse_str(&raw).map_err(|_| ApiError::bad_request("Invalid id format"))?;
    let repository = AbbreviationRepository::new(state.0.db.clone());
    let old = repository
        .find_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("Abbreviation not found"))?;
    let item = NewAbbreviation {
        abbreviation: valid_abbr(&input.abbreviation)?,
        full_form: valid_full_form(&input.full_form)?,
    };
    let row = repository
        .update(id, &item)
        .await?
        .ok_or_else(|| ApiError::not_found("Abbreviation not found"))?;
    audit::record_admin_action(&state, AdminAuditEntry {
        action: "UPDATE".into(), resource_type: "ABBREVIATION".into(),
        resource_id: row.id.to_string(), admin_id: admin.id.to_string(),
        admin_name: admin.name.clone(), admin_contact: admin.contact.clone(),
        details: json!({"oldAbbreviation":old.abbreviation,"newAbbreviation":row.abbreviation,"fullForm":row.full_form}),
    }).await;
    invalidate(&state, &old.abbreviation).await;
    invalidate(&state, &row.abbreviation).await;
    Ok(success_message(
        to_json(&row),
        "Abbreviation updated successfully",
    ))
}

async fn remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_abbreviations")?;
    let id = Uuid::parse_str(&raw).map_err(|_| ApiError::bad_request("Invalid id format"))?;
    let old = AbbreviationRepository::new(state.0.db.clone())
        .delete(id)
        .await?
        .ok_or_else(|| ApiError::not_found("Abbreviation not found"))?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "DELETE".into(),
            resource_type: "ABBREVIATION".into(),
            resource_id: id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"abbreviation":old.abbreviation}),
        },
    )
    .await;
    invalidate(&state, &old.abbreviation).await;
    Ok(success_message(
        Value::Null,
        "Abbreviation deleted successfully",
    ))
}

async fn bulk(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(items): Json<Vec<BulkRow>>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_abbreviations")?;
    if items.is_empty() {
        return Err(ApiError::bad_request(
            "Input must be a non-empty array of abbreviations",
        ));
    }
    let mut processed = 0_usize;
    let mut valid_items = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if let (Ok(abbreviation), Ok(full_form)) = (
            valid_abbr(&item.abbreviation),
            valid_full_form(&item.full_form),
        ) {
            processed += 1;
            if seen.insert(abbreviation.clone()) {
                valid_items.push(NewAbbreviation {
                    abbreviation,
                    full_form,
                });
            }
        }
    }
    let repository = AbbreviationRepository::new(state.0.db.clone());
    let mut inserted = 0_u64;
    for batch in valid_items.chunks(500) {
        inserted += repository.insert_many(batch).await?;
    }
    audit::record_admin_action(&state, AdminAuditEntry {
        action: "CREATE".into(), resource_type: "ABBREVIATION".into(),
        resource_id: "bulk-upload".into(), admin_id: admin.id.to_string(),
        admin_name: admin.name.clone(), admin_contact: admin.contact.clone(),
        details: json!({"processed":processed,"inserted":inserted,"skipped":processed as u64-inserted}),
    }).await;
    cache::delete(&state, "abbr:all").await;
    cache::delete_pattern(&state, "abbr:search:*").await;
    Ok((
        StatusCode::CREATED,
        success(json!({"imported":inserted,"skipped":processed as u64-inserted,"errors":[]})),
    ))
}

async fn export_all(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_abbreviations")?;
    let rows = AbbreviationRepository::new(state.0.db.clone())
        .export_all()
        .await?;
    let values = rows
        .iter()
        .map(|row| json!({"abbreviation":row.abbreviation,"fullForm":row.full_form}))
        .collect::<Vec<_>>();
    let count = values.len();
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "READ".into(),
            resource_type: "ABBREVIATION".into(),
            resource_id: "export-all".into(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name,
            admin_contact: admin.contact,
            details: json!({"count":count,"operation":"export"}),
        },
    )
    .await;
    Ok(success(json!(values)))
}

async fn invalidate(state: &AppState, abbreviation: &str) {
    cache::delete(state, &format!("abbr:{}", abbreviation.to_uppercase())).await;
    cache::delete(state, "abbr:all").await;
    cache::delete_pattern(state, "abbr:search:*").await;
}
fn valid_abbr(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 255
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -'.()/".contains(c))
    {
        return Err(ApiError::bad_request(
            "Abbreviation contains invalid characters",
        ));
    }
    Ok(value.to_uppercase())
}
fn valid_full_form(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 100
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -_".contains(c))
    {
        return Err(ApiError::bad_request(
            "Full form contains invalid characters",
        ));
    }
    Ok(value.to_owned())
}
fn to_json(row: &Abbreviation) -> Value {
    json!({"id":row.id,"_id":row.id,"abbreviation":row.abbreviation,"fullForm":row.full_form,"createdAt":row.created_at,"updatedAt":row.updated_at})
}
