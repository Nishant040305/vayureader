use crate::{
    error::ApiError,
    models::{NewPdfDocument, PdfDocument},
    queue::PDF_THUMBNAILS,
    repositories::postgres::{PageRequest, PdfDocumentRepository},
    response::{success, success_message},
    services::{
        audit::{self, AdminAuditEntry, UserAuditEntry},
        auth::{self, AdminIdentity, Principal},
        cache, events,
        media::{self, StoredPdf},
    },
    state::AppState,
};
use axum::{
    Router,
    body::Body,
    extract::{Multipart, OriginalUri, Path, Query, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use md5::{Digest, Md5};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Sha256;
use std::collections::HashMap;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;
use uuid::Uuid;

#[derive(Deserialize)]
struct ListQuery {
    search: Option<String>,
    category: Option<String>,
    page: Option<i64>,
    limit: Option<i64>,
}
struct StagedUpload {
    media: Option<StoredPdf>,
    fields: HashMap<String, String>,
    sha256: String,
    original_name: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/", get(search))
        .route("/all", get(list_all))
        .route("/categories", get(categories))
        .route("/upload", post(upload))
        .route("/admin/{id}", get(get_admin))
        .route("/file/{folder}/{filename}", get(signed_file))
        .route("/{id}", get(get_by_id).put(update).delete(remove))
}

async fn search(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<ListQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &Method::GET, &uri).await?;
    let page = query.page.unwrap_or(1).clamp(1, 1_000_000);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let offset = (page - 1).saturating_mul(limit);
    let term = query.search.unwrap_or_default().trim().to_owned();
    let category = query.category.unwrap_or_default();
    let result = PdfDocumentRepository::new(state.0.db.clone())
        .search(
            &term,
            (!category.is_empty()).then_some(category.as_str()),
            PageRequest::new(limit, offset),
        )
        .await?;
    Ok(success(
        json!({"documents":result.items.iter().map(pdf_json).collect::<Vec<_>>(),"pagination":{"page":page,"limit":limit,"total":result.total,"totalPages":(result.total+limit-1)/limit}}),
    ))
}

async fn list_all(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<ListQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &Method::GET, &uri).await?;
    let page = query.page.unwrap_or(1).clamp(1, 1_000_000);
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let category = query.category.unwrap_or_default();
    let offset = (page - 1).saturating_mul(limit);
    let result = PdfDocumentRepository::new(state.0.db.clone())
        .search(
            "",
            (!category.is_empty()).then_some(category.as_str()),
            PageRequest::new(limit, offset),
        )
        .await?;
    Ok(success(
        json!({"documents":result.items.iter().map(pdf_json).collect::<Vec<_>>(),"pagination":{"page":page,"limit":limit,"total":result.total,"totalPages":(result.total+limit-1)/limit}}),
    ))
}

async fn categories(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &Method::GET, &uri).await?;
    if let Some(cached) = cache::get_json::<Value>(&state, "pdf:categories").await {
        return Ok(success(cached));
    }
    let categories = PdfDocumentRepository::new(state.0.db.clone())
        .categories()
        .await?;
    cache::set_json(&state, "pdf:categories", &categories, 3600).await;
    Ok(success(json!(categories)))
}

async fn get_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    let id = parse_id(&raw)?;
    let row = find_pdf(&state, id)
        .await?
        .ok_or_else(|| ApiError::not_found("PDF not found"))?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "READ".into(),
            resource_type: "PDF".into(),
            resource_id: row.id.to_string(),
            admin_id: _admin.id.to_string(),
            admin_name: _admin.name.clone(),
            admin_contact: _admin.contact.clone(),
            details: json!({"title":row.title,"operation":"admin-detail"}),
        },
    )
    .await;
    Ok(success(pdf_json(&row)))
}

async fn get_by_id(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let principal = auth::require_unified(&state, &headers, &method, &uri).await?;
    let id = parse_id(&raw)?;
    let mut row = find_pdf(&state, id)
        .await?
        .ok_or_else(|| ApiError::not_found("PDF not found"))?;
    match &principal {
        Principal::Admin(admin) => {
            audit::record_admin_action(
                &state,
                AdminAuditEntry {
                    action: "READ".into(),
                    resource_type: "PDF".into(),
                    resource_id: row.id.to_string(),
                    admin_id: admin.id.to_string(),
                    admin_name: admin.name.clone(),
                    admin_contact: admin.contact.clone(),
                    details: json!({"title":row.title}),
                },
            )
            .await;
        }
        Principal::User(user) => {
            crate::services::pdf_views::enqueue(&state, id).await?;
            row.view_count = row.view_count.saturating_add(1);
            audit::record_user_action(
                &state,
                UserAuditEntry {
                    user_id: user.id.to_string(),
                    phone_number: user.phone.clone(),
                    action: "READ_PDF".into(),
                    device_id: user.device_id.clone().unwrap_or_default(),
                    metadata: json!({"pdfId":row.id,"title":row.title}),
                    timestamp: Some(chrono::Utc::now()),
                },
            )
            .await;
        }
    }
    Ok(success(pdf_json(&row)))
}

async fn upload(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    mut multipart: Multipart,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_pdfs")?;
    let staged = read_multipart(&state, &mut multipart).await?;
    let path = staged.media.as_ref().map(|media| media.path.clone());
    match create_pdf(&state, &headers, &admin, staged).await {
        Ok(row) => Ok((
            StatusCode::CREATED,
            success_message(pdf_json(&row), "PDF uploaded successfully"),
        )),
        Err(error) => {
            if let Some(path) = path {
                media::remove_upload_folder(&path).await;
            }
            Err(error)
        }
    }
}

async fn update(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
    mut multipart: Multipart,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_pdfs")?;
    let id = parse_id(&raw)?;
    let old = find_pdf(&state, id)
        .await?
        .ok_or_else(|| ApiError::not_found("PDF not found"))?;
    let staged = read_multipart_optional(&state, &mut multipart).await?;
    let cleanup = staged.media.as_ref().map(|upload| upload.path.clone());
    if staged.media.is_some() {
        let prepared = async {
            verify_multipart(&state, &headers, &admin, &staged).await?;
            let upload = staged.media.as_ref().expect("present");
            media::sanitize_pdf(upload.path.clone(), state.0.file_work.clone()).await?;
            media::make_thumbnail(
                upload.path.clone(),
                upload.thumbnail_path.clone(),
                state.0.file_work.clone(),
            )
            .await?;
            Ok::<(), ApiError>(())
        }
        .await;
        if let Err(error) = prepared {
            if let Some(path) = cleanup {
                media::remove_upload_folder(&path).await;
            }
            return Err(error);
        }
    }
    let fields = Some(&staged.fields);
    let title = fields
        .and_then(|f| f.get("title"))
        .map(|s| validate_text(s, 500, "Title"))
        .transpose()?
        .unwrap_or_else(|| old.title.clone());
    let category = fields
        .and_then(|f| f.get("category"))
        .map(|s| validate_category(s))
        .transpose()?
        .or(old.category.clone());
    let content = match fields.and_then(|fields| fields.get("content")) {
        Some(content) => validate_optional_text(Some(content), 50_000, "Content")?,
        None => old.content.clone(),
    };
    let pdf_url = staged
        .media
        .as_ref()
        .map(|s| s.pdf_url.clone())
        .unwrap_or_else(|| old.pdf_url.clone());
    let thumbnail = staged
        .media
        .as_ref()
        .map(|s| s.thumbnail_url.clone())
        .or(old.thumbnail.clone());
    let document = NewPdfDocument {
        title,
        content,
        pdf_url,
        category,
        thumbnail,
    };
    let row = match PdfDocumentRepository::new(state.0.db.clone())
        .update(id, &document)
        .await
    {
        Ok(Some(row)) => row,
        Ok(None) => {
            if let Some(upload) = staged.media.as_ref() {
                let path = upload.path.clone();
                tokio::spawn(async move {
                    media::remove_upload_folder(&path).await;
                });
            }
            return Err(ApiError::not_found("PDF not found"));
        }
        Err(error) => {
            if let Some(upload) = staged.media.as_ref() {
                let path = upload.path.clone();
                tokio::spawn(async move {
                    media::remove_upload_folder(&path).await;
                });
            }
            return Err(ApiError::from(error));
        }
    };
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "UPDATE".into(),
            resource_type: "PDF".into(),
            resource_id: row.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"oldTitle":old.title,"newTitle":row.title,"category":row.category}),
        },
    )
    .await;
    if staged.media.is_some() {
        remove_old_files(&state, &old).await;
    }
    cache::delete(&state, "pdf:categories").await;
    let _ = events::publish_pdf(&state, "PDF_UPDATED", json!({"id":id,"title":row.title})).await;
    Ok(success_message(pdf_json(&row), "PDF updated successfully"))
}

async fn remove(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(raw): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    auth::require_permission(&admin, "manage_pdfs")?;
    let id = parse_id(&raw)?;
    let old = find_pdf(&state, id)
        .await?
        .ok_or_else(|| ApiError::not_found("PDF not found"))?;
    PdfDocumentRepository::new(state.0.db.clone())
        .delete(id)
        .await?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "DELETE".into(),
            resource_type: "PDF".into(),
            resource_id: id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"title":old.title,"category":old.category}),
        },
    )
    .await;
    remove_old_files(&state, &old).await;
    cache::delete(&state, "pdf:categories").await;
    let _ = events::publish_pdf(&state, "PDF_DELETED", json!({"id":id,"title":old.title})).await;
    Ok(success_message(Value::Null, "PDF deleted successfully"))
}

async fn signed_file(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path((folder, filename)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let _ = auth::require_unified(&state, &headers, &method, &uri).await?;
    if !safe_segment(&folder) || !safe_segment(&filename) {
        return Err(ApiError::bad_request("Invalid file path"));
    }
    let path = format!("/uploads/{folder}/{filename}");
    let key = format!("file_auth:{path}");
    let cached = cache::get_json::<bool>(&state, &key).await.unwrap_or(false);
    if !cached {
        if PdfDocumentRepository::new(state.0.db.clone())
            .find_by_file_url(&path)
            .await?
            .is_none()
        {
            return Err(ApiError::not_found("File not found"));
        }
        cache::set_json(&state, &key, &true, 3600).await;
    }
    let secret = state.0.config.file_url_secret.as_ref().ok_or_else(|| {
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "FILE_SIGNING_UNAVAILABLE",
            "Signed file downloads are not configured",
        )
    })?;
    let expires = chrono::Utc::now().timestamp() + state.0.config.file_url_ttl_seconds as i64;
    let input = format!("{expires}{path}:{secret}");
    let digest = Md5::digest(input.as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(digest);
    Ok(success(
        json!({"url":format!("{path}?expires={expires}&signature={signature}")}),
    ))
}

/// Serve Nginx-compatible signed upload URLs directly from the Rust preview.
/// Production can continue serving these paths from Nginx after cutover.
pub(crate) async fn serve_signed_upload(
    State(state): State<AppState>,
    Path(relative_path): Path<String>,
    Query(query): Query<SignedFileQuery>,
) -> Result<Response, ApiError> {
    let expires = query
        .expires
        .ok_or_else(|| ApiError::unauthorized("Signed file URL is missing expiry"))?;
    let signature = query
        .signature
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("Signed file URL is missing signature"))?;
    let now = chrono::Utc::now().timestamp();
    if expires < now || expires > now + state.0.config.file_url_ttl_seconds as i64 + 5 {
        return Err(ApiError::unauthorized("Signed file URL has expired"));
    }
    if !safe_upload_relative_path(&relative_path) {
        return Err(ApiError::bad_request("Invalid file path"));
    }
    let public_path = format!("/uploads/{relative_path}");
    let secret = state
        .0
        .config
        .file_url_secret
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("Signed file downloads are not configured"))?;
    let expected = URL_SAFE_NO_PAD.encode(Md5::digest(
        format!("{expires}{public_path}:{secret}").as_bytes(),
    ));
    if !constant_time_string_eq(signature, &expected) {
        return Err(ApiError::unauthorized("Invalid signed file URL"));
    }

    if PdfDocumentRepository::new(state.0.db.clone())
        .find_by_file_url(&public_path)
        .await?
        .is_none()
    {
        return Err(ApiError::not_found("File not found"));
    }
    let path = media::safe_upload_path(&state.0.config.upload_dir, &public_path)
        .ok_or_else(|| ApiError::bad_request("Invalid file path"))?;
    let metadata = tokio::fs::metadata(&path)
        .await
        .map_err(|_| ApiError::not_found("File not found"))?;
    if !metadata.is_file() {
        return Err(ApiError::not_found("File not found"));
    }
    let content_type = match path.extension().and_then(|extension| extension.to_str()) {
        Some("jpg" | "jpeg") => "image/jpeg",
        _ => "application/pdf",
    };
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|_| ApiError::not_found("File not found"))?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_LENGTH, metadata.len().to_string())
        .header(header::CONTENT_DISPOSITION, "inline")
        .header(header::CACHE_CONTROL, "private, no-store")
        .body(Body::from_stream(ReaderStream::new(file)))
        .map_err(|error| {
            tracing::error!(%error, "failed to build signed file response");
            ApiError::internal()
        })
}

#[derive(Deserialize)]
pub(crate) struct SignedFileQuery {
    expires: Option<i64>,
    signature: Option<String>,
}

fn constant_time_string_eq(left: &str, right: &str) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.as_bytes()
        .iter()
        .zip(right.as_bytes())
        .fold(0_u8, |difference, (left, right)| {
            difference | (left ^ right)
        })
        == 0
}

async fn read_multipart(
    state: &AppState,
    multipart: &mut Multipart,
) -> Result<StagedUpload, ApiError> {
    read_multipart_inner(state, multipart, true).await
}
async fn read_multipart_optional(
    state: &AppState,
    multipart: &mut Multipart,
) -> Result<StagedUpload, ApiError> {
    read_multipart_inner(state, multipart, false).await
}

async fn read_multipart_inner(
    state: &AppState,
    multipart: &mut Multipart,
    required: bool,
) -> Result<StagedUpload, ApiError> {
    let mut stored: Option<StoredPdf> = None;
    let mut staged_hash = String::new();
    let mut original_name = String::new();
    let mut fields = HashMap::new();
    while let Some(mut field) = multipart
        .next_field()
        .await
        .map_err(|_| ApiError::bad_request("Invalid multipart request"))?
    {
        let name = field.name().unwrap_or("").to_owned();
        if name == "pdf" {
            if stored.is_some() {
                return Err(ApiError::bad_request("Only one PDF file is allowed"));
            }
            original_name = field.file_name().unwrap_or("upload.pdf").to_owned();
            if !safe_original_pdf_name(&original_name) {
                return Err(ApiError::bad_request(
                    "PDF filename or extension is invalid",
                ));
            }
            let upload = media::create_upload_paths(state).await?;
            if field
                .content_type()
                .is_some_and(|mime| mime != "application/pdf")
            {
                return Err(ApiError::bad_request(
                    "Only application/pdf uploads are accepted",
                ));
            }
            let mut file = tokio::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&upload.path)
                .await
                .map_err(|_| ApiError::internal())?;
            let mut count = 0usize;
            let mut digest = Sha256::new();
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| ApiError::bad_request("Failed to read uploaded PDF"))?
            {
                count = count.saturating_add(chunk.len());
                if count > state.0.config.max_upload_bytes {
                    media::remove_upload_folder(&upload.path).await;
                    return Err(ApiError::new(
                        StatusCode::PAYLOAD_TOO_LARGE,
                        "PAYLOAD_TOO_LARGE",
                        "PDF exceeds the configured upload size limit",
                    ));
                }
                digest.update(&chunk);
                file.write_all(&chunk)
                    .await
                    .map_err(|_| ApiError::internal())?;
            }
            file.flush().await.map_err(|_| ApiError::internal())?;
            if count < 5 {
                media::remove_upload_folder(&upload.path).await;
                return Err(ApiError::bad_request("Uploaded PDF is empty or invalid"));
            }
            staged_hash = hex(&digest.finalize());
            stored = Some(upload);
        } else {
            let value = field
                .text()
                .await
                .map_err(|_| ApiError::bad_request("Invalid multipart field"))?;
            if value.len() > 64 * 1024 {
                return Err(ApiError::bad_request("Multipart text field is too large"));
            }
            fields.insert(name, value);
        }
    }
    if required && stored.is_none() {
        return Err(ApiError::bad_request("PDF file is required"));
    }
    Ok(StagedUpload {
        media: stored,
        fields,
        sha256: staged_hash,
        original_name,
    })
}

async fn create_pdf(
    state: &AppState,
    headers: &HeaderMap,
    admin: &AdminIdentity,
    staged: StagedUpload,
) -> Result<PdfDocument, ApiError> {
    let upload = staged
        .media
        .as_ref()
        .ok_or_else(|| ApiError::bad_request("PDF file is required"))?;
    let title = staged
        .fields
        .get("title")
        .ok_or_else(|| ApiError::bad_request("Title is required"))?;
    let category = staged
        .fields
        .get("category")
        .ok_or_else(|| ApiError::bad_request("Category is required"))?;
    let title = validate_text(title, 500, "Title")?;
    let category = validate_category(category)?;
    let content = validate_optional_text(
        staged.fields.get("content").map(String::as_str),
        50_000,
        "Content",
    )?;
    verify_multipart(state, headers, admin, &staged).await?;
    media::sanitize_pdf(upload.path.clone(), state.0.file_work.clone()).await?;
    let document = NewPdfDocument {
        title,
        content,
        pdf_url: upload.pdf_url.clone(),
        category: Some(category),
        thumbnail: Some(upload.thumbnail_url.clone()),
    };
    let row = match PdfDocumentRepository::new(state.0.db.clone())
        .create(&document)
        .await
    {
        Ok(row) => row,
        Err(error) => {
            let path = upload.path.clone();
            tokio::spawn(async move {
                media::remove_upload_folder(&path).await;
            });
            return Err(ApiError::from(error));
        }
    };
    if let Err(error) = state
        .0
        .bullmq
        .enqueue(PDF_THUMBNAILS, &json!({"pdfId": row.id}))
        .await
    {
        tracing::error!(%error, pdf_id = %row.id, "thumbnail enqueue failed; attempting inline fallback");
        if let Err(render_error) = media::make_thumbnail(
            upload.path.clone(),
            upload.thumbnail_path.clone(),
            state.0.file_work.clone(),
        )
        .await
        {
            tracing::error!(%render_error, pdf_id = %row.id, "thumbnail inline fallback failed");
        }
    }
    audit::record_admin_action(
        state,
        AdminAuditEntry {
            action: "CREATE".into(),
            resource_type: "PDF".into(),
            resource_id: row.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"title":row.title,"category":row.category,"originalFilename":staged.original_name}),
        },
    )
    .await;
    cache::delete(state, "pdf:categories").await;
    let _ = events::publish_pdf(
        state,
        "PDF_ADDED",
        json!({"id":row.id,"title":row.title,"uploadedBy":admin.name}),
    )
    .await;
    Ok(row)
}

async fn verify_multipart(
    state: &AppState,
    _headers: &HeaderMap,
    admin: &AdminIdentity,
    staged: &StagedUpload,
) -> Result<(), ApiError> {
    if state.0.config.security_bypass {
        return Ok(());
    }
    let metadata = staged
        .fields
        .get("_e2eeMeta")
        .ok_or_else(|| ApiError::bad_request("Missing E2EE security signature for file upload"))?;
    let plain = crate::middleware::e2ee::decrypt_metadata(&admin.claims, metadata)
        .map_err(|_| ApiError::bad_request("E2EE signature validation failed"))?;
    let data: Value = serde_json::from_slice(&plain)
        .map_err(|_| ApiError::bad_request("Invalid E2EE security signature payload"))?;
    if data["secureFileMatch"] != true {
        return Err(ApiError::bad_request(
            "Invalid E2EE security signature payload",
        ));
    }
    let nonce = data["nonce"]
        .as_str()
        .ok_or_else(|| ApiError::bad_request("Invalid E2EE nonce"))?;
    if !(16..=128).contains(&nonce.len())
        || !nonce
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || b"_-".contains(&v))
    {
        return Err(ApiError::bad_request("Invalid E2EE nonce"));
    }
    let ts = data["timestamp"]
        .as_i64()
        .ok_or_else(|| ApiError::bad_request("Invalid E2EE timestamp"))?;
    let now = chrono::Utc::now().timestamp_millis();
    if now - ts > 300_000 || ts - now > 60_000 {
        return Err(ApiError::bad_request("E2EE signature expired"));
    }
    if staged.media.is_some() && data["fileHash"].as_str() != Some(staged.sha256.as_str()) {
        return Err(ApiError::bad_request(
            "File content mismatch. Upload rejected.",
        ));
    }
    let user_id = admin.id;
    let key = format!(
        "e2ee:multipart:nonce:{user_id}:{}:{nonce}",
        admin.token_version
    );
    let mut redis = state.0.redis.clone();
    let value: Option<String> = redis::cmd("SET")
        .arg(key)
        .arg("1")
        .arg("EX")
        .arg(300)
        .arg("NX")
        .query_async(&mut redis)
        .await
        .map_err(ApiError::from)?;
    if value.is_none() {
        return Err(ApiError::bad_request(
            "E2EE signature replay detected. Upload rejected.",
        ));
    }
    Ok(())
}

async fn find_pdf(state: &AppState, id: Uuid) -> Result<Option<PdfDocument>, ApiError> {
    Ok(PdfDocumentRepository::new(state.0.db.clone())
        .find_by_id(id)
        .await?)
}
async fn remove_old_files(state: &AppState, pdf: &PdfDocument) {
    for value in [Some(pdf.pdf_url.as_str()), pdf.thumbnail.as_deref()]
        .into_iter()
        .flatten()
    {
        if let Some(path) = media::safe_upload_path(&state.0.config.upload_dir, value) {
            let _ = tokio::fs::remove_file(path).await;
        }
    }
    if let Some(path) = media::safe_upload_path(&state.0.config.upload_dir, &pdf.pdf_url)
        && let Some(dir) = path.parent()
    {
        let _ = tokio::fs::remove_dir(dir).await;
    }
}
fn pdf_json(pdf: &PdfDocument) -> Value {
    json!({"id":pdf.id,"_id":pdf.id,"title":pdf.title,"description":pdf.content,"content":pdf.content,"pdfUrl":pdf.pdf_url,"category":pdf.category,"viewCount":pdf.view_count,"views":pdf.view_count,"thumbnail":pdf.thumbnail,"thumbnailUrl":pdf.thumbnail,"createdAt":pdf.created_at,"updatedAt":pdf.updated_at})
}
fn validate_text(value: &str, max: usize, label: &str) -> Result<String, ApiError> {
    let text = value.trim();
    if text.is_empty()
        || text.chars().count() > max
        || text.chars().any(|c| c == '<' || c == '>' || c == '\0')
    {
        return Err(ApiError::bad_request(format!("{label} is invalid")));
    }
    Ok(text.to_owned())
}

fn validate_optional_text(
    value: Option<&str>,
    max: usize,
    label: &str,
) -> Result<Option<String>, ApiError> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| validate_text(value, max, label))
        .transpose()
}
fn validate_category(value: &str) -> Result<String, ApiError> {
    let value = validate_text(value, 255, "Category")?;
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || " -_".contains(c))
    {
        return Err(ApiError::bad_request(
            "Category contains invalid characters",
        ));
    }
    Ok(value)
}
fn safe_original_pdf_name(value: &str) -> bool {
    !value.contains('/')
        && !value.contains('\\')
        && !value.contains("..")
        && value.to_ascii_lowercase().ends_with(".pdf")
}
fn safe_segment(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 255
        && !value.contains('/')
        && !value.contains('\\')
        && !value.contains("..")
        && !value.contains('\0')
}
fn safe_upload_relative_path(value: &str) -> bool {
    let mut segments = value.split('/');
    matches!((segments.next(), segments.next(), segments.next()),
        (Some(folder), Some(filename), None) if safe_segment(folder) && safe_segment(filename))
}
fn parse_id(value: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(value).map_err(|_| ApiError::bad_request("Invalid id format"))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 15) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::validate_optional_text;

    #[test]
    fn pdf_description_is_optional_and_blank_values_normalize_to_none() {
        assert_eq!(
            validate_optional_text(None, 50_000, "Description").unwrap(),
            None
        );
        assert_eq!(
            validate_optional_text(Some("  \n "), 50_000, "Description").unwrap(),
            None
        );
        assert_eq!(
            validate_optional_text(Some("  Field guide  "), 50_000, "Description").unwrap(),
            Some("Field guide".to_owned())
        );
        assert!(
            validate_optional_text(Some("x".repeat(50_001).as_str()), 50_000, "Description")
                .is_err()
        );
    }
}
