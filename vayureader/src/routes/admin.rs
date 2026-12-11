use crate::{
    error::ApiError,
    models::{ADMIN_PERMISSIONS, Admin, NewAdmin, NewUser, User},
    repositories::postgres::{AdminRepository, PageRequest, UserRepository},
    response::{success, success_message},
    services::{
        audit::{self, AdminAuditEntry},
        auth,
        dpop::{self, PublicJwk},
        otp,
    },
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, Method, Uri, header},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
struct LoginRequest {
    contact: String,
    password: String,
}
#[derive(Deserialize)]
struct LoginVerify {
    contact: String,
    otp: String,
    #[serde(rename = "loginToken")]
    login_token: String,
    #[serde(rename = "dpopPublicKey")]
    dpop_public_key: Option<PublicJwk>,
}
#[derive(Deserialize)]
struct CreateAdmin {
    name: String,
    contact: String,
    password: String,
    #[serde(default)]
    permissions: Vec<String>,
}
#[derive(Deserialize)]
struct UpdateAdmin {
    #[serde(default)]
    permissions: Vec<String>,
}
#[derive(Deserialize)]
struct CreateUser {
    name: String,
    phone_number: String,
}
#[derive(Deserialize)]
struct PageQuery {
    page: Option<i64>,
    limit: Option<i64>,
    search: Option<String>,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login/request-otp", post(request_login_otp))
        .route("/login/verify-otp", post(verify_login_otp))
        .route("/me", get(me))
        .route("/logout", post(logout))
        .route("/sub-admins", get(list_sub_admins).post(create_sub_admin))
        .route(
            "/sub-admins/{id}",
            get(get_sub_admin)
                .put(update_sub_admin)
                .delete(delete_sub_admin),
        )
        .route("/users", get(list_users).post(create_user))
}

async fn request_login_otp(
    State(state): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let contact = digits_only(&body.contact);
    if !(10..=15).contains(&contact.len()) || body.password.is_empty() || body.password.len() > 100
    {
        return Err(ApiError::bad_request(
            "Contact and a password (max 100 characters) are required",
        ));
    }
    let admin = AdminRepository::new(state.0.db.clone())
        .find_by_contact(&contact)
        .await?;
    let dummy_hash = "$2b$12$LhOq917wD.JbJzT2eKkPmeQ7p0Q8kZ4uS/XN2Gg0Q9g/7sR1iBvjW".to_owned();
    let verified = auth::verify_password(
        body.password,
        admin
            .as_ref()
            .map(|a| a.password_hash.clone())
            .unwrap_or(dummy_hash),
    )
    .await?;
    let admin = admin
        .filter(|_| verified)
        .ok_or_else(|| ApiError::unauthorized("Invalid credentials"))?;
    let login_token = otp::generate_login_token();
    let code = otp::generate_otp();
    otp::save_otp(&state, &contact, &code, &login_token, "").await?;
    tokio::spawn(otp::send_otp(state.clone(), contact, code.clone()));
    let mut data = json!({"message":if state.0.config.skip_otp_send { "Password verified. OTP generated (DEV MODE - SMS skipped)" } else { "Password verified. OTP sent to your phone" },"loginToken":login_token});
    if state.0.config.skip_otp_send {
        data["otp"] = json!(code);
    }
    let _ = admin;
    Ok(success(data))
}

async fn verify_login_otp(
    State(state): State<AppState>,
    Json(body): Json<LoginVerify>,
) -> Result<impl IntoResponse, ApiError> {
    let contact = digits_only(&body.contact);
    if body.otp.is_empty() || body.login_token.is_empty() || !(10..=15).contains(&contact.len()) {
        return Err(ApiError::bad_request(
            "Contact, OTP, and loginToken are required",
        ));
    }
    let confirmation = if state.0.config.dpop_enabled {
        let jwk = body.dpop_public_key.as_ref().ok_or_else(|| {
            ApiError::bad_request("dpopPublicKey must be an EC P-256 public JWK with x and y")
        })?;
        Some(auth::Confirmation {
            jkt: dpop::validate_public_jwk(jwk)?,
        })
    } else {
        None
    };
    let admin = find_admin(&state, &contact)
        .await?
        .ok_or_else(|| ApiError::unauthorized("Invalid credentials"))?;
    otp::verify_otp(&state, &contact, &body.otp, &body.login_token, "").await?;
    let sid = auth::create_session(&state, "admin", admin.id, admin.token_version).await?;
    let token = auth::sign_admin(
        &state,
        admin.id,
        &admin.name,
        &admin.contact,
        admin.permissions.clone(),
        &sid,
        admin.token_version,
        confirmation,
    )?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "READ".into(),
            resource_type: "ADMIN".into(),
            resource_id: admin.id.to_string(),
            admin_id: admin.id.to_string(),
            admin_name: admin.name.clone(),
            admin_contact: admin.contact.clone(),
            details: json!({"event":"LOGIN"}),
        },
    )
    .await;
    let data = json!({"admin":safe_admin(&admin),"token":token});
    let mut response =
        axum::response::IntoResponse::into_response(success_message(data, "Login successful"));
    let secure = state.0.config.is_production() || state.0.config.testing;
    response.headers_mut().append(
        header::SET_COOKIE,
        auth::cookie(
            "admin_token",
            &token,
            state.0.config.jwt_expiry_days * 86_400,
            secure,
        )
        .parse()
        .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

async fn me(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let identity = auth::require_admin(&state, &headers, &method, &uri).await?;
    let admin = find_admin_by_id(&state, identity.id)
        .await?
        .ok_or_else(|| ApiError::unauthorized("Admin account no longer exists"))?;
    let token = auth::sign_admin(
        &state,
        admin.id,
        &admin.name,
        &admin.contact,
        admin.permissions.clone(),
        &identity.sid,
        admin.token_version,
        identity.claims.cnf.clone(),
    )?;
    let mut data = safe_admin(&admin)
        .as_object()
        .cloned()
        .ok_or_else(ApiError::internal)?;
    data.insert("adminId".into(), json!(admin.id));
    data.insert("token".into(), json!(token));
    let mut response = axum::response::IntoResponse::into_response(success(data));
    let secure = state.0.config.is_production() || state.0.config.testing;
    response.headers_mut().append(
        header::SET_COOKIE,
        auth::cookie(
            "admin_token",
            &token,
            state.0.config.jwt_expiry_days * 86_400,
            secure,
        )
        .parse()
        .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    AdminRepository::new(state.0.db.clone())
        .increment_token_version(admin.id)
        .await?;
    auth::revoke_all_sessions(&state, "admin", admin.id).await?;
    let mut response = axum::response::IntoResponse::into_response(success_message(
        Value::Null,
        "Logged out successfully",
    ));
    let secure = state.0.config.is_production() || state.0.config.testing;
    response.headers_mut().append(
        header::SET_COOKIE,
        auth::cookie("admin_token", "", 0, secure)
            .parse()
            .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

async fn list_sub_admins(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let actor = admin_with_permission(&state, &headers, &method, &uri, "manage_admins").await?;
    let admins = AdminRepository::new(state.0.db.clone());
    let mut rows = Vec::new();
    let mut offset = 0;
    loop {
        let page = admins.list(None, PageRequest::new(500, offset)).await?;
        let item_count = page.items.len() as i64;
        rows.extend(page.items);
        offset += item_count;
        if offset >= page.total || item_count == 0 {
            break;
        }
    }
    let _ = actor;
    Ok(success(json!(
        rows.iter().map(safe_admin).collect::<Vec<_>>()
    )))
}

async fn create_sub_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<CreateAdmin>,
) -> Result<impl IntoResponse, ApiError> {
    let actor = admin_with_permission(&state, &headers, &method, &uri, "manage_admins").await?;
    let name = normalize_name(&body.name);
    let contact = digits_only(&body.contact);
    if !(2..=100).contains(&name.chars().count())
        || !(10..=15).contains(&contact.len())
        || !(8..=100).contains(&body.password.len())
    {
        return Err(ApiError::bad_request(
            "Name, contact, or password is invalid",
        ));
    }
    ensure_permissions(&body.permissions, &actor.permissions)?;
    let password_hash = auth::hash_password(body.password).await?;
    let admin = AdminRepository::new(state.0.db.clone())
        .create(&NewAdmin {
            name,
            contact,
            permissions: body.permissions,
            created_by: Some(actor.name.clone()),
            password_hash,
            is_verified: Some(false),
            security_questions: None,
        })
        .await?;
    audit::record_admin_action(&state, AdminAuditEntry {
        action: "CREATE".into(), resource_type: "ADMIN".into(),
        resource_id: admin.id.to_string(), admin_id: actor.id.to_string(),
        admin_name: actor.name.clone(), admin_contact: actor.contact.clone(),
        details: json!({"name":admin.name,"contact":admin.contact,"permissions":admin.permissions}),
    }).await;
    Ok((
        axum::http::StatusCode::CREATED,
        success_message(safe_admin(&admin), "Sub-admin created successfully"),
    ))
}

async fn get_sub_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let _actor = admin_with_permission(&state, &headers, &method, &uri, "manage_admins").await?;
    let admin = find_admin_uuid(&state, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("Sub-admin not found"))?;
    Ok(success(safe_admin(&admin)))
}

async fn update_sub_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
    Json(body): Json<UpdateAdmin>,
) -> Result<impl IntoResponse, ApiError> {
    let actor = admin_with_permission(&state, &headers, &method, &uri, "manage_admins").await?;
    let target = find_admin_uuid(&state, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("Sub-admin not found"))?;
    ensure_permissions(&body.permissions, &actor.permissions)?;
    ensure_permissions(&target.permissions, &actor.permissions)?;
    let updated = AdminRepository::new(state.0.db.clone())
        .update_permissions(target.id, &body.permissions)
        .await?
        .ok_or_else(|| ApiError::not_found("Sub-admin not found"))?;
    audit::record_admin_action(&state, AdminAuditEntry {
        action: "UPDATE".into(), resource_type: "ADMIN".into(),
        resource_id: updated.id.to_string(), admin_id: actor.id.to_string(),
        admin_name: actor.name.clone(), admin_contact: actor.contact.clone(),
        details: json!({"targetName":updated.name,"oldPermissions":target.permissions,"newPermissions":updated.permissions}),
    }).await;
    Ok(success_message(
        safe_admin(&updated),
        "Sub-admin updated successfully",
    ))
}

async fn delete_sub_admin(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let actor = admin_with_permission(&state, &headers, &method, &uri, "manage_admins").await?;
    let target = find_admin_uuid(&state, &id)
        .await?
        .ok_or_else(|| ApiError::not_found("Sub-admin not found"))?;
    if target.id == actor.id {
        return Err(ApiError::forbidden(
            "You cannot delete your own admin account",
        ));
    }
    ensure_permissions(&target.permissions, &actor.permissions)?;
    AdminRepository::new(state.0.db.clone())
        .delete(target.id)
        .await?;
    auth::revoke_all_sessions(&state, "admin", target.id).await?;
    audit::record_admin_action(
        &state,
        AdminAuditEntry {
            action: "DELETE".into(),
            resource_type: "ADMIN".into(),
            resource_id: target.id.to_string(),
            admin_id: actor.id.to_string(),
            admin_name: actor.name.clone(),
            admin_contact: actor.contact.clone(),
            details: json!({"targetName":target.name,"targetContact":target.contact}),
        },
    )
    .await;
    Ok(success_message(
        Value::Null,
        "Sub-admin deleted successfully",
    ))
}

async fn create_user(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<CreateUser>,
) -> Result<impl IntoResponse, ApiError> {
    let actor = admin_with_permission(&state, &headers, &method, &uri, "manage_admins").await?;
    let name = normalize_name(&body.name);
    let phone = digits_only(&body.phone_number);
    if !(2..=100).contains(&name.chars().count()) || !(10..=15).contains(&phone.len()) {
        return Err(ApiError::bad_request("Name or phone number is invalid"));
    }
    let user = UserRepository::new(state.0.db.clone())
        .create(&NewUser {
            name,
            phone_number: phone,
            is_verified: Some(false),
            created_by_admin: Some(actor.id),
            ..Default::default()
        })
        .await?;
    let data = json!({"id":user.id,"name":user.name,"phone_number":user.phone_number,"isVerified":user.is_verified});
    Ok((
        axum::http::StatusCode::CREATED,
        success_message(
            data,
            "User created successfully. User must set security questions before full access.",
        ),
    ))
}

async fn list_users(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Query(query): Query<PageQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let _actor = admin_with_permission(&state, &headers, &method, &uri, "view_user_audit").await?;
    let page = query.page.unwrap_or(1).clamp(1, 1_000_000);
    let limit = query.limit.unwrap_or(50).clamp(1, 100);
    let offset = (page - 1).saturating_mul(limit);
    let search = query.search.unwrap_or_default();
    let user_page = UserRepository::new(state.0.db.clone())
        .list(Some(&search), PageRequest::new(limit, offset))
        .await?;
    let count = user_page.total;
    let users = user_page
        .items
        .iter()
        .map(|user: &User| {
            json!({
                "id":user.id,"name":user.name,"phone_number":user.phone_number,
                "isBlocked":user.is_blocked,"isVerified":user.is_verified,"createdAt":user.created_at
            })
        })
        .collect::<Vec<_>>();
    let total_pages = if count == 0 {
        0
    } else {
        (count - 1) / limit + 1
    };
    Ok(success(
        json!({"users":users,"pagination":{"page":page,"limit":limit,"total":count,"pages":total_pages}}),
    ))
}

async fn admin_with_permission(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
    uri: &Uri,
    permission: &str,
) -> Result<auth::AdminIdentity, ApiError> {
    let admin = auth::require_admin(state, headers, method, uri).await?;
    auth::require_permission(&admin, permission)?;
    Ok(admin)
}

async fn find_admin(state: &AppState, contact: &str) -> Result<Option<Admin>, ApiError> {
    Ok(AdminRepository::new(state.0.db.clone())
        .find_by_contact(contact)
        .await?)
}
async fn find_admin_by_id(state: &AppState, id: Uuid) -> Result<Option<Admin>, ApiError> {
    Ok(AdminRepository::new(state.0.db.clone())
        .find_by_id(id)
        .await?)
}
async fn find_admin_uuid(state: &AppState, raw: &str) -> Result<Option<Admin>, ApiError> {
    let id = Uuid::parse_str(raw).map_err(|_| ApiError::bad_request("Invalid id format"))?;
    find_admin_by_id(state, id).await
}
fn safe_admin(admin: &Admin) -> Value {
    json!({"id":admin.id,"_id":admin.id,"name":admin.name,"contact":admin.contact,"permissions":admin.permissions,"isVerified":admin.is_verified,"createdBy":admin.created_by})
}
fn digits_only(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}
fn normalize_name(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
fn ensure_permissions(requested: &[String], possessed: &[String]) -> Result<(), ApiError> {
    if requested
        .iter()
        .any(|permission| !ADMIN_PERMISSIONS.contains(&permission.as_str()))
    {
        return Err(ApiError::bad_request("One or more permissions are invalid"));
    }
    if !possessed.iter().any(|permission| permission == "*")
        && requested
            .iter()
            .any(|permission| !possessed.contains(permission))
    {
        return Err(ApiError::forbidden(
            "You cannot grant permissions you do not possess",
        ));
    }
    Ok(())
}
