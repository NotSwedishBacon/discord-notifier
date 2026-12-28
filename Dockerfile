FROM rust:1-bookworm AS builder

RUN apt-get update \
    && apt-get install -y --no-install-recommends cmake \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Cache Cargo dependency compilation separately from application source
COPY Cargo.toml Cargo.lock ./
RUN mkdir -p src \
    && printf 'pub fn _stub() {}\n' > src/lib.rs \
    && printf 'fn main() {}\n' > src/main.rs \
    && cargo build --release --locked \
    && rm -rf src

# Build the release binary
COPY src ./src
RUN touch src/lib.rs src/main.rs \
    && cargo build --release --locked

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 notifier \
    && useradd --system --uid 10001 --gid notifier --home-dir /data --no-create-home --shell /usr/sbin/nologin notifier \
    && mkdir -p /data \
    && chown notifier:notifier /data

COPY --from=builder /app/target/release/discord-notifier /usr/local/bin/discord-notifier

LABEL org.opencontainers.image.source="https://github.com/NotSwedishBacon/discord-notifier" \
      org.opencontainers.image.description="Polls tomorrow's Swedish electricity prices from 12:00 CET/CEST and posts a summary and chart to a Discord webhook" \
      org.opencontainers.image.licenses="Apache-2.0"

ENV RUST_LOG=info \
    STATE_FILE=/data/last_completed_day

USER notifier
WORKDIR /data

ENTRYPOINT ["/usr/local/bin/discord-notifier"]
