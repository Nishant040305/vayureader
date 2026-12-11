use crate::{
    error::ApiError,
    models::User,
    repositories::postgres::UserRepository,
    response::{success, success_message},
    services::{
        audit::{self, UserAuditEntry},
        auth,
        security_questions::{self, QuestionAnswer, StoredQuestion},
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
struct SetupBody {
    #[serde(rename = "securityQuestions")]
    security_questions: Vec<QuestionAnswer>,
}
#[derive(Deserialize)]
struct RecoveryStart {
    phone_number: String,
}
#[derive(Deserialize)]
struct RecoveryVerify {
    phone_number: String,
    answers: Vec<QuestionAnswer>,
    #[serde(rename = "deviceId")]
    device_id: String,
}
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/questions", get(questions))
        .route("/setup", post(setup))
        .route("/initiate", post(initiate))
        .route("/verify", post(verify))
}

async fn questions() -> impl IntoResponse {
    success(json!({"questions":security_questions::AVAILABLE_QUESTIONS}))
}

async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<SetupBody>,
) -> Result<impl IntoResponse, ApiError> {
    let user = auth::require_user(&state, &headers, &uri).await?;
    let users = UserRepository::new(state.0.db.clone());
    let existing = users
        .find_by_id(user.id)
        .await?
        .ok_or_else(ApiError::internal)?
        .security_questions
        .unwrap_or_else(|| json!([]));
    if existing.as_array().is_some_and(|rows| !rows.is_empty()) {
        return Err(ApiError::bad_request("Security questions already set"));
    }
    if body.security_questions.len() < 2 {
        return Err(ApiError::bad_request(
            "At least 2 security questions required",
        ));
    }
    let hashed = security_questions::hash_answers(body.security_questions).await?;
    let encoded = serde_json::to_value(hashed).map_err(|_| ApiError::internal())?;
    users.update_security_questions(user.id, &encoded).await?;
    users.set_verified(user.id, true).await?;
    Ok(success_message(
        Value::Null,
        "Security questions set successfully",
    ))
}

async fn initiate(
    State(state): State<AppState>,
    Json(body): Json<RecoveryStart>,
) -> Result<impl IntoResponse, ApiError> {
    let phone = digits_only(&body.phone_number);
    let user = load_user(&state, &phone)
        .await?
        .ok_or_else(|| ApiError::not_found("No account found with this phone number"))?;
    let stored: Vec<StoredQuestion> =
        serde_json::from_value(user.security_questions.unwrap_or_else(|| json!([])))
            .map_err(|_| ApiError::bad_request("No security questions set for this account"))?;
    if stored.is_empty() {
        return Err(ApiError::bad_request(
            "No security questions set for this account",
        ));
    }
    let questions = stored
        .into_iter()
        .map(|q| json!({"question":q.question}))
        .collect::<Vec<_>>();
    Ok(success_message(
        json!({"phone_number":phone,"securityQuestions":questions}),
        "Please answer your security questions",
    ))
}

async fn verify(
    State(state): State<AppState>,
    Json(body): Json<RecoveryVerify>,
) -> Result<impl IntoResponse, ApiError> {
    let phone = digits_only(&body.phone_number);
    let device = body.device_id.trim().to_owned();
    if !(10..=15).contains(&phone.len()) || device.is_empty() || device.len() > 255 {
        return Err(ApiError::bad_request(
            "Phone number, answers, and deviceId are required",
        ));
    }
    let user = load_user(&state, &phone)
        .await?
        .ok_or_else(|| ApiError::not_found("User not found"))?;
    if user.is_blocked {
        return Err(ApiError::unauthorized("User is blocked"));
    }
    let stored: Vec<StoredQuestion> =
        serde_json::from_value(user.security_questions.unwrap_or_else(|| json!([])))
            .map_err(|_| ApiError::bad_request("No security questions set"))?;
    security_questions::verify_answers(body.answers, stored).await?;
    let device_changed = user.device_id.as_deref() != Some(device.as_str());
    UserRepository::new(state.0.db.clone())
        .update_device_after_recovery(user.id, &device)
        .await?
        .ok_or_else(|| ApiError::not_found("User not found"))?;
    audit::record_user_action(
        &state,
        UserAuditEntry {
            user_id: user.id.to_string(),
            phone_number: user.phone_number.clone(),
            action: "LOGIN".into(),
            device_id: device.clone(),
            metadata: json!({"recovery":true,"deviceChanged":device_changed}),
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
    let data = json!({"user":{"id":user.id,"name":user.name,"phone_number":user.phone_number},"token":token});
    let mut response = axum::response::IntoResponse::into_response(success_message(
        data,
        "Account recovered successfully",
    ));
    let secure = state.0.config.is_production() || state.0.config.testing;
    response.headers_mut().append(
        header::SET_COOKIE,
        auth::cookie(
            "auth_token",
            &token,
            state.0.config.jwt_lifetime_days * 86_400,
            secure,
        )
        .parse()
        .map_err(|_| ApiError::internal())?,
    );
    Ok(response)
}

async fn load_user(state: &AppState, phone: &str) -> Result<Option<User>, ApiError> {
    Ok(UserRepository::new(state.0.db.clone())
        .find_by_phone(phone)
        .await?)
}
fn digits_only(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}
