#![forbid(unsafe_code)]

use std::{io, sync::Arc};
use tokio::runtime::Builder;
use tracing_subscriber::EnvFilter;
use vayureader_backend::{app, config};

fn main() -> io::Result<()> {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .json()
        .init();

    let config = Arc::new(config::Config::from_env().map_err(io::Error::other)?);
    let workers = config.worker_threads;
    Builder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("vayu-api")
        .enable_all()
        .build()?
        .block_on(app::run(config))
}
