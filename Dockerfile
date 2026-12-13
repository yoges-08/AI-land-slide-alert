# Root multi-stage Cargo-Chef Dockerfile for LANDSAFE-NER Rust Backend (Render default root directory)

FROM lukemathwalker/cargo-chef:latest-rust-1-slim-bookworm AS chef
WORKDIR /app

FROM chef AS planner
COPY landsafe-rs/Cargo.toml landsafe-rs/Cargo.lock ./
COPY landsafe-rs/src ./src
COPY landsafe-rs/migrations ./migrations
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
COPY --from=planner /app/recipe.json recipe.json
RUN cargo chef cook --release --recipe-path recipe.json

COPY landsafe-rs/Cargo.toml landsafe-rs/Cargo.lock ./
COPY landsafe-rs/src ./src
COPY landsafe-rs/migrations ./migrations
COPY landsafe-rs/data ./data
COPY landsafe-rs/models ./models
RUN cargo build --release --bin landsafe-rs --bin seed

FROM debian:bookworm-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
WORKDIR /app

COPY --from=builder /app/target/release/landsafe-rs /usr/local/bin/landsafe-rs
COPY --from=builder /app/target/release/seed /usr/local/bin/seed
COPY landsafe-rs/data /app/data
COPY landsafe-rs/models /app/models
COPY landsafe-rs/migrations /app/migrations

ENV LANDSAFE_DATA_DIR=/app/data \
    LANDSAFE_MODELS_DIR=/app/models \
    RUST_LOG=info \
    PORT=8000

EXPOSE 8000
CMD ["landsafe-rs"]
