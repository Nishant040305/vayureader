use crate::state::AppState;
use axum::{
    body::Body,
    extract::State,
    http::{HeaderValue, Request, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::net::{IpAddr, SocketAddr};

pub async fn apply(State(state): State<AppState>, request: Request<Body>, next: Next) -> Response {
    let path = request.uri().path();
    if path == "/health"
        || path == "/ready"
        || path.starts_with("/api/events")
        || path.starts_with("/internal/jobs/")
    {
        return next.run(request).await;
    }
    let method = request.method().as_str();
    let (policy, limit, window) = policy(&state, path, method);
    let peer = request
        .extensions()
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    let forwarded = request
        .headers()
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok());
    let ip = resolve_client_ip(state.0.config.trust_proxy_headers, forwarded, peer);
    let key = format!("rate:{policy}:{ip}");
    let mut redis = state.0.redis.clone();
    let count:Result<i64,_>=redis::Script::new("local count=redis.call('INCR',KEYS[1]); if count==1 then redis.call('EXPIRE',KEYS[1],ARGV[1]) end; return count")
        .key(key.clone()).arg(window).invoke_async(&mut redis).await;
    let count = match count {
        Ok(value) => value,
        Err(error) => {
            tracing::error!(%error, "rate-limit backend unavailable; rejecting request");
            let mut response = (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({
                    "success": false,
                    "message": "Request protection is temporarily unavailable",
                    "errorCode": "RATE_LIMIT_UNAVAILABLE"
                })),
            )
                .into_response();
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
            return response;
        }
    };
    if count as u64 > limit {
        let ttl: i64 = redis::cmd("TTL")
            .arg(key)
            .query_async(&mut redis)
            .await
            .unwrap_or(window as i64);
        let mut response=(StatusCode::TOO_MANY_REQUESTS,axum::Json(json!({"success":false,"message":"Too many requests","errorCode":"RATE_LIMIT_EXCEEDED"}))).into_response();
        if let Ok(value) = ttl.max(1).to_string().parse() {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
        if let Ok(value) = limit.to_string().parse() {
            response.headers_mut().insert("ratelimit-limit", value);
        }
        return response;
    }
    let mut response = next.run(request).await;
    if let Ok(value) = limit.to_string().parse() {
        response.headers_mut().insert("ratelimit-limit", value);
    }
    if let Ok(value) = (limit.saturating_sub(count as u64)).to_string().parse() {
        response.headers_mut().insert("ratelimit-remaining", value);
    }
    response
}

fn resolve_client_ip(
    trust_proxy_headers: bool,
    forwarded_for: Option<&str>,
    peer: Option<IpAddr>,
) -> String {
    let forwarded = trust_proxy_headers
        .then_some(forwarded_for)
        .flatten()
        // The preview Nginx overwrites this with one address. Reject chains
        // rather than guessing which intermediary is trusted.
        .and_then(|value| value.trim().parse::<IpAddr>().ok());
    forwarded
        .or(peer)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "unknown".to_owned())
}

fn policy(state: &AppState, path: &str, method: &str) -> (&'static str, u64, u64) {
    policy_for(
        path,
        method,
        state.0.config.otp_rate_limit_max,
        state.0.config.rate_limit_max,
        state.0.config.rate_window_seconds,
    )
}

fn policy_for(
    path: &str,
    method: &str,
    otp_limit: u64,
    default_limit: u64,
    default_window: u64,
) -> (&'static str, u64, u64) {
    if method == "POST" && (path.ends_with("/login/request-otp")) {
        return ("auth-otp", otp_limit, 900);
    }
    if method == "POST" && path.ends_with("/login/verify-otp") {
        return ("auth-login", 5, 60);
    }
    if method == "GET"
        && (path == "/api/dictionary/search"
            || path.starts_with("/api/dictionary/search/")
            || path == "/api/abbreviations")
    {
        return ("search", 60, 60);
    }
    if method == "POST" && path == "/api/pdfs/upload" {
        return ("pdf-upload", 10, 3600);
    }
    ("default", default_limit, default_window)
}

#[cfg(test)]
mod tests {
    use super::{policy_for, resolve_client_ip};
    use std::net::IpAddr;

    #[test]
    fn forwarded_addresses_are_used_only_when_explicitly_trusted_and_valid() {
        let peer = Some("172.20.0.3".parse::<IpAddr>().unwrap());
        assert_eq!(
            resolve_client_ip(false, Some("203.0.113.8"), peer),
            "172.20.0.3"
        );
        assert_eq!(
            resolve_client_ip(true, Some("203.0.113.8"), peer),
            "203.0.113.8"
        );
        assert_eq!(
            resolve_client_ip(true, Some("203.0.113.8, 172.20.0.4"), peer),
            "172.20.0.3"
        );
    }

    #[test]
    fn assigns_special_limits_only_to_the_expected_method_and_paths() {
        assert_eq!(
            policy_for("/api/auth/login/request-otp", "POST", 4, 80, 30),
            ("auth-otp", 4, 900)
        );
        assert_eq!(
            policy_for("/api/auth/login/verify-otp", "POST", 4, 80, 30),
            ("auth-login", 5, 60)
        );
        assert_eq!(
            policy_for("/api/dictionary/search", "GET", 4, 80, 30),
            ("search", 60, 60)
        );
        assert_eq!(
            policy_for("/api/pdfs/upload", "POST", 4, 80, 30),
            ("pdf-upload", 10, 3600)
        );
        assert_eq!(
            policy_for("/api/pdfs/upload", "GET", 4, 80, 30),
            ("default", 80, 30)
        );
    }
}
