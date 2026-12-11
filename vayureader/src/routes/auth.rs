use crate::{
    error::ApiError,
    models::NewUser,
    repositories::postgres::UserRepository,
    response::{success, success_message},
    services::{
        audit::{self, UserAuditEntry},
        auth, otp,
    },
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, header},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct RequestUserOtp {
    phone_number: String,
    name: String,
    #[serde(rename = "deviceId")]
    device_id: String,
}

#[derive(Deserialize)]
struct VerifyUserOtp {
    phone_number: String,
    otp: String,
    #[serde(rename = "deviceId")]
    device_id: String,
    #[serde(rename = "loginToken")]
    login_token: String,
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/login/request-otp", post(request_login_otp))
        .route("/login/verify-otp", post(verify_login_otp))
        .route("/profile", get(profile))
        .route("/logout", post(logout))
}

async fn request_login_otp(
    State(state): State<AppState>,
    Json(body): Json<RequestUserOtp>,
) -> Result<impl IntoResponse, ApiError> {
    let phone = digits_only(&body.phone_number);
    let name = normalize_name(&body.name);
    let device = body.device_id.trim();
    if !(10..=15).contains(&phone.len()) {
        return Err(ApiError::bad_request("Invalid phone number format"));
    }
    if !(2..=100).contains(&name.chars().count()) {
        return Err(ApiError::bad_request(
            "Name must contain 2 to 100 characters",
        ));
    }
    if device.is_empty() || device.len() > 255 {
        return Err(ApiError::bad_request("Device ID is required"));
    }

    let users = UserRepository::new(state.0.db.clone());
    let existing = users.find_by_phone(&phone).await?;
    if existing.as_ref().is_some_and(|user| user.is_blocked) {
        return Err(ApiError::unauthorized(
            "Your account has been blocked. Please contact support.",
        ));
    }
    if let Some(user) = existing {
        if user.name != name {
            users.update_name(user.id, &name).await?;
            audit::record_user_action(
                &state,
                UserAuditEntry {
                    user_id: user.id.to_string(),
                    phone_number: user.phone_number.clone(),
                    action: "NAME_CHANGE".into(),
                    device_id: device.to_owned(),
                    metadata: json!({"oldName":user.name,"newName":name}),
                    timestamp: None,
                },
            )
            .await;
        }
    } else {
        let new_user = NewUser {
            name: name.clone(),
            phone_number: phone.clone(),
            ..Default::default()
        };
        if let Err(error) = users.create(&new_user).await {
            let is_phone_conflict = matches!(
                &error,
                sqlx::Error::Database(database_error)
                    if database_error.code().as_deref() == Some("23505")
            );
            if !is_phone_conflict {
                return Err(error.into());
            }
        }
    }

    let login_token = otp::generate_login_token();
    let code = otp::generate_otp();
    otp::save_otp(&state, &phone, &code, &login_token, device).await?;
    tokio::spawn(otp::send_otp(state.clone(), phone.clone(), code.clone()));
    let mut payload = json!({
        "message": if state.0.config.skip_otp_send { "OTP generated (DEV MODE - SMS skipped)" } else { "OTP request received" },
        "loginToken": login_token
    });
    if state.0.config.skip_otp_send {
        payload["otp"] = json!(code);
    }
    Ok(success(payload))
}

async fn verify_login_otp(
    State(state): State<AppState>,
    Json(body): Json<VerifyUserOtp>,
) -> Result<axum::response::Response, ApiError> {
    let phone = digits_only(&body.phone_number);
    let device = body.device_id.trim().to_owned();
    if !(10..=15).contains(&phone.len())
        || device.is_empty()
        || body.login_token.is_empty()
        || body.otp.is_empty()
    {
        return Err(ApiError::bad_request(
            "Phone number, OTP, deviceId, and loginToken are required",
        ));
    }
    let users = UserRepository::new(state.0.db.clone());
    let user = users
        .find_by_phone(&phone)
        .await?
        .ok_or_else(|| ApiError::bad_request("User not found. Please request OTP first."))?;
    if user.is_blocked {
        return Err(ApiError::unauthorized(
            "Your account has been blocked. Please contact support.",
        ));
    }
    otp::verify_otp(&state, &phone, &body.otp, &body.login_token, &device).await?;

    let is_new_device = user.device_id.is_none();
    let device_changed = user.device_id.as_deref() != Some(device.as_str());
    users.update_device(user.id, Some(&device)).await?;
    users.record_login(user.id).await?;
    audit::record_user_action(
        &state,
        UserAuditEntry {
            user_id: user.id.to_string(),
            phone_number: user.phone_number.clone(),
            action: "LOGIN".into(),
            device_id: device.clone(),
            metadata: json!({"isNewDevice":is_new_device,"deviceChanged":device_changed}),
            timestamp: None,
        },
    )
    .await;
    if device_changed {
        audit::record_user_action(
            &state,
            UserAuditEntry {
                user_id: user.id.to_string(),
                phone_number: user.phone_number.clone(),
                action: "DEVICE_CHANGE".into(),
                device_id: device.clone(),
                metadata: json!({"previousDeviceId":user.device_id,"deviceId":device}),
                timestamp: None,
            },
        )
        .await;
    }
    let sid = auth::create_session(&state, "user", user.id, user.token_version).await?;
    let token = auth::sign_user(
        &state,
        user.id,
        &user.phone_number,
        &user.name,
        Some(&device),
        &sid,
        user.token_version,
    )?;
    let secure_cookie = state.0.config.is_production() || state.0.config.testing;
    let user_json = json!({"id":user.id,"name":user.name,"phone_number":user.phone_number});
    let message = if device_changed {
        "Login successful (device changed)"
    } else {
        "Login successful"
    };
    let body = success_message(
        json!({"user":user_json,"token":token,"isNewDevice":is_new_device,"deviceChanged":device_changed}),
        message,
    );
    let mut response = axum::response::IntoResponse::into_response(body);
    response.headers_mut().append(
        header::SET_COOKIE,
        auth::cookie(
            "auth_token",
            &token,
            state.0.config.jwt_lifetime_days.saturating_mul(86_400),
            secure_cookie,
        )
        .parse()
        .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

async fn profile(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<impl IntoResponse, ApiError> {
    let user = auth::require_user(&state, &headers, &uri).await?;
    Ok(success(
        json!({"user":{"id":user.id,"name":user.name,"phone_number":user.phone}}),
    ))
}

async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
) -> Result<axum::response::Response, ApiError> {
    let user = auth::require_user(&state, &headers, &uri).await?;
    UserRepository::new(state.0.db.clone())
        .increment_token_version(user.id)
        .await?;
    auth::revoke_all_sessions(&state, "user", user.id).await?;
    let secure = state.0.config.is_production() || state.0.config.testing;
    let mut response = axum::response::IntoResponse::into_response(success_message(
        Value::Null,
        "Logged out successfully",
    ));
    response.headers_mut().append(
        header::SET_COOKIE,
        auth::cookie("auth_token", "", 0, secure)
            .parse()
            .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

fn digits_only(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}

fn normalize_name(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}
