use std::process::ExitCode;

use clap::Parser;
use tracing::error;
use tracing_subscriber::EnvFilter;

use lanrelay_relay::{Config, run};

#[tokio::main(flavor = "multi_thread")]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
    let config = Config::parse();
    match run(config).await {
        Ok(handle) => {
            handle.wait().await;
            ExitCode::SUCCESS
        }
        Err(e) => {
            error!(error = %e, "failed to start relay");
            ExitCode::FAILURE
        }
    }
}
