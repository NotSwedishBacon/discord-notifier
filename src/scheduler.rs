use std::path::Path;
use std::time::Duration as StdDuration;

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, NaiveDate, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::Europe::Stockholm;
use chrono_tz::Tz;
use tracing::{error, info, warn};

use crate::api::{self, FetchOutcome};
use crate::chart;
use crate::config::Config;
use crate::discord;
use crate::prices;

const MAX_SLEEP_CHUNK: StdDuration = StdDuration::from_secs(60);

/// Why the scheduler is waiting instead of polling immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitReason {
    BeforeStartHour,
    CompletedForDay,
}

/// Pure scheduling decision for a given point in Swedish local time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleAction {
    /// Poll tomorrow's prices right now for `run_day`.
    PollNow {
        run_day: NaiveDate,
        target_date: NaiveDate,
    },
    /// Sleep until `wake_at` before checking again.
    WaitUntil {
        wake_at: DateTime<Tz>,
        reason: WaitReason,
    },
}

/// Result of a single poll attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollResult {
    /// Prices were fetched and successfully posted to Discord.
    Completed,
    /// Tomorrow's prices are not published on the API yet (HTTP 404).
    NotReady,
}

/// Convert a UTC timestamp to Swedish local time (`Europe/Stockholm`, CET/CEST).
pub fn to_stockholm(utc: DateTime<Utc>) -> DateTime<Tz> {
    utc.with_timezone(&Stockholm)
}

/// Compute `date` at `hour:00:00` in `Europe/Stockholm`.
pub fn stockholm_at_hour(date: NaiveDate, hour: u32) -> DateTime<Tz> {
    let naive = date.and_time(
        NaiveTime::from_hms_opt(hour, 0, 0).expect("validated hour 0..=23 is always a valid time"),
    );
    Stockholm
        .from_local_datetime(&naive)
        .earliest()
        .expect("12:00 / valid local hour in Europe/Stockholm resolves unambiguously")
}

/// Determine whether we should poll tomorrow's prices now or wait until 12:00 CET/CEST.
pub fn next_action(
    now_stockholm: DateTime<Tz>,
    completed_day: Option<NaiveDate>,
    start_hour: u32,
) -> ScheduleAction {
    let today = now_stockholm.date_naive();

    if completed_day == Some(today) {
        let tomorrow = today.succ_opt().expect("date overflow");
        return ScheduleAction::WaitUntil {
            wake_at: stockholm_at_hour(tomorrow, start_hour),
            reason: WaitReason::CompletedForDay,
        };
    }

    if now_stockholm.hour() < start_hour {
        return ScheduleAction::WaitUntil {
            wake_at: stockholm_at_hour(today, start_hour),
            reason: WaitReason::BeforeStartHour,
        };
    }

    let target_date = today.succ_opt().expect("date overflow");
    ScheduleAction::PollNow {
        run_day: today,
        target_date,
    }
}

/// Fetch `target_date`'s prices, generate the chart, and post to Discord if available.
pub async fn poll_and_notify(
    client: &reqwest::Client,
    config: &Config,
    target_date: NaiveDate,
) -> Result<PollResult> {
    match api::fetch_prices(
        client,
        &config.api_base_url,
        config.price_class,
        target_date,
    )
    .await?
    {
        FetchOutcome::NotPublishedYet => Ok(PollResult::NotReady),
        FetchOutcome::Available(points) => {
            let point_count = points.len();
            let summary = prices::analyze_prices(points)?;
            let chart_points = summary.points.clone();
            let chart_png = tokio::task::spawn_blocking(move || {
                chart::create_chart_png(&chart_points, target_date)
            })
            .await
            .context("Chart rendering task panicked")??;

            discord::send_to_discord(
                client,
                &config.webhook_url,
                config.price_class,
                target_date,
                &summary.markdown,
                chart_png,
            )
            .await?;

            info!(
                "Posted {point_count} price points for {} ({})",
                target_date.format("%Y-%m-%d"),
                config.price_class
            );
            Ok(PollResult::Completed)
        }
    }
}

/// Run the long-lived polling loop until a termination signal (`SIGTERM`/`SIGINT`) is received.
pub async fn run_daemon(client: &reqwest::Client, config: &Config) -> Result<()> {
    let mut completed_day = load_completed_day(config.state_file.as_deref());
    let poll_interval = Duration::minutes(config.poll_interval_minutes as i64);

    info!(
        "Starting discord-notifier for {} (polling tomorrow's prices every {} min from {:02}:00 Europe/Stockholm)",
        config.price_class, config.poll_interval_minutes, config.poll_start_hour
    );

    loop {
        let now_stockholm = to_stockholm(Utc::now());
        match next_action(now_stockholm, completed_day, config.poll_start_hour) {
            ScheduleAction::WaitUntil { wake_at, reason } => {
                match reason {
                    WaitReason::BeforeStartHour => info!(
                        "Before {:02}:00 local time; sleeping until {}",
                        config.poll_start_hour,
                        wake_at.format("%Y-%m-%d %H:%M:%S %Z")
                    ),
                    WaitReason::CompletedForDay => info!(
                        "Completed for today; stopping API polls until {}",
                        wake_at.format("%Y-%m-%d %H:%M:%S %Z")
                    ),
                }

                if sleep_until_or_shutdown(wake_at.with_timezone(&Utc)).await {
                    info!("Shutdown signal received; exiting cleanly");
                    return Ok(());
                }
            }
            ScheduleAction::PollNow {
                run_day,
                target_date,
            } => {
                info!(
                    "Polling electricity prices for {} ({})",
                    target_date.format("%Y-%m-%d"),
                    config.price_class
                );

                match poll_and_notify(client, config, target_date).await {
                    Ok(PollResult::Completed) => {
                        completed_day = Some(run_day);
                        save_completed_day(config.state_file.as_deref(), run_day);
                        info!(
                            "Marked {} as completed; will not poll again until tomorrow at {:02}:00 Europe/Stockholm",
                            run_day.format("%Y-%m-%d"),
                            config.poll_start_hour
                        );
                        continue;
                    }
                    Ok(PollResult::NotReady) => {
                        info!(
                            "Prices for {} ({}) not yet published (HTTP 404); retrying in {} minutes",
                            target_date.format("%Y-%m-%d"),
                            config.price_class,
                            config.poll_interval_minutes
                        );
                    }
                    Err(err) => {
                        error!(
                            "Poll attempt for {} ({}) failed: {err:#}; retrying in {} minutes",
                            target_date.format("%Y-%m-%d"),
                            config.price_class,
                            config.poll_interval_minutes
                        );
                    }
                }

                let retry_at = Utc::now() + poll_interval;
                if sleep_until_or_shutdown(retry_at).await {
                    info!("Shutdown signal received; exiting cleanly");
                    return Ok(());
                }
            }
        }
    }
}

pub fn load_completed_day(path: Option<&Path>) -> Option<NaiveDate> {
    let path = path?;
    let contents = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return None,
        Err(err) => {
            warn!("Could not read state file {}: {err}", path.display());
            return None;
        }
    };

    match NaiveDate::parse_from_str(contents.trim(), "%Y-%m-%d") {
        Ok(date) => {
            info!(
                "Loaded last completed day {} from {}",
                date.format("%Y-%m-%d"),
                path.display()
            );
            Some(date)
        }
        Err(err) => {
            warn!(
                "Ignoring invalid date in state file {}: {err}",
                path.display()
            );
            None
        }
    }
}

pub fn save_completed_day(path: Option<&Path>, day: NaiveDate) {
    let Some(path) = path else {
        return;
    };
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = std::fs::create_dir_all(parent)
    {
        warn!(
            "Failed to create state directory {}: {err}",
            parent.display()
        );
        return;
    }

    let payload = format!("{}\n", day.format("%Y-%m-%d"));
    if let Err(err) = std::fs::write(path, payload) {
        warn!("Failed to persist state file {}: {err}", path.display());
    }
}

/// Sleep in wall-clock-checked chunks until `target_utc` or until SIGINT/SIGTERM arrives.
/// Returns `true` if a shutdown signal was received.
async fn sleep_until_or_shutdown(target_utc: DateTime<Utc>) -> bool {
    loop {
        let remaining = target_utc.signed_duration_since(Utc::now());
        if remaining <= Duration::zero() {
            return false;
        }

        let chunk = remaining
            .to_std()
            .unwrap_or(StdDuration::ZERO)
            .min(MAX_SLEEP_CHUNK);

        tokio::select! {
            _ = tokio::time::sleep(chunk) => {}
            _ = shutdown_signal() => return true,
        }
    }
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {}
        _ = terminate => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stockholm(y: i32, m: u32, d: u32, hh: u32, mm: u32) -> DateTime<Tz> {
        Stockholm
            .with_ymd_and_hms(y, m, d, hh, mm, 0)
            .earliest()
            .unwrap()
    }

    #[test]
    fn waits_until_noon_before_start_hour() {
        let now = stockholm(2026, 12, 28, 11, 45);
        let action = next_action(now, None, 12);
        assert_eq!(
            action,
            ScheduleAction::WaitUntil {
                wake_at: stockholm(2026, 12, 28, 12, 0),
                reason: WaitReason::BeforeStartHour,
            }
        );
    }

    #[test]
    fn polls_tomorrow_at_exactly_noon_cet() {
        let now = stockholm(2026, 12, 28, 12, 0);
        let action = next_action(now, None, 12);
        assert_eq!(
            action,
            ScheduleAction::PollNow {
                run_day: NaiveDate::from_ymd_opt(2026, 12, 28).unwrap(),
                target_date: NaiveDate::from_ymd_opt(2026, 12, 29).unwrap(),
            }
        );
    }

    #[test]
    fn stops_polling_once_marked_completed_for_the_day() {
        let now = stockholm(2026, 12, 28, 13, 15);
        let completed = NaiveDate::from_ymd_opt(2026, 12, 28);
        let action = next_action(now, completed, 12);
        assert_eq!(
            action,
            ScheduleAction::WaitUntil {
                wake_at: stockholm(2026, 12, 29, 12, 0),
                reason: WaitReason::CompletedForDay,
            }
        );
    }

    #[test]
    fn resumes_polling_the_next_day_at_noon() {
        let completed_yesterday = NaiveDate::from_ymd_opt(2026, 12, 28);

        let next_morning = stockholm(2026, 12, 29, 9, 0);
        assert_eq!(
            next_action(next_morning, completed_yesterday, 12),
            ScheduleAction::WaitUntil {
                wake_at: stockholm(2026, 12, 29, 12, 0),
                reason: WaitReason::BeforeStartHour,
            }
        );

        let next_noon = stockholm(2026, 12, 29, 12, 0);
        assert_eq!(
            next_action(next_noon, completed_yesterday, 12),
            ScheduleAction::PollNow {
                run_day: NaiveDate::from_ymd_opt(2026, 12, 29).unwrap(),
                target_date: NaiveDate::from_ymd_opt(2026, 12, 30).unwrap(),
            }
        );
    }

    #[test]
    fn handles_year_rollover_and_dst_summer_time() {
        let dec31 = stockholm(2026, 12, 31, 12, 30);
        assert_eq!(
            next_action(dec31, None, 12),
            ScheduleAction::PollNow {
                run_day: NaiveDate::from_ymd_opt(2026, 12, 31).unwrap(),
                target_date: NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
            }
        );

        // Summer time (CEST = UTC+2): 12:00 Stockholm is 10:00 UTC
        let summer_completed = NaiveDate::from_ymd_opt(2026, 7, 15);
        let summer_now = stockholm(2026, 7, 15, 14, 0);
        let action = next_action(summer_now, summer_completed, 12);
        assert_eq!(
            action,
            ScheduleAction::WaitUntil {
                wake_at: stockholm(2026, 7, 16, 12, 0),
                reason: WaitReason::CompletedForDay,
            }
        );
    }

    #[test]
    fn persists_and_loads_state_file() {
        let dir = std::env::temp_dir().join(format!(
            "discord-notifier-state-test-{}",
            std::process::id()
        ));
        let path = dir.join("state.txt");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(load_completed_day(Some(&path)), None);

        let day = NaiveDate::from_ymd_opt(2026, 12, 28).unwrap();
        save_completed_day(Some(&path), day);
        assert_eq!(load_completed_day(Some(&path)), Some(day));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
