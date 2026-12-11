use crate::{
    error::ApiError,
    repositories::postgres::{AdminRepository, UserRepository},
    state::AppState,
};
use axum::http::{HeaderMap, Method, Uri};
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use rand::{RngCore, rngs::OsRng};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Claims {
    pub exp: usize,
    #[serde(rename = "type")]
    pub token_type: String,
    #[serde(rename = "userId", default)]
    pub user_id: Option<String>,
    #[serde(rename = "adminId", default)]
    pub admin_id: Option<String>,
    #[serde(default)]
    pub sid: Option<String>,
    #[serde(default)]
    pub jti: Option<String>,
    #[serde(rename = "tokenVersion", default)]
    pub token_version: i32,
    #[serde(rename = "phone_number", default)]
    pub phone_number: Option<String>,
    #[serde(default)]
    pub contact: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(rename = "deviceId", default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub cnf: Option<Confirmation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Confirmation {
    pub jkt: String,
}

#[derive(Clone, Debug)]
pub struct UserIdentity {
    pub id: Uuid,
    pub phone: String,
    pub name: String,
    pub device_id: Option<String>,
    pub sid: String,
    pub token_version: i32,
    pub is_verified: bool,
    pub claims: Claims,
    pub bearer: String,
}

#[derive(Clone, Debug)]
pub struct AdminIdentity {
    pub id: Uuid,
    pub name: String,
    pub contact: String,
    pub permissions: Vec<String>,
    pub sid: String,
    pub token_version: i32,
    pub claims: Claims,
    pub bearer: String,
}

pub enum Principal {
    User(UserIdentity),
    Admin(AdminIdentity),
}

pub fn opaque_id(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    OsRng.fill_bytes(&mut value);
    base64::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, value)
}

pub async fn create_session(
    state: &AppState,
    kind: &str,
    account_id: Uuid,
    version: i32,
) -> Result<String, ApiError> {
    let sid = opaque_id(24);
    let ttl = if kind == "user" {
        state.0.config.jwt_lifetime_days
    } else {
        state.0.config.jwt_expiry_days
    }
    .saturating_mul(86_400)
    .clamp(60, 2_147_483_647);
    let session = json!({"type":kind,"accountId":account_id.to_string(),"tokenVersion":version,"createdAt":Utc::now()});
    let index_key = format!("auth:session:index:{kind}:{account_id}");
    let session_key = format!("auth:session:{sid}");
    let serialized = serde_json::to_string(&session).map_err(|_| ApiError::internal())?;
    let mut redis = state.0.redis.clone();
    redis::cmd("SET")
        .arg(session_key)
        .arg(serialized)
        .arg("EX")
        .arg(ttl)
        .query_async::<()>(&mut redis)
        .await
        .map_err(ApiError::from)?;
    redis
        .sadd::<_, _, ()>(&index_key, &sid)
        .await
        .map_err(ApiError::from)?;
    redis
        .expire::<_, ()>(&index_key, ttl)
        .await
        .map_err(ApiError::from)?;
    Ok(sid)
}

pub async fn revoke_all_sessions(
    state: &AppState,
    kind: &str,
    account_id: Uuid,
) -> Result<(), ApiError> {
    let key = format!("auth:session:index:{kind}:{account_id}");
    let mut redis = state.0.redis.clone();
    let ids: Vec<String> = redis.smembers(&key).await.map_err(ApiError::from)?;
    let mut pipe = redis::pipe();
    for id in ids {
        pipe.del(format!("auth:session:{id}"));
    }
    pipe.del(key)
        .query_async::<()>(&mut redis)
        .await
        .map_err(ApiError::from)?;
    Ok(())
}

pub fn sign_user(
    state: &AppState,
    id: Uuid,
    phone: &str,
    name: &str,
    device: Option<&str>,
    sid: &str,
    version: i32,
) -> Result<String, ApiError> {
    let exp_days = state.0.config.jwt_lifetime_days;
    let claims = Claims {
        exp: (Utc::now().timestamp() + exp_days * 86_400) as usize,
        token_type: "user".into(),
        user_id: Some(id.to_string()),
        admin_id: None,
        sid: Some(sid.into()),
        jti: Some(opaque_id(16)),
        token_version: version,
        phone_number: Some(phone.into()),
        contact: None,
        name: Some(name.into()),
        device_id: device.map(str::to_owned),
        permissions: vec![],
        cnf: None,
    };
    sign(state, claims)
}

// The arguments mirror the authenticated admin claim set at the call sites.
#[allow(clippy::too_many_arguments)]
pub fn sign_admin(
    state: &AppState,
    id: Uuid,
    name: &str,
    contact: &str,
    permissions: Vec<String>,
    sid: &str,
    version: i32,
    confirmation: Option<Confirmation>,
) -> Result<String, ApiError> {
    let claims = Claims {
        exp: (Utc::now().timestamp() + state.0.config.jwt_expiry_days * 86_400) as usize,
        token_type: "admin".into(),
        user_id: None,
        admin_id: Some(id.to_string()),
        sid: Some(sid.into()),
        jti: Some(opaque_id(16)),
        token_version: version,
        phone_number: None,
        contact: Some(contact.into()),
        name: Some(name.into()),
        device_id: None,
        permissions,
        cnf: confirmation,
    };
    sign(state, claims)
}

fn sign(state: &AppState, claims: Claims) -> Result<String, ApiError> {
    encode_claims(&claims, state.0.config.jwt_secret.as_bytes())
}

fn encode_claims(claims: &Claims, secret: &[u8]) -> Result<String, ApiError> {
    encode(
        &Header::new(Algorithm::HS256),
        claims,
        &EncodingKey::from_secret(secret),
    )
    .map_err(|error| {
        tracing::error!(%error, "jwt signing failed");
        ApiError::internal()
    })
}

pub fn decode_claims(state: &AppState, token: &str) -> Result<Claims, ApiError> {
    decode_claims_with_secret(token, state.0.config.jwt_secret.as_bytes())
}

fn decode_claims_with_secret(token: &str, secret: &[u8]) -> Result<Claims, ApiError> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.validate_exp = true;
    decode::<Claims>(token, &DecodingKey::from_secret(secret), &validation)
        .map(|data| data.claims)
        .map_err(|_| ApiError::unauthorized("Invalid or expired token"))
}

pub fn bearer(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    if let Some(value) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        && let Some(token) = value.strip_prefix("Bearer ")
    {
        return Some(token.trim().to_owned());
    }
    headers
        .get(axum::http::header::COOKIE)
        .and_then(|value| value.to_str().ok())?
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find_map(|(key, value)| (key == cookie_name).then(|| value.to_owned()))
}

async fn validate_session(state: &AppState, claims: &Claims, id: Uuid) -> Result<(), ApiError> {
    let sid = claims
        .sid
        .as_deref()
        .ok_or_else(|| ApiError::unauthorized("Session expired. Please login again."))?;
    let mut redis = state.0.redis.clone();
    let session: Option<String> = redis
        .get(format!("auth:session:{sid}"))
        .await
        .map_err(ApiError::from)?;
    let session: serde_json::Value = session
        .and_then(|value| serde_json::from_str(&value).ok())
        .ok_or_else(|| ApiError::unauthorized("Session expired. Please login again."))?;
    let expected_id = id.to_string();
    if session["accountId"].as_str() != Some(expected_id.as_str())
        || session["tokenVersion"].as_i64() != Some(i64::from(claims.token_version))
        || session["type"].as_str() != Some(&claims.token_type)
    {
        return Err(ApiError::unauthorized(
            "Session expired. Please login again.",
        ));
    }
    Ok(())
}

pub async fn require_user(
    state: &AppState,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<UserIdentity, ApiError> {
    let token =
        bearer(headers, "auth_token").ok_or_else(|| ApiError::unauthorized("No token provided"))?;
    let claims = decode_claims(state, &token)?;
    if claims.token_type != "user" {
        return Err(ApiError::unauthorized("Invalid token type"));
    }
    let id = Uuid::parse_str(
        claims
            .user_id
            .as_deref()
            .ok_or_else(|| ApiError::unauthorized("Invalid token"))?,
    )
    .map_err(|_| ApiError::unauthorized("Invalid token"))?;
    validate_session(state, &claims, id).await?;
    let user = UserRepository::new(state.0.db.clone())
        .find_by_id(id)
        .await?
        .ok_or_else(|| ApiError::unauthorized("User no longer exists"))?;
    if user.is_blocked {
        return Err(ApiError::unauthorized("User is blocked"));
    }
    if !user.is_verified && uri.path() != "/api/recovery/setup" {
        return Err(ApiError::forbidden("Security setup required"));
    }
    if user.token_version != claims.token_version {
        return Err(ApiError::unauthorized(
            "Session expired. Please login again.",
        ));
    }
    let sid = claims
        .sid
        .clone()
        .ok_or_else(|| ApiError::unauthorized("Session expired"))?;
    Ok(UserIdentity {
        id: user.id,
        phone: user.phone_number,
        name: user.name,
        device_id: user.device_id,
        sid,
        token_version: user.token_version,
        is_verified: user.is_verified,
        claims,
        bearer: token,
    })
}

pub async fn require_admin(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
    uri: &Uri,
) -> Result<AdminIdentity, ApiError> {
    let token = bearer(headers, "admin_token")
        .ok_or_else(|| ApiError::unauthorized("No token provided"))?;
    let claims = decode_claims(state, &token)?;
    if claims.token_type != "admin" {
        return Err(ApiError::unauthorized("Invalid token type"));
    }
    crate::services::dpop::verify_request(state, &claims, &token, headers, method, uri).await?;
    let id = Uuid::parse_str(
        claims
            .admin_id
            .as_deref()
            .ok_or_else(|| ApiError::unauthorized("Invalid token"))?,
    )
    .map_err(|_| ApiError::unauthorized("Invalid token"))?;
    validate_session(state, &claims, id).await?;
    let admin = AdminRepository::new(state.0.db.clone())
        .find_by_id(id)
        .await?
        .ok_or_else(|| ApiError::unauthorized("Admin account no longer exists"))?;
    if admin.token_version != claims.token_version {
        return Err(ApiError::unauthorized(
            "Session expired. Please login again.",
        ));
    }
    if !(admin.is_verified || method == Method::POST && is_admin_recovery_setup_path(uri.path())) {
        return Err(ApiError::forbidden(
            "Security setup required for this admin",
        ));
    }
    let sid = claims
        .sid
        .clone()
        .ok_or_else(|| ApiError::unauthorized("Session expired"))?;
    Ok(AdminIdentity {
        id: admin.id,
        name: admin.name,
        contact: admin.contact,
        permissions: admin.permissions,
        sid,
        token_version: admin.token_version,
        claims,
        bearer: token,
    })
}

fn is_admin_recovery_setup_path(path: &str) -> bool {
    matches!(
        path.trim_end_matches('/'),
        "/setup" | "/recovery/setup" | "/api/admin/recovery/setup"
    )
}

pub async fn require_unified(
    state: &AppState,
    headers: &HeaderMap,
    method: &Method,
    uri: &Uri,
) -> Result<Principal, ApiError> {
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| bearer(headers, "admin_token"))
        .or_else(|| bearer(headers, "auth_token"))
        .ok_or_else(|| ApiError::unauthorized("No token provided"))?;
    let claims = decode_claims(state, &token)?;
    match claims.token_type.as_str() {
        "admin" => Ok(Principal::Admin(
            require_admin(state, headers, method, uri).await?,
        )),
        "user" => Ok(Principal::User(require_user(state, headers, uri).await?)),
        _ => Err(ApiError::unauthorized("Invalid token type")),
    }
}

pub fn require_permission(admin: &AdminIdentity, permission: &str) -> Result<(), ApiError> {
    if admin.permissions.iter().any(|item| item == "*")
        || admin.permissions.iter().any(|item| item == permission)
    {
        Ok(())
    } else {
        Err(ApiError::forbidden("Insufficient permissions"))
    }
}

pub async fn hash_password(password: String) -> Result<String, ApiError> {
    tokio::task::spawn_blocking(move || bcrypt::hash(password, bcrypt::DEFAULT_COST))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|_| ApiError::internal())
}

pub async fn verify_password(password: String, hash: String) -> Result<bool, ApiError> {
    tokio::task::spawn_blocking(move || bcrypt::verify(password, &hash))
        .await
        .map_err(|_| ApiError::internal())?
        .map_err(|_| ApiError::internal())
}

pub fn cookie(name: &str, value: &str, max_age_seconds: i64, secure: bool) -> String {
    let same_site = if secure { "None" } else { "Lax" };
    format!(
        "{name}={value}; HttpOnly; SameSite={same_site}; Path=/; Max-Age={max_age_seconds}{}",
        if secure { "; Secure" } else { "" }
    )
}

#[cfg(test)]
mod tests {
    use super::{
        Claims, Confirmation, bearer, decode_claims_with_secret, encode_claims,
        is_admin_recovery_setup_path,
    };
    use axum::http::{HeaderMap, HeaderValue};

    fn claims(exp: usize) -> Claims {
        Claims {
            exp,
            token_type: "admin".into(),
            user_id: None,
            admin_id: Some("admin-id".into()),
            sid: Some("session-id".into()),
            jti: Some("token-id".into()),
            token_version: 7,
            phone_number: None,
            contact: Some("admin@example.test".into()),
            name: Some("Admin".into()),
            device_id: None,
            permissions: vec!["users:read".into()],
            cnf: Some(Confirmation {
                jkt: "thumbprint".into(),
            }),
        }
    }

    #[test]
    fn jwt_roundtrip_preserves_security_claims_and_requires_correct_secret() {
        let token =
            encode_claims(&claims(4_102_444_800), b"a sufficiently long test secret").unwrap();
        let decoded =
            decode_claims_with_secret(&token, b"a sufficiently long test secret").unwrap();
        assert_eq!(decoded.token_type, "admin");
        assert_eq!(decoded.admin_id.as_deref(), Some("admin-id"));
        assert_eq!(decoded.sid.as_deref(), Some("session-id"));
        assert_eq!(decoded.jti.as_deref(), Some("token-id"));
        assert_eq!(decoded.token_version, 7);
        assert_eq!(decoded.permissions, ["users:read"]);
        assert_eq!(decoded.cnf.unwrap().jkt, "thumbprint");
        assert!(decode_claims_with_secret(&token, b"another secret of sufficient length").is_err());
    }

    #[test]
    fn jwt_rejects_expired_and_malformed_tokens() {
        let secret = b"a sufficiently long test secret";
        let expired = encode_claims(&claims(1), secret).unwrap();
        assert!(decode_claims_with_secret(&expired, secret).is_err());
        assert!(decode_claims_with_secret("not.a.jwt", secret).is_err());
    }

    #[test]
    fn bearer_prefers_authorization_and_supports_cookie_fallback() {
        let mut headers = HeaderMap::new();
        headers.insert(
            "cookie",
            HeaderValue::from_static("other=x; auth_token=cookie-token"),
        );
        assert_eq!(
            bearer(&headers, "auth_token").as_deref(),
            Some("cookie-token")
        );
        headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer header-token "),
        );
        assert_eq!(
            bearer(&headers, "auth_token").as_deref(),
            Some("header-token")
        );
    }

    #[test]
    fn recognizes_only_the_admin_security_setup_paths() {
        assert!(is_admin_recovery_setup_path("/setup"));
        assert!(is_admin_recovery_setup_path("/recovery/setup"));
        assert!(is_admin_recovery_setup_path("/api/admin/recovery/setup/"));
        assert!(!is_admin_recovery_setup_path("/api/admin/me"));
        assert!(!is_admin_recovery_setup_path("/api/admin/sub-admins/setup"));
    }
}
