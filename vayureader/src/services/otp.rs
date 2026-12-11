use crate::{error::ApiError, state::AppState};
use aes_gcm::{Aes256Gcm, KeyInit, Nonce, aead::Aead};
use base64::{Engine, engine::general_purpose::STANDARD};
use rand::{Rng, distributions::Uniform};
use redis::AsyncCommands;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const OTP_PREFIX: &str = "vayureader-otp:";

#[derive(Serialize, Deserialize)]
struct OtpRecord {
    otp: String,
    #[serde(default)]
    device_id: String,
    #[serde(default)]
    failed_attempts: u32,
}

pub fn generate_otp() -> String {
    let code: u32 = rand::thread_rng().sample(Uniform::new(100_000, 1_000_000));
    code.to_string()
}

pub fn generate_login_token() -> String {
    crate::services::auth::opaque_id(32)
}

pub async fn save_otp(
    state: &AppState,
    identifier: &str,
    otp: &str,
    login_token: &str,
    device_id: &str,
) -> Result<(), ApiError> {
    let encrypted = encrypt_otp(state.0.config.jwt_secret.as_bytes(), otp, login_token)?;
    let record = serde_json::to_string(&OtpRecord {
        otp: encrypted,
        device_id: device_id.to_owned(),
        failed_attempts: 0,
    })
    .map_err(|_| ApiError::internal())?;
    let mut redis = state.0.redis.clone();
    redis
        .set_ex::<_, _, ()>(
            otp_key(identifier),
            record,
            state.0.config.otp_expiry_seconds,
        )
        .await
        .map_err(ApiError::from)
}

pub async fn verify_otp(
    state: &AppState,
    identifier: &str,
    supplied: &str,
    login_token: &str,
    device_id: &str,
) -> Result<(), ApiError> {
    let key = otp_key(identifier);
    let mut redis = state.0.redis.clone();
    let raw: Option<String> = redis.get(&key).await.map_err(ApiError::from)?;
    let raw = raw.ok_or_else(|| {
        ApiError::bad_request("OTP has expired or does not exist. Please request a new one.")
    })?;
    let record: OtpRecord = serde_json::from_str(&raw)
        .map_err(|_| ApiError::bad_request("Invalid OTP record; request a new code"))?;
    if !record.device_id.is_empty() && !device_id.is_empty() && record.device_id != device_id {
        return Err(ApiError::unauthorized(
            "Authentication failed: Device mismatch. Please login again from the original device.",
        ));
    }
    if record.failed_attempts >= state.0.config.otp_max_attempts {
        let _: () = redis.del(&key).await.map_err(ApiError::from)?;
        return Err(ApiError::bad_request(
            "Too many failed attempts. Please request a new OTP.",
        ));
    }
    let actual = decrypt_otp(
        state.0.config.jwt_secret.as_bytes(),
        &record.otp,
        login_token,
    )
    .ok();
    let matches = actual
        .as_deref()
        .is_some_and(|actual| constant_time_equal(actual.as_bytes(), supplied.as_bytes()));

    // Compare-and-delete/increment is atomic so concurrent verification cannot replay an OTP.
    let script = redis::Script::new(
        r#"
        local current = redis.call('GET', KEYS[1])
        if not current or current ~= ARGV[1] then return 0 end
        if ARGV[2] == '1' then redis.call('DEL', KEYS[1]); return 1 end
        local data = cjson.decode(current)
        data.failed_attempts = (data.failed_attempts or 0) + 1
        if data.failed_attempts >= tonumber(ARGV[3]) then redis.call('DEL', KEYS[1])
        else redis.call('SET', KEYS[1], cjson.encode(data), 'KEEPTTL') end
        return -1
    "#,
    );
    let result: i32 = script
        .key(key)
        .arg(raw)
        .arg(if matches { "1" } else { "0" })
        .arg(state.0.config.otp_max_attempts)
        .invoke_async(&mut redis)
        .await
        .map_err(ApiError::from)?;
    match result {
        1 => Ok(()),
        0 => Err(ApiError::bad_request(
            "OTP was already consumed; request a new code",
        )),
        _ => Err(ApiError::bad_request("Invalid OTP")),
    }
}

fn otp_key(identifier: &str) -> String {
    format!("{OTP_PREFIX}{identifier}")
}

fn derive_otp_key(secret: &[u8], login_token: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(secret);
    hash.update(login_token.as_bytes());
    hash.finalize().into()
}

fn encrypt_otp(secret: &[u8], value: &str, login_token: &str) -> Result<String, ApiError> {
    let cipher = Aes256Gcm::new_from_slice(&derive_otp_key(secret, login_token))
        .map_err(|_| ApiError::internal())?;
    let nonce_bytes: [u8; 12] = rand::random();
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&nonce_bytes), value.as_bytes())
        .map_err(|_| ApiError::internal())?;
    let tag_at = ciphertext.len().saturating_sub(16);
    Ok(format!(
        "{}:{}:{}",
        STANDARD.encode(nonce_bytes),
        STANDARD.encode(&ciphertext[tag_at..]),
        STANDARD.encode(&ciphertext[..tag_at])
    ))
}

fn decrypt_otp(secret: &[u8], value: &str, login_token: &str) -> Result<String, ApiError> {
    let mut pieces = value.splitn(3, ':');
    let nonce = STANDARD
        .decode(pieces.next().ok_or_else(ApiError::internal)?)
        .map_err(|_| ApiError::internal())?;
    let tag = STANDARD
        .decode(pieces.next().ok_or_else(ApiError::internal)?)
        .map_err(|_| ApiError::internal())?;
    let ciphertext = STANDARD
        .decode(pieces.next().ok_or_else(ApiError::internal)?)
        .map_err(|_| ApiError::internal())?;
    if nonce.len() != 12 || tag.len() != 16 {
        return Err(ApiError::internal());
    }
    let mut packed = ciphertext;
    packed.extend_from_slice(&tag);
    let cipher = Aes256Gcm::new_from_slice(&derive_otp_key(secret, login_token))
        .map_err(|_| ApiError::internal())?;
    let plaintext = cipher
        .decrypt(Nonce::from_slice(&nonce), packed.as_ref())
        .map_err(|_| ApiError::internal())?;
    String::from_utf8(plaintext).map_err(|_| ApiError::internal())
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |diff, (a, b)| diff | (a ^ b))
        == 0
}

pub async fn send_otp(state: AppState, to: String, otp: String) {
    if state.0.config.skip_otp_send {
        tracing::info!(phone = %mask_phone(&to), "development mode: otp sms skipped");
        return;
    }
    let Some(endpoint) = state.0.config.otp_gateway_url.as_deref() else {
        tracing::error!("OTP_GATEWAY_URL is not configured");
        return;
    };
    let result = state
        .0
        .http
        .get(endpoint)
        .query(&[
            ("from", "VAYUREADER"),
            ("to", &to),
            (
                "text",
                &format!(
                    "Your VayuReader OTP: {otp}. Valid for {} minutes.",
                    state.0.config.otp_expiry_seconds / 60
                ),
            ),
        ])
        .send()
        .await;
    match result {
        Ok(response) if response.status().is_success() => {
            tracing::info!(phone = %mask_phone(&to), "otp delivered")
        }
        Ok(response) => {
            tracing::error!(status = %response.status(), phone = %mask_phone(&to), "otp gateway rejected message")
        }
        Err(error) => {
            tracing::error!(%error, phone = %mask_phone(&to), "otp gateway request failed")
        }
    }
}

fn mask_phone(phone: &str) -> String {
    let last: String = phone
        .chars()
        .rev()
        .take(3)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("***{last}")
}

#[cfg(test)]
mod tests {
    use super::{constant_time_equal, decrypt_otp, encrypt_otp};

    #[test]
    fn compares_codes_without_length_or_content_shortcuts() {
        assert!(constant_time_equal(b"123456", b"123456"));
        assert!(!constant_time_equal(b"123456", b"123457"));
        assert!(!constant_time_equal(b"123456", b"12345"));
    }

    #[test]
    fn encrypted_otp_roundtrips_only_with_the_original_login_token() {
        let secret = b"application secret used for tests";
        let encrypted = encrypt_otp(secret, "042719", "login-token").unwrap();
        assert_eq!(
            decrypt_otp(secret, &encrypted, "login-token").unwrap(),
            "042719"
        );
        assert!(decrypt_otp(secret, &encrypted, "different-login-token").is_err());
    }

    #[test]
    fn rejects_malformed_or_tampered_otp_ciphertext() {
        let secret = b"application secret used for tests";
        for malformed in ["", "only:two", "%%%:YWJj:ZGVm", "YWJj:YWJj:ZGVm"] {
            assert!(
                decrypt_otp(secret, malformed, "login-token").is_err(),
                "{malformed}"
            );
        }
        let mut encrypted = encrypt_otp(secret, "123456", "login-token").unwrap();
        let replacement = if encrypted.ends_with('A') { 'B' } else { 'A' };
        encrypted.pop();
        encrypted.push(replacement);
        assert!(decrypt_otp(secret, &encrypted, "login-token").is_err());
    }
}
