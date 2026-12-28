use std::io::IsTerminal;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{Context, Result};
use chrono::Utc;
use tracing::{error, info};
use tracing_subscriber::EnvFilter;

use discord_notifier::config::{Config, USER_AGENT};
use discord_notifier::scheduler::{self, PollResult};

#[tokio::main]
async fn main() -> ExitCode {
    init_tracing();

    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            error!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .with_ansi(std::io::stdout().is_terminal())
        .init();
}

async fn run() -> Result<()> {
    let config = Config::from_env_and_args()?;

    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(30))
        .build()
        .context("Failed to initialize HTTP client")?;

    if config.run_once {
        let today = scheduler::to_stockholm(Utc::now()).date_naive();
        let tomorrow = today.succ_opt().expect("date overflow");
        info!(
            "Running once for tomorrow's prices: {} ({})",
            tomorrow.format("%Y-%m-%d"),
            config.price_class
        );
        match scheduler::poll_and_notify(&client, &config, tomorrow).await? {
            PollResult::Completed => Ok(()),
            PollResult::NotReady => {
                anyhow::bail!(
                    "Prices for {} ({}) are not published yet (HTTP 404)",
                    tomorrow.format("%Y-%m-%d"),
                    config.price_class
                )
            }
        }
    } else {
        scheduler::run_daemon(&client, &config).await
    }
}
