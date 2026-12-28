# discord-notifier

A Rust service packaged as a Docker container that polls tomorrow's Swedish electricity spot prices from [elprisetjustnu.se](https://www.elprisetjustnu.se/) and posts a summary and dark-themed price chart to a Discord webhook.

No API key is required — it fetches directly from the public `elprisetjustnu.se` API and posts directly to your Discord webhook URL.

## How It Works

1. Starting at **12:00 Swedish time (`Europe/Stockholm`, CET/CEST)** each day, the container polls `elprisetjustnu.se` for **tomorrow's** prices every **15 minutes**.
2. While tomorrow's prices are not yet published (HTTP `404`), it logs the status and waits 15 minutes before retrying.
3. Once the API returns tomorrow's prices, it calculates daily min/max/average and cheapest/most expensive daytime windows, renders a dark-themed 15-minute bar chart (`prices.png`), and posts both to the Discord webhook.
4. After a successful post, the current day is marked as **completed** (and persisted to `STATE_FILE` when configured) so no further API polls are made until tomorrow at 12:00.

## Running with Docker

Images are built and published to GitHub Container Registry (GHCR) automatically by GitHub Actions on pushes to `main` and version tags (`v*.*.*`):

```bash
docker run -d \
  --name discord-notifier \
  --restart unless-stopped \
  -e DISCORD_WEBHOOK_URL="https://discord.com/api/webhooks/..." \
  -e PRISKLASS="SE3" \
  -v discord-notifier-data:/data \
  ghcr.io/notswedishbacon/discord-notifier:latest
```

### Docker Compose

```yaml
services:
  discord-notifier:
    image: ghcr.io/notswedishbacon/discord-notifier:latest
    restart: unless-stopped
    environment:
      DISCORD_WEBHOOK_URL: "https://discord.com/api/webhooks/..."
      PRISKLASS: "SE3"
    volumes:
      - discord-notifier-data:/data

volumes:
  discord-notifier-data:
```

## Configuration

| Environment Variable | Required | Default | Description |
| --- | --- | --- | --- |
| `DISCORD_WEBHOOK_URL` | Yes | — | Complete Discord webhook URL for the target channel. |
| `PRISKLASS` | Yes | — | Swedish electricity price area: `SE1`, `SE2`, `SE3`, or `SE4`. |
| `POLL_START_HOUR` | No | `12` | Hour (`0`–`23`, `Europe/Stockholm`) to start polling for tomorrow's prices. |
| `POLL_INTERVAL_MINUTES` | No | `15` | Minutes between retries until tomorrow's prices are published and posted. |
| `STATE_FILE` | No | `/data/last_completed_day` (in Docker) | Optional path to persist the last completed day (`YYYY-MM-DD`) across container restarts. |
| `RUN_ONCE` | No | `false` | Set to `true` (or pass `--once`) to fetch tomorrow's prices once and exit. |
| `RUST_LOG` | No | `info` | Log verbosity (`error`, `warn`, `info`, `debug`, `trace`). |

## Local Development

```bash
# Run formatting, lints, and unit/integration tests
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets

# Run a single immediate check for tomorrow's prices
DISCORD_WEBHOOK_URL="https://discord.com/api/webhooks/..." \
PRISKLASS="SE3" \
cargo run -- --once

# Build the container image locally
docker build -t discord-notifier:local .
```
