use std::{env, net::SocketAddr, path::PathBuf};

#[derive(Clone)]
pub struct Config {
    pub database_url: String,
    pub redis_url: String,
    pub jwt_secret: String,
    pub bind: SocketAddr,
    pub worker_threads: usize,
    pub db_max_connections: u32,
    pub db_min_connections: u32,
    pub clickhouse_url: String,
    pub clickhouse_database: String,
    pub clickhouse_user: String,
    pub clickhouse_password: String,
    pub rate_window_seconds: u64,
    pub rate_limit_max: u64,
    pub otp_rate_limit_max: u64,
    pub upload_dir: PathBuf,
    pub max_upload_bytes: usize,
    pub queue_max_attempts: u32,
    pub queue_retry_delay_ms: u64,
    pub bullmq_worker_concurrency: usize,
    pub allowed_origins: Vec<String>,
    pub trust_proxy_headers: bool,
    pub environment: String,
    pub testing: bool,
    pub security_bypass: bool,
    pub dpop_enabled: bool,
    pub dpop_query_fallback: bool,
    pub dpop_ttl_seconds: u64,
    pub dpop_clock_skew_seconds: i64,
    pub otp_expiry_seconds: u64,
    pub otp_max_attempts: u32,
    pub skip_otp_send: bool,
    pub otp_gateway_url: Option<String>,
    pub file_url_secret: Option<String>,
    pub file_url_ttl_seconds: u64,
    pub jwt_expiry_days: i64,
    pub jwt_lifetime_days: i64,
}

impl Config {
    pub fn from_env() -> Result<Self, String> {
        let environment = env::var("NODE_ENV")
            .unwrap_or_else(|_| "development".into())
            .trim()
            .to_ascii_lowercase();
        let security_bypass = bool_env("SECURITY_BYPASS", false)?;
        let testing = bool_env("TESTING", false)? && environment != "production";
        let dpop_enabled = bool_env("DPOP_ENABLED", true)? && !security_bypass;
        let dpop_query_fallback = bool_env("DPOP_ALLOW_QUERY_PROOF", true)?;
        let skip_otp_send = bool_env("SKIP_OTP_SEND", false)?;
        if security_bypass && environment == "production" {
            return Err("SECURITY_BYPASS is forbidden in production".into());
        }

        let jwt_secret = env::var("JWT_SECRET").map_err(|_| "JWT_SECRET is required")?;
        if jwt_secret.len() < 32 {
            return Err("JWT_SECRET must contain at least 32 bytes".into());
        }
        let port = value_env("PORT", 3000_u16)?;
        let host = env::var("HOST").unwrap_or_else(|_| "0.0.0.0".into());
        let bind: SocketAddr = format!("{host}:{port}")
            .parse()
            .map_err(|_| "HOST/PORT must be a valid socket address")?;
        let max_upload_mb = value_env("MAX_UPLOAD_SIZE_MB", 100_u64)?.clamp(1, 512);
        let db_max_connections = value_env("PG_MAX_POOL_SIZE", 50_u32)?.clamp(5, 100);
        let db_min_connections = value_env("PG_MIN_POOL_SIZE", 5_u32)?.clamp(1, db_max_connections);
        Ok(Self {
            database_url: env::var("POSTGRES_URI")
                .or_else(|_| env::var("DATABASE_URL"))
                .map_err(|_| "POSTGRES_URI (or DATABASE_URL) is required")?,
            redis_url: env::var("REDIS_URL").unwrap_or_else(|_| "redis://127.0.0.1:6379".into()),
            jwt_secret,
            bind,
            worker_threads: bounded_worker_count(value_env("RUST_WORKER_THREADS", num_cpus())?),
            db_max_connections,
            db_min_connections,
            clickhouse_url: env::var("CLICKHOUSE_URL")
                .unwrap_or_else(|_| "http://localhost:8123".into()),
            clickhouse_database: env::var("CLICKHOUSE_DATABASE")
                .unwrap_or_else(|_| "vayureader_logs".into()),
            clickhouse_user: env::var("CLICKHOUSE_USER").unwrap_or_else(|_| "default".into()),
            clickhouse_password: env::var("CLICKHOUSE_PASSWORD").unwrap_or_default(),
            rate_window_seconds: value_env("RATE_LIMIT_WINDOW_MS", 900_000_u64)?
                .clamp(1_000, 86_400_000)
                / 1_000,
            rate_limit_max: value_env("RATE_LIMIT_MAX_REQUESTS", 500_u64)?.clamp(10, 10_000),
            otp_rate_limit_max: value_env("OTP_RATE_LIMIT_MAX", 5_u64)?.clamp(1, 50),
            upload_dir: env::var_os("UPLOAD_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("uploads")),
            max_upload_bytes: (max_upload_mb * 1024 * 1024) as usize,
            queue_max_attempts: value_env("QUEUE_MAX_ATTEMPTS", 5_u32)?.clamp(1, 100),
            queue_retry_delay_ms: value_env("QUEUE_RETRY_DELAY_MS", 30_000_u64)?
                .clamp(1_000, 3_600_000),
            bullmq_worker_concurrency: value_env("BULLMQ_WORKER_CONCURRENCY", 16_usize)?
                .clamp(1, 128),
            allowed_origins: env::var("ALLOWED_ORIGINS")
                .unwrap_or_default()
                .split(',')
                .map(str::trim)
                .filter(|origin| !origin.is_empty())
                .map(str::to_owned)
                .collect(),
            trust_proxy_headers: bool_env("TRUST_PROXY_HEADERS", false)?,
            environment,
            testing,
            security_bypass,
            dpop_enabled,
            dpop_query_fallback,
            dpop_ttl_seconds: value_env("DPOP_PROOF_TTL_SECONDS", 120_u64)?.clamp(10, 600),
            dpop_clock_skew_seconds: value_env("DPOP_MAX_IAT_SKEW_SECONDS", 90_i64)?.clamp(5, 300),
            otp_expiry_seconds: value_env("OTP_EXPIRY_MINUTES", 5_u64)?.clamp(1, 30) * 60,
            otp_max_attempts: value_env("OTP_MAX_ATTEMPTS", 5_u32)?.clamp(1, 10),
            skip_otp_send,
            otp_gateway_url: env::var("OTP_GATEWAY_URL").ok(),
            file_url_secret: env::var("FILE_URL_SECRET").ok().filter(|s| s.len() >= 32),
            file_url_ttl_seconds: value_env("FILE_URL_TTL_SECONDS", 60_u64)?.clamp(10, 600),
            jwt_expiry_days: value_env("JWT_EXPIRY_DAYS", 1_i64)?.clamp(1, 30),
            jwt_lifetime_days: value_env("JWT_LIFETIME_DAYS", 36500_i64)?.clamp(1, 36500),
        })
    }

    pub fn is_production(&self) -> bool {
        self.environment == "production"
    }
}

fn bool_env(name: &str, default: bool) -> Result<bool, String> {
    match env::var(name) {
        Ok(value) => parse_bool(&value)
            .ok_or_else(|| format!("{name} must be a boolean (true/false), got {value:?}")),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(_) => Err(format!("{name} must be valid Unicode")),
    }
}

fn parse_bool(value: &str) -> Option<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

fn value_env<T: std::str::FromStr>(name: &str, default: T) -> Result<T, String> {
    match env::var(name) {
        Ok(value) => parse_value(name, &value),
        Err(env::VarError::NotPresent) => Ok(default),
        Err(_) => Err(format!("{name} must be valid Unicode")),
    }
}

fn parse_value<T: std::str::FromStr>(name: &str, value: &str) -> Result<T, String> {
    value
        .parse()
        .map_err(|_| format!("{name} must be a valid number, got {value:?}"))
}

fn num_cpus() -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(2)
        .clamp(2, 32)
}

fn bounded_worker_count(requested: usize) -> usize {
    requested.clamp(2, 32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_count_has_safe_default() {
        assert!(num_cpus() >= 2);
        assert_eq!(bounded_worker_count(1), 2);
        assert_eq!(bounded_worker_count(12), 12);
        assert_eq!(bounded_worker_count(64), 32);
    }

    #[test]
    fn boolean_config_accepts_explicit_values_and_rejects_typos() {
        assert_eq!(parse_bool(" YES "), Some(true));
        assert_eq!(parse_bool("on"), Some(true));
        assert_eq!(parse_bool("FALSE"), Some(false));
        assert_eq!(parse_bool("off"), Some(false));
        assert_eq!(parse_bool("flase"), None);
    }

    #[test]
    fn numeric_config_rejects_typos_instead_of_silently_using_defaults() {
        assert_eq!(parse_value::<u16>("PORT", "8443").unwrap(), 8443);
        assert!(parse_value::<u16>("PORT", "not-a-port").is_err());
    }
}
