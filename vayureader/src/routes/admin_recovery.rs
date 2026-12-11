use crate::{
    error::ApiError,
    models::Admin,
    repositories::postgres::AdminRepository,
    response::{success, success_message},
    services::{
        auth,
        dpop::{self, PublicJwk},
        otp,
        security_questions::{self, QuestionAnswer, StoredQuestion},
    },
    state::AppState,
};
use axum::{
    Json, Router,
    extract::{OriginalUri, State},
    http::{HeaderMap, Method, header},
    response::IntoResponse,
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
struct SetupBody {
    #[serde(rename = "securityQuestions")]
    security_questions: Vec<QuestionAnswer>,
}
#[derive(Deserialize)]
struct ContactBody {
    contact: String,
}
#[derive(Deserialize)]
struct VerifyAnswers {
    contact: String,
    answers: Vec<QuestionAnswer>,
}
#[derive(Deserialize)]
struct ResetBody {
    contact: String,
    otp: String,
    #[serde(rename = "loginToken")]
    login_token: String,
    #[serde(rename = "newPassword")]
    new_password: String,
    #[serde(rename = "dpopPublicKey")]
    dpop_public_key: Option<PublicJwk>,
}
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/questions", get(questions))
        .route("/setup", post(setup))
        .route("/initiate", post(initiate))
        // Keep the legacy dashboard/Node API paths while retaining descriptive aliases.
        .route("/verify", post(verify_answers))
        .route("/verify-answers", post(verify_answers))
        .route("/reset", post(reset_password))
        .route("/reset-password", post(reset_password))
}
async fn questions() -> impl IntoResponse {
    success(json!({"questions":security_questions::AVAILABLE_QUESTIONS}))
}

async fn setup(
    State(state): State<AppState>,
    headers: HeaderMap,
    method: Method,
    OriginalUri(uri): OriginalUri,
    Json(body): Json<SetupBody>,
) -> Result<impl IntoResponse, ApiError> {
    let admin = auth::require_admin(&state, &headers, &method, &uri).await?;
    if body.security_questions.len() < 3 || body.security_questions.len() > 5 {
        return Err(ApiError::bad_request(
            "At least 3 and at most 5 security questions are required",
        ));
    }
    let hashed = security_questions::hash_answers(body.security_questions).await?;
    let value = serde_json::to_value(hashed).map_err(|_| ApiError::internal())?;
    let admins = AdminRepository::new(state.0.db.clone());
    admins.update_security_questions(admin.id, &value).await?;
    admins.set_verified(admin.id, true).await?;
    Ok(success_message(
        json!({"message":"Security questions set successfully","isVerified":true}),
        "Security questions set successfully",
    ))
}

async fn initiate(
    State(state): State<AppState>,
    Json(body): Json<ContactBody>,
) -> Result<impl IntoResponse, ApiError> {
    let contact = digits_only(&body.contact);
    let admin = load_admin(&state, &contact)
        .await?
        .ok_or_else(|| ApiError::bad_request("Unable to initiate recovery for this contact"))?;
    let questions: Vec<StoredQuestion> =
        serde_json::from_value(admin.security_questions.unwrap_or_else(|| json!([])))
            .map_err(|_| ApiError::bad_request("No security questions set for this account"))?;
    if questions.is_empty() {
        return Err(ApiError::bad_request(
            "No security questions set for this account",
        ));
    }
    Ok(success(
        json!({"questions":questions.iter().map(|q|q.question.clone()).collect::<Vec<_>>(),"message":"Please answer your security questions"}),
    ))
}

async fn verify_answers(
    State(state): State<AppState>,
    Json(body): Json<VerifyAnswers>,
) -> Result<impl IntoResponse, ApiError> {
    let contact = digits_only(&body.contact);
    let admin = load_admin(&state, &contact)
        .await?
        .ok_or_else(|| ApiError::bad_request("Invalid contact"))?;
    let questions: Vec<StoredQuestion> =
        serde_json::from_value(admin.security_questions.unwrap_or_else(|| json!([])))
            .map_err(|_| ApiError::bad_request("No security questions set"))?;
    security_questions::verify_answers(body.answers, questions).await?;
    let login_token = otp::generate_login_token();
    let code = otp::generate_otp();
    let device = format!("recovery-{contact}");
    otp::save_otp(&state, &contact, &code, &login_token, &device).await?;
    tokio::spawn(otp::send_otp(state.clone(), contact, code.clone()));
    let mut payload = json!({"message":if state.0.config.skip_otp_send{"Security answers verified. OTP generated (DEV MODE)"}else{"Security answers verified. OTP sent to your phone"},"loginToken":login_token});
    if state.0.config.skip_otp_send {
        payload["otp"] = json!(code);
    }
    Ok(success(payload))
}

async fn reset_password(
    State(state): State<AppState>,
    Json(body): Json<ResetBody>,
) -> Result<impl IntoResponse, ApiError> {
    let contact = digits_only(&body.contact);
    if !(8..=100).contains(&body.new_password.len())
        || body.login_token.is_empty()
        || body.otp.is_empty()
    {
        return Err(ApiError::bad_request(
            "Contact, OTP, loginToken, and a valid newPassword are required",
        ));
    }
    let confirmation = if state.0.config.dpop_enabled {
        let jwk = body
            .dpop_public_key
            .as_ref()
            .ok_or_else(|| ApiError::bad_request("dpopPublicKey is required"))?;
        Some(auth::Confirmation {
            jkt: dpop::validate_public_jwk(jwk)?,
        })
    } else {
        None
    };
    let admin = load_admin(&state, &contact)
        .await?
        .ok_or_else(|| ApiError::bad_request("Invalid contact"))?;
    otp::verify_otp(
        &state,
        &contact,
        &body.otp,
        &body.login_token,
        &format!("recovery-{contact}"),
    )
    .await?;
    let password_hash = auth::hash_password(body.new_password).await?;
    let admin = AdminRepository::new(state.0.db.clone())
        .complete_recovery(admin.id, &password_hash)
        .await?
        .ok_or_else(|| ApiError::not_found("Administrator not found"))?;
    let new_version = admin.token_version;
    auth::revoke_all_sessions(&state, "admin", admin.id).await?;
    let sid = auth::create_session(&state, "admin", admin.id, new_version).await?;
    let token = auth::sign_admin(
        &state,
        admin.id,
        &admin.name,
        &admin.contact,
        admin.permissions.clone(),
        &sid,
        new_version,
        confirmation,
    )?;
    let mut response = axum::response::IntoResponse::into_response(success(
        json!({"admin":{"id":admin.id,"name":admin.name,"contact":admin.contact,"permissions":admin.permissions,"isVerified":true},"token":token,"message":"Password reset successful"}),
    ));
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

async fn load_admin(state: &AppState, contact: &str) -> Result<Option<Admin>, ApiError> {
    Ok(AdminRepository::new(state.0.db.clone())
        .find_by_contact(contact)
        .await?)
}
fn digits_only(value: &str) -> String {
    value.chars().filter(char::is_ascii_digit).collect()
}
