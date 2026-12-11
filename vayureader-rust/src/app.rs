use crate::{config::Config, error::ApiError, state::AppState, worker};
use axum::{
    Json, Router,
    extract::State,
    http::{HeaderValue, Method, header},
    middleware::from_fn_with_state,
    routing::get,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tower_http::{cors::CorsLayer, limit::RequestBodyLimitLayer, trace::TraceLayer};

pub async fn run(config: Arc<Config>) -> std::io::Result<()> {
    let address = config.bind;
    let state = AppState::connect(config)
        .await
        .map_err(std::io::Error::other)?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    tokio::spawn(crate::services::events::subscribe(state.clone()));
    let workers = worker::start_workers(state.clone())
        .await
        .map_err(std::io::Error::other)?;
    let app = router(state);
    tracing::info!(%address, "VayuReader Rust API ready; Tokio multi-thread runtime active");
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("shutdown requested");
    })
    .await;
    workers.shutdown().await;
    result
}

fn router(state: AppState) -> Router {
    let allowed_origins: Vec<HeaderValue> = state
        .0
        .config
        .allowed_origins
        .iter()
        .filter_map(|value| HeaderValue::from_str(value).ok())
        .collect();
    let cors = if allowed_origins.is_empty() && !state.0.config.is_production() {
        CorsLayer::new()
            .allow_origin(tower_http::cors::Any)
            .allow_methods(AnyMethods)
            .allow_headers(tower_http::cors::Any)
    } else {
        CorsLayer::new()
            .allow_origin(allowed_origins)
            .allow_methods(AnyMethods)
            .allow_headers(AllowedHeaders)
            .allow_credentials(true)
    };

    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/ready", get(ready))
        .route(
            "/uploads/{*path}",
            get(crate::routes::pdfs::serve_signed_upload),
        )
        .nest("/api/auth", crate::routes::auth::router())
        .nest("/api/admin", crate::routes::admin::router())
        .nest("/api/recovery", crate::routes::recovery::router())
        .nest(
            "/api/admin/recovery",
            crate::routes::admin_recovery::router(),
        )
        .nest("/api/audit", crate::routes::audit::router())
        .nest("/api/user-audit", crate::routes::user_audit::router())
        .nest("/api/dictionary", crate::routes::dictionary::router())
        .nest("/api/abbreviations", crate::routes::abbreviations::router())
        .nest("/api/events", crate::routes::events::router())
        .nest("/api/pdfs", crate::routes::pdfs::router())
        .layer(from_fn_with_state(
            state.clone(),
            crate::middleware::e2ee::apply_e2ee,
        ))
        .layer(from_fn_with_state(
            state.clone(),
            crate::middleware::rate_limit::apply,
        ))
        .with_state(state)
        .layer(RequestBodyLimitLayer::new(100 * 1024 * 1024))
        .layer(cors)
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &axum::http::Request<_>| {
                tracing::debug_span!(
                    "http_request",
                    method = %request.method(),
                    path = %request.uri().path(),
                )
            }),
        )
}

struct AnyMethods;
impl From<AnyMethods> for tower_http::cors::AllowMethods {
    fn from(_: AnyMethods) -> Self {
        tower_http::cors::AllowMethods::list([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
    }
}
struct AllowedHeaders;
impl From<AllowedHeaders> for tower_http::cors::AllowHeaders {
    fn from(_: AllowedHeaders) -> Self {
        tower_http::cors::AllowHeaders::list([
            header::AUTHORIZATION,
            header::CONTENT_TYPE,
            header::ACCEPT,
            header::CACHE_CONTROL,
            header::PRAGMA,
            header::EXPIRES,
            header::HeaderName::from_static("dpop"),
        ])
    }
}

async fn root() -> Json<Value> {
    Json(
        json!({"success":true,"message":"VayuReader Rust Backend API","version":env!("CARGO_PKG_VERSION")}),
    )
}

async fn health() -> Json<Value> {
    Json(
        json!({"success":true,"status":"OK","message":"VayuReader Rust Backend API is running","version":env!("CARGO_PKG_VERSION")}),
    )
}

async fn ready(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    sqlx::query("SELECT 1").execute(&state.0.db).await?;
    Ok(Json(json!({"success":true,"status":"READY"})))
}
