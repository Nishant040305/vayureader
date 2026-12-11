#![forbid(unsafe_code)]

use vayureader_backend::config;
pub use vayureader_backend::{error, services, state};
#[path = "vayu-admin/cli.rs"]
mod vayu_admin;

use std::{io, sync::Arc};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let args = std::env::args().skip(1);
    match vayu_admin::parse_args(args) {
        Ok(vayu_admin::CliCommand::Help) => {
            println!("{}", vayu_admin::USAGE);
            return;
        }
        Ok(vayu_admin::CliCommand::Version) => {
            println!("vayu-admin {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        Err(message) => {
            eprintln!("{message}\n\n{}", vayu_admin::USAGE);
            std::process::exit(2);
        }
        Ok(command) => {
            if let Err(error) = run(command).await {
                eprintln!("Admin CLI failed: {error}");
                std::process::exit(1);
            }
        }
    }
}

async fn run(command: vayu_admin::CliCommand) -> Result<(), Box<dyn std::error::Error>> {
    let config = Arc::new(config::Config::from_env().map_err(io::Error::other)?);
    let state = state::AppState::connect(config).await?;
    println!("VayuReader Rust Administrator CLI\n");

    let outcome = async {
        let admin = vayu_admin::login(&state).await?;
        vayu_admin::run_cli(&state, &admin, command).await
    }
    .await;

    vayu_admin::graceful_shutdown(state).await;
    outcome
}
