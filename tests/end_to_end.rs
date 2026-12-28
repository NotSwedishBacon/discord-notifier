use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, NaiveDate};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

use discord_notifier::config::{Config, PriceClass, USER_AGENT};
use discord_notifier::scheduler::{PollResult, poll_and_notify};

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Vec<u8> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut header_end = None;
    let mut content_length = 0usize;

    loop {
        let n = socket.read(&mut chunk).await.unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);

        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos + 4);
            let headers = String::from_utf8_lossy(&buf[..pos]);
            for line in headers.lines() {
                if let Some((name, val)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = val.trim().parse().unwrap_or(0);
                }
            }
        }

        if let Some(end) = header_end
            && buf.len() >= end + content_length
        {
            break;
        }
    }

    buf
}

fn sample_api_json() -> String {
    let start = DateTime::parse_from_rfc3339("2026-12-29T00:00:00+01:00").unwrap();
    let entries: Vec<serde_json::Value> = (0..96)
        .map(|i| {
            let t0 = start + ChronoDuration::minutes(15 * i);
            let t1 = t0 + ChronoDuration::minutes(15);
            let price = match i {
                0..24 => 0.30,
                24..44 => 0.15,
                44..56 => 0.90,
                56..72 => 0.40,
                72..84 => 1.85,
                _ => 0.45,
            };
            serde_json::json!({
                "SEK_per_kWh": price,
                "EUR_per_kWh": price / 11.2,
                "EXR": 11.2,
                "time_start": t0.to_rfc3339(),
                "time_end": t1.to_rfc3339(),
            })
        })
        .collect();
    serde_json::to_string(&entries).unwrap()
}

#[tokio::test]
async fn polls_404_then_200_and_posts_chart_to_discord_webhook() {
    let api_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_addr = api_listener.local_addr().unwrap();
    let api_hits = Arc::new(AtomicUsize::new(0));
    let api_hits_task = Arc::clone(&api_hits);
    let api_json = sample_api_json();

    let api_task = tokio::spawn(async move {
        for attempt in 0..2 {
            let (mut socket, _) = api_listener.accept().await.unwrap();
            let raw = read_http_request(&mut socket).await;
            let text = String::from_utf8_lossy(&raw);
            assert!(text.starts_with("GET /2026/12-29_SE3.json HTTP/1.1"));
            assert!(!text.to_ascii_lowercase().contains("authorization:"));
            assert!(!text.to_ascii_lowercase().contains("x-api-key:"));
            api_hits_task.fetch_add(1, Ordering::SeqCst);

            let response = if attempt == 0 {
                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_string()
            } else {
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    api_json.len(),
                    api_json
                )
            };
            socket.write_all(response.as_bytes()).await.unwrap();
        }
    });

    let discord_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let discord_addr = discord_listener.local_addr().unwrap();
    let discord_request = Arc::new(Mutex::new(Vec::<u8>::new()));
    let discord_request_task = Arc::clone(&discord_request);

    let discord_task = tokio::spawn(async move {
        let (mut socket, _) = discord_listener.accept().await.unwrap();
        let raw = read_http_request(&mut socket).await;
        *discord_request_task.lock().await = raw;
        socket
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    });

    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    let config = Config {
        webhook_url: format!("http://{discord_addr}/api/webhooks/test/token"),
        price_class: PriceClass::SE3,
        api_base_url: format!("http://{api_addr}"),
        poll_start_hour: 12,
        poll_interval_minutes: 15,
        state_file: None,
        run_once: false,
    };

    let target_date = NaiveDate::from_ymd_opt(2026, 12, 29).unwrap();

    // First poll: 404 -> NotReady, Discord not called yet
    let first = poll_and_notify(&client, &config, target_date)
        .await
        .unwrap();
    assert_eq!(first, PollResult::NotReady);
    assert_eq!(api_hits.load(Ordering::SeqCst), 1);
    assert!(discord_request.lock().await.is_empty());

    // Second poll: 200 -> Completed, Discord receives multipart payload + PNG
    let second = poll_and_notify(&client, &config, target_date)
        .await
        .unwrap();
    assert_eq!(second, PollResult::Completed);
    assert_eq!(api_hits.load(Ordering::SeqCst), 2);

    api_task.await.unwrap();
    discord_task.await.unwrap();

    let captured = discord_request.lock().await;
    let captured_lossy = String::from_utf8_lossy(&captured);
    assert!(captured_lossy.starts_with("POST /api/webhooks/test/token HTTP/1.1"));
    assert!(
        !captured_lossy
            .to_ascii_lowercase()
            .contains("authorization:")
    );
    assert!(captured_lossy.contains("name=\"payload_json\""));
    assert!(captured_lossy.contains("Elpriser 2026-12-29 (SE3)"));
    assert!(captured_lossy.contains("**Prisöversikt**"));
    assert!(captured_lossy.contains("06:00-11:00 (0.15 SEK/kWh i snitt)"));
    assert!(captured_lossy.contains("18:00-21:00 (1.85 SEK/kWh i snitt)"));
    assert!(captured_lossy.contains("attachment://prices.png"));
    assert!(captured_lossy.contains("name=\"files[0]\"; filename=\"prices.png\""));

    // Confirm raw PNG magic bytes are embedded in the multipart upload
    let png_magic = [137u8, 80, 78, 71, 13, 10, 26, 10];
    assert!(
        captured.windows(png_magic.len()).any(|w| w == png_magic),
        "multipart body must contain a valid PNG image"
    );
}
