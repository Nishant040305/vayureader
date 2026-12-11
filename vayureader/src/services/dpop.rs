use crate::{error::ApiError, state::AppState};
use axum::http::{HeaderMap, Method, Uri};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::{
    EncodedPoint, FieldBytes,
    ecdsa::{Signature, VerifyingKey, signature::Verifier},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PublicJwk {
    pub kty: String,
    pub crv: String,
    pub x: String,
    pub y: String,
}

#[derive(Deserialize)]
struct ProofHeader {
    typ: String,
    alg: String,
    jwk: PublicJwk,
}

#[derive(Deserialize)]
struct ProofClaims {
    htm: String,
    htu: String,
    iat: i64,
    jti: String,
    ath: String,
}

pub fn validate_public_jwk(jwk: &PublicJwk) -> Result<String, ApiError> {
    public_key(jwk).map_err(|_| {
        ApiError::bad_request("dpopPublicKey must be a valid EC P-256 public JWK with x and y")
    })?;
    let thumbprint = jwk_thumbprint(jwk)?;
    Ok(thumbprint)
}

pub fn jwk_thumbprint(jwk: &PublicJwk) -> Result<String, ApiError> {
    // JSON serialization escapes string contents; serde_json's map ordering gives the
    // required lexicographic member order for the RFC 7638 thumbprint input.
    let canonical = serde_json::json!({
        "crv": jwk.crv,
        "kty": jwk.kty,
        "x": jwk.x,
        "y": jwk.y,
    })
    .to_string();
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(canonical.as_bytes())))
}

fn public_key(jwk: &PublicJwk) -> Result<VerifyingKey, ApiError> {
    if jwk.kty != "EC" || jwk.crv != "P-256" {
        return Err(ApiError::unauthorized("Invalid DPoP JWK"));
    }
    let x = URL_SAFE_NO_PAD
        .decode(&jwk.x)
        .map_err(|_| ApiError::unauthorized("Invalid DPoP JWK"))?;
    let y = URL_SAFE_NO_PAD
        .decode(&jwk.y)
        .map_err(|_| ApiError::unauthorized("Invalid DPoP JWK"))?;
    if x.len() != 32 || y.len() != 32 {
        return Err(ApiError::unauthorized("Invalid DPoP JWK coordinates"));
    }
    let point = EncodedPoint::from_affine_coordinates(
        FieldBytes::from_slice(&x),
        FieldBytes::from_slice(&y),
        false,
    );
    VerifyingKey::from_encoded_point(&point)
        .map_err(|_| ApiError::unauthorized("Invalid DPoP public key"))
}

pub async fn verify_request(
    state: &AppState,
    claims: &crate::services::auth::Claims,
    access_token: &str,
    headers: &HeaderMap,
    method: &Method,
    uri: &Uri,
) -> Result<(), ApiError> {
    if !state.0.config.dpop_enabled {
        return Ok(());
    }
    let expected = claims
        .cnf
        .as_ref()
        .map(|cnf| cnf.jkt.as_str())
        .ok_or_else(|| ApiError::unauthorized("Token is not bound to a DPoP key"))?;
    let proof = headers
        .get("dpop")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
        .or_else(|| {
            if !state.0.config.dpop_query_fallback
                || !(uri.path().starts_with("/api/events")
                    || uri.path().starts_with("/api/pdfs/file/"))
            {
                return None;
            }
            let mut query = HashMap::<String, String>::new();
            if let Some(value) = uri.query() {
                for (key, value) in url::form_urlencoded::parse(value.as_bytes()) {
                    query.insert(key.into_owned(), value.into_owned());
                }
            }
            query.remove("dpop")
        })
        .ok_or_else(|| ApiError::unauthorized("Missing DPoP proof"))?;
    let (header_part, payload_part, signature_part) = split_jwt(&proof)?;
    let proof_header: ProofHeader = decode_json(header_part)?;
    if proof_header.typ != "dpop+jwt" || proof_header.alg != "ES256" {
        return Err(ApiError::unauthorized("Invalid DPoP proof header"));
    }
    let thumbprint = validate_public_jwk(&proof_header.jwk)?;
    if thumbprint != expected {
        return Err(ApiError::unauthorized("DPoP key mismatch"));
    }

    verify_signature(header_part, payload_part, signature_part, &proof_header.jwk)?;

    let payload: ProofClaims = decode_json(payload_part)?;
    let expected_htu = safe_htu(uri);
    if !payload.htm.eq_ignore_ascii_case(method.as_str()) || payload.htu != expected_htu {
        return Err(ApiError::unauthorized("DPoP method or URL mismatch"));
    }
    if (chrono::Utc::now().timestamp() - payload.iat).abs() > state.0.config.dpop_clock_skew_seconds
    {
        return Err(ApiError::unauthorized(
            "DPoP proof timestamp outside the accepted window",
        ));
    }
    if !valid_jti(&payload.jti) {
        return Err(ApiError::unauthorized("Invalid DPoP proof id"));
    }
    if payload.ath != URL_SAFE_NO_PAD.encode(Sha256::digest(access_token.as_bytes())) {
        return Err(ApiError::unauthorized("DPoP token hash mismatch"));
    }
    let replay_key = replay_key(&thumbprint, &payload.jti);
    let mut redis = state.0.redis.clone();
    let inserted: Option<String> = redis::cmd("SET")
        .arg(replay_key)
        .arg("1")
        .arg("EX")
        .arg(state.0.config.dpop_ttl_seconds)
        .arg("NX")
        .query_async(&mut redis)
        .await
        .map_err(ApiError::from)?;
    if inserted.is_none() {
        return Err(ApiError::unauthorized("DPoP proof replay detected"));
    }
    Ok(())
}

fn valid_jti(jti: &str) -> bool {
    (12..=200).contains(&jti.len())
        && jti
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._~-".contains(&byte))
}

fn replay_key(thumbprint: &str, jti: &str) -> String {
    format!("dpop:jti:{thumbprint}:{jti}")
}

fn verify_signature(
    header: &str,
    payload: &str,
    signature: &str,
    jwk: &PublicJwk,
) -> Result<(), ApiError> {
    let verifying_key = public_key(jwk)?;
    let signature = Signature::from_slice(
        &URL_SAFE_NO_PAD
            .decode(signature)
            .map_err(|_| ApiError::unauthorized("Malformed DPoP signature"))?,
    )
    .map_err(|_| ApiError::unauthorized("Malformed DPoP signature"))?;
    let signing_input = format!("{header}.{payload}");
    verifying_key
        .verify(signing_input.as_bytes(), &signature)
        .map_err(|_| ApiError::unauthorized("Invalid DPoP signature"))
}

fn split_jwt(token: &str) -> Result<(&str, &str, &str), ApiError> {
    let mut parts = token.split('.');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(header), Some(payload), Some(signature), None) => Ok((header, payload, signature)),
        _ => Err(ApiError::unauthorized("Malformed DPoP proof")),
    }
}

fn decode_json<T: for<'de> Deserialize<'de>>(part: &str) -> Result<T, ApiError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(part)
        .map_err(|_| ApiError::unauthorized("Malformed DPoP proof"))?;
    serde_json::from_slice(&bytes).map_err(|_| ApiError::unauthorized("Malformed DPoP proof"))
}

fn safe_htu(uri: &Uri) -> String {
    let mut url = url::Url::parse(&format!(
        "http://localhost{}",
        uri.path_and_query().map(|v| v.as_str()).unwrap_or("/")
    ))
    .unwrap_or_else(|_| url::Url::parse("http://localhost/").expect("constant url is valid"));
    let pairs: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(key, _)| key != "dpop")
        .map(|(key, value)| (key.into_owned(), value.into_owned()))
        .collect();
    url.set_query(None);
    if !pairs.is_empty() {
        url.query_pairs_mut().extend_pairs(pairs);
    }
    match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        PublicJwk, jwk_thumbprint, replay_key, safe_htu, valid_jti, validate_public_jwk,
        verify_signature,
    };
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use p256::{
        SecretKey,
        ecdsa::{SigningKey, signature::Signer},
        elliptic_curve::sec1::ToEncodedPoint,
    };

    fn valid_jwk() -> PublicJwk {
        let key = SecretKey::from_slice(&[7_u8; 32]).unwrap();
        let point = key.public_key().to_encoded_point(false);
        PublicJwk {
            kty: "EC".into(),
            crv: "P-256".into(),
            x: URL_SAFE_NO_PAD.encode(point.x().unwrap()),
            y: URL_SAFE_NO_PAD.encode(point.y().unwrap()),
        }
    }

    #[test]
    fn htu_omits_proof_query_param() {
        let uri = "/api/events?foo=bar&dpop=secret".parse().unwrap();
        assert_eq!(safe_htu(&uri), "/api/events?foo=bar");
    }
    #[test]
    fn thumbprint_is_stable_for_ec_jwk() {
        let jwk = valid_jwk();
        assert_eq!(jwk_thumbprint(&jwk).unwrap(), jwk_thumbprint(&jwk).unwrap());
        assert_eq!(
            validate_public_jwk(&jwk).unwrap(),
            jwk_thumbprint(&jwk).unwrap()
        );
    }

    #[test]
    fn rejects_invalid_key_coordinates_and_json_injection_is_escaped() {
        let mut jwk = valid_jwk();
        jwk.x = "not-a-coordinate".into();
        assert!(validate_public_jwk(&jwk).is_err());
        let injected = PublicJwk {
            x: "\",\"admin\":true".into(),
            ..valid_jwk()
        };
        assert_ne!(
            jwk_thumbprint(&injected).unwrap(),
            jwk_thumbprint(&valid_jwk()).unwrap()
        );
    }

    #[test]
    fn proof_ids_require_safe_characters_and_length() {
        assert!(valid_jti("valid-proof-id_123"));
        assert!(!valid_jti("short"));
        assert!(!valid_jti("invalid proof id"));
        assert!(!valid_jti(&"x".repeat(201)));
    }

    #[test]
    fn replay_identity_is_scoped_to_key_and_proof_id() {
        assert_eq!(
            replay_key("key-a", "proof-1234567890"),
            "dpop:jti:key-a:proof-1234567890"
        );
        assert_ne!(
            replay_key("key-a", "proof-1234567890"),
            replay_key("key-b", "proof-1234567890")
        );
        assert_ne!(
            replay_key("key-a", "proof-1234567890"),
            replay_key("key-a", "proof-0987654321")
        );
    }

    #[test]
    fn verifies_es256_proof_signature_and_rejects_modified_input() {
        let signing_key = SigningKey::from_slice(&[7_u8; 32]).unwrap();
        let jwk = valid_jwk();
        let header = URL_SAFE_NO_PAD.encode(r#"{"typ":"dpop+jwt","alg":"ES256"}"#);
        let payload = URL_SAFE_NO_PAD.encode(r#"{"htm":"GET"}"#);
        let signature: p256::ecdsa::Signature =
            signing_key.sign(format!("{header}.{payload}").as_bytes());
        let encoded_signature = URL_SAFE_NO_PAD.encode(signature.to_bytes());
        assert!(verify_signature(&header, &payload, &encoded_signature, &jwk).is_ok());
        assert!(verify_signature(&header, "modified", &encoded_signature, &jwk).is_err());
    }
}
