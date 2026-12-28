use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{Context, Result, bail};

pub const DEFAULT_API_BASE_URL: &str = "https://www.elprisetjustnu.se/api/v1/prices";
pub const DEFAULT_POLL_START_HOUR: u32 = 12;
pub const DEFAULT_POLL_INTERVAL_MINUTES: u64 = 15;
pub const USER_AGENT: &str = "discord-notifier/1.0";

/// Swedish electricity bidding zone (elområde).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceClass {
    SE1,
    SE2,
    SE3,
    SE4,
}

impl PriceClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SE1 => "SE1",
            Self::SE2 => "SE2",
            Self::SE3 => "SE3",
            Self::SE4 => "SE4",
        }
    }
}

impl fmt::Display for PriceClass {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PriceClass {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value.trim().to_ascii_uppercase().as_str() {
            "SE1" => Ok(Self::SE1),
            "SE2" => Ok(Self::SE2),
            "SE3" => Ok(Self::SE3),
            "SE4" => Ok(Self::SE4),
            _ => bail!("PRISKLASS must be one of SE1, SE2, SE3, or SE4"),
        }
    }
}

/// Runtime configuration loaded from environment variables and CLI arguments.
#[derive(Debug, Clone)]
pub struct Config {
    pub webhook_url: String,
    pub price_class: PriceClass,
    pub api_base_url: String,
    pub poll_start_hour: u32,
    pub poll_interval_minutes: u64,
    pub state_file: Option<PathBuf>,
    pub run_once: bool,
}

impl Config {
    pub fn from_env_and_args() -> Result<Self> {
        let args: Vec<String> = std::env::args().skip(1).collect();
        Self::parse_from(|key| std::env::var(key).ok(), &args)
    }

    pub fn parse_from<F>(get_env: F, args: &[String]) -> Result<Self>
    where
        F: Fn(&str) -> Option<String>,
    {
        let webhook_url = require_env(&get_env, "DISCORD_WEBHOOK_URL")?;
        let price_class_raw = require_env(&get_env, "PRISKLASS")?;
        let price_class = PriceClass::from_str(&price_class_raw)?;

        let api_base_url = optional_env(&get_env, "API_BASE_URL")
            .unwrap_or_else(|| DEFAULT_API_BASE_URL.to_string());

        let poll_start_hour = match optional_env(&get_env, "POLL_START_HOUR") {
            Some(raw) => {
                let hour: u32 = raw
                    .parse()
                    .with_context(|| format!("Invalid POLL_START_HOUR value: {raw}"))?;
                if hour > 23 {
                    bail!("POLL_START_HOUR must be between 0 and 23");
                }
                hour
            }
            None => DEFAULT_POLL_START_HOUR,
        };

        let poll_interval_minutes = match optional_env(&get_env, "POLL_INTERVAL_MINUTES") {
            Some(raw) => {
                let minutes: u64 = raw
                    .parse()
                    .with_context(|| format!("Invalid POLL_INTERVAL_MINUTES value: {raw}"))?;
                if minutes == 0 {
                    bail!("POLL_INTERVAL_MINUTES must be at least 1");
                }
                minutes
            }
            None => DEFAULT_POLL_INTERVAL_MINUTES,
        };

        let state_file = optional_env(&get_env, "STATE_FILE").map(PathBuf::from);

        let run_once_env = optional_env(&get_env, "RUN_ONCE")
            .map(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
            .unwrap_or(false);
        let run_once_arg = args.iter().any(|arg| arg == "--once");

        Ok(Self {
            webhook_url,
            price_class,
            api_base_url,
            poll_start_hour,
            poll_interval_minutes,
            state_file,
            run_once: run_once_env || run_once_arg,
        })
    }
}

fn require_env<F>(get_env: &F, name: &str) -> Result<String>
where
    F: Fn(&str) -> Option<String>,
{
    optional_env(get_env, name)
        .with_context(|| format!("Missing required environment variable: {name}"))
}

fn optional_env<F>(get_env: &F, name: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    get_env(name).and_then(|value| {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn map_env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    #[test]
    fn parses_valid_config_with_defaults() {
        let env = map_env(&[
            (
                "DISCORD_WEBHOOK_URL",
                "  https://discord.com/api/webhooks/1/abc  ",
            ),
            ("PRISKLASS", "se3"),
        ]);
        let config = Config::parse_from(env, &[]).unwrap();
        assert_eq!(config.webhook_url, "https://discord.com/api/webhooks/1/abc");
        assert_eq!(config.price_class, PriceClass::SE3);
        assert_eq!(config.api_base_url, DEFAULT_API_BASE_URL);
        assert_eq!(config.poll_start_hour, 12);
        assert_eq!(config.poll_interval_minutes, 15);
        assert!(config.state_file.is_none());
        assert!(!config.run_once);
    }

    #[test]
    fn rejects_invalid_price_class() {
        let env = map_env(&[
            (
                "DISCORD_WEBHOOK_URL",
                "https://discord.com/api/webhooks/1/abc",
            ),
            ("PRISKLASS", "SE5"),
        ]);
        let err = Config::parse_from(env, &[]).unwrap_err();
        assert!(err.to_string().contains("PRISKLASS must be one of"));
    }

    #[test]
    fn requires_webhook_url() {
        let env = map_env(&[("PRISKLASS", "SE1")]);
        let err = Config::parse_from(env, &[]).unwrap_err();
        assert!(err.to_string().contains("DISCORD_WEBHOOK_URL"));
    }

    #[test]
    fn parses_once_flag_and_optional_settings() {
        let env = map_env(&[
            (
                "DISCORD_WEBHOOK_URL",
                "https://discord.com/api/webhooks/1/abc",
            ),
            ("PRISKLASS", "SE4"),
            ("POLL_START_HOUR", "13"),
            ("POLL_INTERVAL_MINUTES", "10"),
            ("STATE_FILE", "/data/state"),
        ]);
        let args = vec!["--once".to_string()];
        let config = Config::parse_from(env, &args).unwrap();
        assert_eq!(config.poll_start_hour, 13);
        assert_eq!(config.poll_interval_minutes, 10);
        assert_eq!(config.state_file, Some(PathBuf::from("/data/state")));
        assert!(config.run_once);
    }
}
