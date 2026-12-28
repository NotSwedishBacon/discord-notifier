use anyhow::{Context, Result, bail};
use chrono::NaiveDate;
use reqwest::StatusCode;
use reqwest::multipart::{Form, Part};
use serde::Serialize;

use crate::config::PriceClass;

const EMBED_COLOR: u32 = 0x116530;

#[derive(Serialize)]
struct WebhookPayload<'a> {
    username: &'a str,
    embeds: [WebhookEmbed<'a>; 1],
}

#[derive(Serialize)]
struct WebhookEmbed<'a> {
    title: String,
    description: &'a str,
    color: u32,
    footer: EmbedFooter<'a>,
    image: EmbedImage<'a>,
}

#[derive(Serialize)]
struct EmbedFooter<'a> {
    text: &'a str,
}

#[derive(Serialize)]
struct EmbedImage<'a> {
    url: &'a str,
}

/// Post the formatted electricity price summary and PNG chart to a Discord webhook.
pub async fn send_to_discord(
    client: &reqwest::Client,
    webhook_url: &str,
    price_class: PriceClass,
    date: NaiveDate,
    summary_markdown: &str,
    chart_png: Vec<u8>,
) -> Result<()> {
    let payload = WebhookPayload {
        username: "Elpris",
        embeds: [WebhookEmbed {
            title: format!("Elpriser {} ({})", date.format("%Y-%m-%d"), price_class),
            description: summary_markdown,
            color: EMBED_COLOR,
            footer: EmbedFooter {
                text: "Källa: elprisetjustnu.se",
            },
            image: EmbedImage {
                url: "attachment://prices.png",
            },
        }],
    };

    let payload_json =
        serde_json::to_string(&payload).context("Failed to serialize Discord webhook payload")?;

    let payload_part = Part::text(payload_json)
        .mime_str("application/json")
        .context("Failed to build payload_json multipart field")?;
    let chart_part = Part::bytes(chart_png)
        .file_name("prices.png")
        .mime_str("image/png")
        .context("Failed to build chart multipart field")?;

    let form = Form::new()
        .part("payload_json", payload_part)
        .part("files[0]", chart_part);

    let response = client
        .post(webhook_url)
        .multipart(form)
        .send()
        .await
        .context("Failed to send notification to Discord webhook")?;

    let status = response.status();
    if status != StatusCode::OK && status != StatusCode::NO_CONTENT {
        let body = response.text().await.unwrap_or_default();
        let trimmed = body.trim();
        if trimmed.is_empty() {
            bail!("Discord webhook returned HTTP {}", status.as_u16());
        } else {
            bail!(
                "Discord webhook returned HTTP {}: {}",
                status.as_u16(),
                trimmed
            );
        }
    }

    Ok(())
}
