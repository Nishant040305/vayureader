use crate::{
    services::auth::{Claims, bearer},
    state::AppState,
};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::Aead};
use axum::{
    body::{Body, to_bytes},
    extract::State,
    http::{Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hkdf::Hkdf;
use rand::RngCore;
use sha2::Sha256;

const HKDF_SALT: &[u8] = b"vayureader-e2ee-v1";
const HKDF_INFO: &[u8] = b"api-payload-encryption";
const BODY_LIMIT: usize = 100 * 1024 * 1024;

pub async fn apply_e2ee(
    State(state): State<AppState>,
    mut request: Request<Body>,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if state.0.config.security_bypass || excluded(path) {
        return next.run(request).await;
    }
    let token = bearer(request.headers(), "admin_token")
        .or_else(|| bearer(request.headers(), "auth_token"));
    let Some(token) = token else {
        return next.run(request).await;
    };
    let Ok(claims) = crate::services::auth::decode_claims(&state, &token) else {
        return next.run(request).await;
    };
    let Some((id, contact)) = identity(&claims) else {
        return next.run(request).await;
    };
    let Ok(key) = derive_key(&id, &contact, claims.token_version) else {
        return next.run(request).await;
    };

    let is_text = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/plain"));
    if is_text {
        let (mut parts, body) = request.into_parts();
        let packed = match to_bytes(body, BODY_LIMIT).await {
            Ok(bytes) => bytes,
            Err(_) => {
                return api_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "PAYLOAD_TOO_LARGE",
                    "Request body too large",
                );
            }
        };
        let encrypted = match std::str::from_utf8(&packed)
            .ok()
            .and_then(|value| STANDARD.decode(value.trim()).ok())
        {
            Some(bytes) => bytes,
            None => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "E2EE: Failed to decrypt request",
                );
            }
        };
        let plaintext = match decrypt(&encrypted, &key) {
            Ok(value) => value,
            Err(_) => {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "VALIDATION_ERROR",
                    "E2EE: Failed to decrypt request",
                );
            }
        };
        if serde_json::from_slice::<serde_json::Value>(&plaintext).is_err() {
            return api_error(
                StatusCode::BAD_REQUEST,
                "VALIDATION_ERROR",
                "E2EE: Decrypted request is not valid JSON",
            );
        }
        parts.headers.insert(
            header::CONTENT_TYPE,
            header::HeaderValue::from_static("application/json"),
        );
        request = Request::from_parts(parts, Body::from(plaintext));
    }

    let response = next.run(request).await;
    if response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_none_or(|value| !value.starts_with("application/json"))
    {
        return response;
    }
    encrypt_response(response, &key).await
}

fn excluded(path: &str) -> bool {
    [
        "/health",
        "/ready",
        "/api/auth/login",
        "/api/admin/login",
        "/api/recovery",
        "/api/admin/recovery",
        "/api/events",
        "/internal/jobs/",
    ]
    .iter()
    .any(|prefix| path.starts_with(prefix))
}

fn identity(claims: &Claims) -> Option<(String, String)> {
    match claims.token_type.as_str() {
        "user" => Some((claims.user_id.clone()?, claims.phone_number.clone()?)),
        "admin" => Some((claims.admin_id.clone()?, claims.contact.clone()?)),
        _ => None,
    }
}

fn derive_key(id: &str, contact: &str, token_version: i32) -> Result<[u8; 32], ()> {
    let ikm = format!("{id}:{contact}:{token_version}");
    let hkdf = Hkdf::<Sha256>::new(Some(HKDF_SALT), ikm.as_bytes());
    let mut key = [0_u8; 32];
    hkdf.expand(HKDF_INFO, &mut key).map_err(|_| ())?;
    Ok(key)
}

fn decrypt(packed: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, ()> {
    if packed.len() < 29 {
        return Err(());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| ())?;
    cipher
        .decrypt(Nonce::from_slice(&packed[..12]), &packed[12..])
        .map_err(|_| ())
}

fn encrypt(plaintext: &[u8], key: &[u8; 32]) -> Result<Vec<u8>, ()> {
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| ())?;
    let mut nonce = [0_u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let encrypted = cipher
        .encrypt(Nonce::from_slice(&nonce), plaintext)
        .map_err(|_| ())?;
    let mut packed = nonce.to_vec();
    packed.extend(encrypted);
    Ok(packed)
}

#[derive(Clone, Copy, Debug)]
pub struct MetadataDecryptError;

impl std::fmt::Display for MetadataDecryptError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("metadata could not be decrypted")
    }
}

impl std::error::Error for MetadataDecryptError {}

pub fn decrypt_metadata(claims: &Claims, encoded: &str) -> Result<Vec<u8>, MetadataDecryptError> {
    let (id, contact) = identity(claims).ok_or(MetadataDecryptError)?;
    let key = derive_key(&id, &contact, claims.token_version).map_err(|_| MetadataDecryptError)?;
    let packed = STANDARD.decode(encoded).map_err(|_| MetadataDecryptError)?;
    decrypt(&packed, &key).map_err(|_| MetadataDecryptError)
}

async fn encrypt_response(response: Response, key: &[u8; 32]) -> Response {
    let (mut parts, body) = response.into_parts();
    let bytes = match to_bytes(body, BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Response encryption failed",
            );
        }
    };
    let packed = match encrypt(&bytes, key) {
        Ok(value) => value,
        Err(_) => {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL_ERROR",
                "Response encryption failed",
            );
        }
    };
    parts.headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    parts.headers.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, no-cache, must-revalidate, proxy-revalidate"),
    );
    parts
        .headers
        .insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
    parts
        .headers
        .insert(header::EXPIRES, header::HeaderValue::from_static("0"));
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, Body::from(STANDARD.encode(packed)))
}

fn api_error(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        axum::Json(serde_json::json!({"success":false,"message":message,"errorCode":code})),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::{decrypt, derive_key, encrypt, identity};
    use crate::services::auth::Claims;
    #[test]
    fn e2ee_key_matches_identity_inputs() {
        assert_eq!(
            derive_key("id", "phone", 1).unwrap(),
            derive_key("id", "phone", 1).unwrap()
        );
    }

    #[test]
    fn encrypted_payload_roundtrips_and_authenticates_nonce_and_ciphertext() {
        let key = derive_key("user-id", "+10000000000", 3).unwrap();
        let plaintext = br#"{"sensitive":true}"#;
        let packed = encrypt(plaintext, &key).unwrap();
        assert_eq!(decrypt(&packed, &key).unwrap(), plaintext);
        assert!(decrypt(&packed, &derive_key("user-id", "+10000000000", 4).unwrap()).is_err());

        let mut tampered = packed.clone();
        *tampered.last_mut().unwrap() ^= 1;
        assert!(decrypt(&tampered, &key).is_err());
    }

    #[test]
    fn rejects_short_and_truncated_payloads() {
        let key = derive_key("user-id", "contact", 1).unwrap();
        for payload in [&[][..], &[0_u8; 12][..], &[0_u8; 27][..]] {
            assert!(decrypt(payload, &key).is_err());
        }
    }
    #[test]
    fn extracts_only_expected_identity_types() {
        let claims = Claims {
            exp: 1,
            token_type: "user".into(),
            user_id: Some("u".into()),
            admin_id: None,
            sid: None,
            jti: None,
            token_version: 0,
            phone_number: Some("p".into()),
            contact: None,
            name: None,
            device_id: None,
            permissions: vec![],
            cnf: None,
        };
        assert_eq!(identity(&claims), Some(("u".into(), "p".into())));
    }
}
