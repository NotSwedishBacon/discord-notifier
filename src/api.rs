use anyhow::{Context, Result, bail};
use chrono::{DateTime, NaiveDate};
use reqwest::StatusCode;
use serde::Deserialize;

use crate::config::PriceClass;
use crate::prices::PricePoint;

#[derive(Debug, Deserialize)]
struct RawPriceEntry {
    #[serde(rename = "SEK_per_kWh")]
    sek_per_kwh: f64,
    time_start: String,
}

/// Outcome of polling the electricity price API for a given date.
#[derive(Debug)]
pub enum FetchOutcome {
    /// Prices were published and successfully parsed.
    Available(Vec<PricePoint>),
    /// The API returned HTTP 404 (prices for this date are not published yet).
    NotPublishedYet,
}

/// Build the elprisetjustnu.se endpoint URL for a date and bidding zone.
pub fn build_prices_url(base_url: &str, price_class: PriceClass, date: NaiveDate) -> String {
    let trimmed = base_url.trim_end_matches('/');
    format!(
        "{trimmed}/{}/{}_{}.json",
        date.format("%Y"),
        date.format("%m-%d"),
        price_class
    )
}

/// Fetch electricity prices for `date` from the public API (no API key required).
pub async fn fetch_prices(
    client: &reqwest::Client,
    base_url: &str,
    price_class: PriceClass,
    date: NaiveDate,
) -> Result<FetchOutcome> {
    let url = build_prices_url(base_url, price_class, date);
    let response = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("Failed to request electricity prices from {url}"))?;

    if response.status() == StatusCode::NOT_FOUND {
        return Ok(FetchOutcome::NotPublishedYet);
    }

    if !response.status().is_success() {
        bail!(
            "Electricity price API returned HTTP {}",
            response.status().as_u16()
        );
    }

    let raw_entries: Vec<RawPriceEntry> = response
        .json()
        .await
        .context("The electricity price API returned invalid JSON")?;

    if raw_entries.is_empty() {
        bail!("The electricity price API returned no prices");
    }

    let mut points = Vec::with_capacity(raw_entries.len());
    for entry in raw_entries {
        if !entry.sek_per_kwh.is_finite() {
            bail!("The electricity price API returned a non-finite price value");
        }
        let start = DateTime::parse_from_rfc3339(&entry.time_start)
            .with_context(|| format!("Invalid time_start timestamp: {}", entry.time_start))?;
        points.push(PricePoint {
            start,
            sek_per_kwh: entry.sek_per_kwh,
        });
    }

    Ok(FetchOutcome::Available(points))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_endpoint_url() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();
        let url = build_prices_url(
            "https://www.elprisetjustnu.se/api/v1/prices/",
            PriceClass::SE3,
            date,
        );
        assert_eq!(
            url,
            "https://www.elprisetjustnu.se/api/v1/prices/2026/12-29_SE3.json"
        );
    }
}
