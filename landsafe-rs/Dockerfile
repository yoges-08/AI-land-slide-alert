# Multi-stage Cargo-Chef Dockerfile for LANDSAFE-NER Rust Backend (Render Free-Tier Friendly)

FROM lukemathwalker/cargo-chef:latest-rust-1-slim-bookworm AS chef
WORKDIR /app

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY migrations ./migrations
COPY data ./data
COPY models ./models
RUN cargo build --release --bin landsafe-rs --bin seed

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app

COPY --from=builder /app/target/release/landsafe-rs /usr/local/bin/landsafe-rs
COPY --from=builder /app/target/release/seed /usr/local/bin/seed
COPY data /app/data
COPY models /app/models
COPY migrations /app/migrations

ENV LANDSAFE_DATA_DIR=/app/data \
    LANDSAFE_MODELS_DIR=/app/models \
    RUST_LOG=info \
    PORT=8000

EXPOSE 8000
CMD ["landsafe-rs"]
