use crate::{
    error::ApiError,
    models::{NewWord, Word},
    repositories::postgres::{PageRequest, WordRepository},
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
    routing::{get, post, put},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
struct Page {
    page: Option<i64>,
    limit: Option<i64>,
}
#[derive(Deserialize)]
struct WordInput {
    word: String,
    meanings: Vec<Value>,
    #[serde(default)]
    synonyms: Vec<String>,
    #[serde(default)]
    antonyms: Vec<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/word/{word}", get(lookup))
        .route("/search", get(search_query))
        .route("/search/{term}", get(search_path))
        .route("/words", get(preview))
        .route("/words/all", get(list_words))
        .route("/", post(create_word))
        .route("/upload", post(bulk_upload))
        .route("/export/all", get(export_all))
        .route("/{id}", put(update_word).delete(delete_word))
}

async fn lookup(
    State(state): State<AppState>,
    Path(word): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let normalized = word.trim().to_uppercase();
    if normalized.is_empty() {
        return Err(ApiError::bad_request("Word parameter is required"));
    }
    let key = format!("word:{normalized}");
    if let Some(cached) = cache::get_json::<Value>(&state, &key).await {
        return Ok(success(cached));
    }
    let repository = WordRepository::new(state.0.db.clone());
    let row = repository.find_by_word(&normalized).await?;
    let related = repository
        .search_by_pattern(&normalized, 1000)
        .await?
        .into_iter()
        .filter(|related| related.word.to_uppercase() != normalized)
        .map(|related| related.word)
        .take(20)
        .collect::<Vec<_>>();
    let Some(row) = row else {
        return Err(ApiError::not_found_with_data(
            "Word not found",
            json!({"word":word,"related":related}),
        ));
    };
    let result = json!({"word":row.word,"meanings":row.meanings,"synonyms":row.synonyms.unwrap_or_default(),"antonyms":row.antonyms.unwrap_or_default(),"related":related});
    cache::set_json(&state, &key, &result, 86_400).await;
    Ok(success(result))
}

async fn search_query(
    State(state): State<AppState>,
    Query(query): Query<SearchParams>,
) -> Result<impl IntoResponse, ApiError> {
    let term = query
        .search
        .or(query.term)
        .ok_or_else(|| ApiError::bad_request("Search term is required"))?;
    search_response(state, term).await
}
async fn search_path(
    State(state): State<AppState>,
    Path(term): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    search_response(state, term).await
}
#[derive(Deserialize)]
struct SearchParams {
    search: Option<String>,
    term: Option<String>,
}
async fn search_response(state: AppState, term: String) -> Result<impl IntoResponse, ApiError> {
    let term = term.trim().to_owned();
    if term.is_empty() || term.chars().count() > 255 {
        return Err(ApiError::bad_request(
            "Search term must contain 1 to 255 characters",
        ));
    }
    let key = format!("word:search:{}", term.to_uppercase());
    if let Some(cached) = cache::get_json::<Value>(&state, &key).await {
        return Ok(success(cached));
    }
    let rows = WordRepository::new(state.0.db.clone())
        .search_ranked(&term, 50)
        .await?;
    let value = serde_json::to_value(rows).map_err(|_| ApiError::internal())?;
    cache::set_json(&state, &key, &value, 1800).await;
    Ok(success(value))
}

async fn preview(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &Method::GET, &uri).await?;
    let key = "words:preview:100";
    if let Some(cached) = cache::get_json::<Value>(&state, key).await {
        return Ok(success(cached));
    }
    let words = WordRepository::new(state.0.db.clone())
        .find_page_after(None, 100)
        .await?
        .into_iter()
        .map(|word| word.word)
        .collect::<Vec<_>>();
    let value = json!({"total":words.len(),"words":words});
    cache::set_json(&state, key, &value, 3600).await;
    Ok(success(value))
}

async fn list_words(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(page): Query<Page>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &Method::GET, &uri).await?;
    let page_num = page.page.unwrap_or(1).clamp(1, 1_000_000);
    let limit = page.limit.unwrap_or(100).clamp(1, 1000);
    let offset = (page_num - 1).saturating_mul(limit);
    let page = WordRepository::new(state.0.db.clone())
        .list(PageRequest::new(limit, offset))
        .await?;
    Ok(success(
        json!({"words":page.items.iter().map(word_json).collect::<Vec<_>>(),"pagination":{"page":page_num,"limit":limit,"total":page.total,"totalPages":(page.total+limit-1)/limit}}),
    ))
}

async fn create_word(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<WordInput>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_dictionary")?;
    let word = valid_word(&body.word)?;
    let meanings = Value::Array(body.meanings);
    validate_meanings_value(&meanings)?;
    let synonyms = validate_words(body.synonyms)?;
    let antonyms = validate_words(body.antonyms)?;
    let input = NewWord {
        word,
        meanings: meanings.as_array().cloned().unwrap_or_default(),
        synonyms,
        antonyms,
    };
    let row = WordRepository::new(state.0.db.clone())
        .create(&input)
        .await?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "CREATE".into(),
            resource_type: "DICTIONARY_WORD".into(),
            resource_id: row.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"word":row.word}),
        },
    )
    .await;
    cache::delete(&state, &format!("word:{}", row.word)).await;
    cache::delete_pattern(&state, "word:search:*").await;
    Ok((
        StatusCode::CREATED,
        success_message(word_json(&row), "Word added successfully"),
    ))
}

async fn update_word(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    Json(body): Json<WordInput>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_dictionary")?;
    let id = uuid(&raw)?;
    let repository = WordRepository::new(state.0.db.clone());
    let old = repository
        .find_by_id(id)
        .await?
        .ok_or_else(|| ApiError::not_found("Word not found"))?;
    let word = valid_word(&body.word)?;
    let meanings = Value::Array(body.meanings);
    validate_meanings_value(&meanings)?;
    let synonyms = validate_words(body.synonyms)?;
    let antonyms = validate_words(body.antonyms)?;
    let input = NewWord {
        word,
        meanings: meanings.as_array().cloned().unwrap_or_default(),
        synonyms,
        antonyms,
    };
    let row = repository
        .update(id, &input)
        .await?
        .ok_or_else(|| ApiError::not_found("Word not found"))?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "UPDATE".into(),
            resource_type: "DICTIONARY_WORD".into(),
            resource_id: row.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"oldWord":old.word,"newWord":row.word}),
        },
    )
    .await;
    cache::delete(&state, &format!("word:{}", old.word)).await;
    cache::delete(&state, &format!("word:{}", row.word)).await;
    cache::delete_pattern(&state, "word:search:*").await;
    Ok(success_message(
        word_json(&row),
        "Word updated successfully",
    ))
}

async fn delete_word(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_dictionary")?;
    let id = uuid(&raw)?;
    let word = WordRepository::new(state.0.db.clone())
        .delete(id)
        .await?
        .ok_or_else(|| ApiError::not_found("Word not found"))?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "DELETE".into(),
            resource_type: "DICTIONARY_WORD".into(),
            resource_id: id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"word":word.word}),
        },
    )
    .await;
    cache::delete(&state, &format!("word:{}", word.word)).await;
    cache::delete_pattern(&state, "word:search:*").await;
    Ok(success_message(Value::Null, "Word deleted successfully"))
}

async fn bulk_upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(input): Json<Value>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_dictionary")?;
    let mut entries = Vec::<NewWord>::new();
    if let Some(items) = input.get("words").and_then(Value::as_array) {
        for item in items {
            let word = item.get("word").and_then(Value::as_str).unwrap_or("");
            if let Ok(word) = valid_word(word) {
                let meanings = item
                    .get("meanings")
                    .cloned()
                    .unwrap_or(Value::Array(vec![]));
                if validate_meanings_value(&meanings).is_ok() {
                    entries.push(NewWord {
                        word,
                        meanings: meanings.as_array().cloned().unwrap_or_default(),
                        synonyms: strings(item.get("synonyms")),
                        antonyms: strings(item.get("antonyms")),
                    });
                }
            }
        }
    } else if let Some(object) = input.as_object() {
        for (key, item) in object {
            if let Ok(word) = valid_word(key)
                && let Some(raw) = item.get("MEANINGS").and_then(Value::as_array)
            {
                let meanings=raw.iter().filter_map(|row|{let row=row.as_array()?;Some(json!({"partOfSpeech":row.first()?.as_str().unwrap_or(""),"definition":row.get(1)?.as_str().unwrap_or(""),"synonyms":row.get(2).cloned().unwrap_or(json!([])),"examples":row.get(3).cloned().unwrap_or(json!([]))}))}).collect::<Vec<_>>();
                let meanings = json!(meanings);
                if validate_meanings_value(&meanings).is_ok() {
                    entries.push(NewWord {
                        word,
                        meanings: meanings.as_array().cloned().unwrap_or_default(),
                        synonyms: strings(item.get("SYNONYMS")),
                        antonyms: strings(item.get("ANTONYMS")),
                    });
                }
            }
        }
    }
    if entries.is_empty() {
        return Err(ApiError::bad_request("No valid words found"));
    }
    let mut inserted = 0u64;
    let repository = WordRepository::new(state.0.db.clone());
    for batch in entries.chunks(250) {
        inserted += repository.insert_many(batch).await?;
    }
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "CREATE".into(),
            resource_type: "DICTIONARY_WORD".into(),
            resource_id: "bulk-upload".into(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"processedWords":entries.len(),"insertedWords":inserted}),
        },
    )
    .await;
    cache::delete_pattern(&state, "word:*").await;
    let total = entries.len();
    Ok(success(
        json!({"totalWords":total,"processedWords":total,"insertedWords":inserted,"duplicatesSkipped":total as u64-inserted,"skippedWords":0}),
    ))
}

async fn export_all(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_dictionary")?;
    let mut out = serde_json::Map::new();
    let repository = WordRepository::new(state.0.db.clone());
    let mut cursor = None;
    loop {
        let rows = repository.find_page_after(cursor.as_deref(), 1000).await?;
        if rows.is_empty() {
            break;
        }
        cursor = rows.last().map(|row| row.word.clone());
        for row in rows {
            let meanings = row
                .meanings
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .map(|m| {
                    json!([
                        m.get("partOfSpeech").and_then(Value::as_str).unwrap_or(""),
                        m.get("definition").cloned().unwrap_or(Value::Null),
                        m.get("synonyms").cloned().unwrap_or(json!([])),
                        m.get("examples").cloned().unwrap_or(json!([]))
                    ])
                })
                .collect::<Vec<_>>();
            out.insert(row.word,json!({"MEANINGS":meanings,"SYNONYMS":row.synonyms.unwrap_or_default(),"ANTONYMS":row.antonyms.unwrap_or_default()}));
        }
    }
    let count = out.len();
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "READ".into(),
            resource_type: "DICTIONARY_WORD".into(),
            resource_id: "export-all".into(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name,
            admin_contact: admin.contact,
            details: json!({"count":count,"operation":"export"}),
        },
    )
    .await;
    Ok(success(Value::Object(out)))
}

fn word_json(row: &Word) -> Value {
    json!({"id":row.id,"_id":row.id,"word":row.word,"meanings":row.meanings,"synonyms":row.synonyms.clone().unwrap_or_default(),"antonyms":row.antonyms.clone().unwrap_or_default(),"createdAt":row.created_at,"updatedAt":row.updated_at})
}
fn valid_word(value: &str) -> Result<String, ApiError> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 255
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || " -'.()/".contains(c))
    {
        return Err(ApiError::bad_request("Word contains invalid characters"));
    }
    Ok(value.to_uppercase())
}
fn validate_meanings(meanings: &[Value]) -> Result<(), ApiError> {
    if meanings.is_empty() {
        return Err(ApiError::bad_request("At least one meaning is required"));
    }
    for item in meanings {
        if item
            .get("definition")
            .and_then(Value::as_str)
            .is_none_or(|v| v.trim().is_empty())
        {
            return Err(ApiError::bad_request("Each meaning requires a definition"));
        }
    }
    Ok(())
}
fn validate_meanings_value(value: &Value) -> Result<(), ApiError> {
    let meanings = value
        .as_array()
        .ok_or_else(|| ApiError::bad_request("Meanings must be an array"))?;
    validate_meanings(meanings)
}
fn validate_words(values: Vec<String>) -> Result<Vec<String>, ApiError> {
    if values.iter().any(|v| {
        !v.chars()
            .all(|c| c.is_ascii_alphanumeric() || " -'".contains(c))
    }) {
        return Err(ApiError::bad_request(
            "Synonyms and antonyms contain invalid characters",
        ));
    }
    Ok(values)
}
fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|v| {
            v.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}
fn uuid(raw: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(raw).map_err(|_| ApiError::bad_request("Invalid id format"))
}
