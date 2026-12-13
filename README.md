# LANDSAFE-NER — National Landslide & Multi-Hazard Watch

An AI-based landslide and multi-hazard monitoring platform covering all **788 districts** of India (28 States + 8 UTs), aligned with the canonical Local Government Directory (LGD) maintained by the Ministry of Panchayati Raj.

Powered by a **pure-Rust backend** ([landsafe-rs/](landsafe-rs/)) using Axum, Tokio, SQLx, and native XGBoost/RandomForest + TreeSHAP inference alongside a Vite + React Leaflet dashboard ([frontend/](frontend/)).

> **Disclaimer**: LANDSAFE-NER is an academic, non-commercial monitoring aid and research prototype. Official early warnings and evacuation instructions are issued exclusively by the India Meteorological Department (IMD), National Disaster Management Authority (NDMA), and National Center for Seismology (NCS).

---

## Architecture Overview

```
├── Dockerfile                       Root multi-stage Cargo-Chef Docker image for Render
├── landsafe-rs/                     Pure-Rust API server, ML inference & ingestion engine
│   ├── src/
│   │   ├── api/                     Axum HTTP router, validation & SSE event stream
│   │   ├── bin/                     CLI utilities (`seed`, `run_system`, `build_lgd_dataset`)
│   │   ├── core/                    Config, freshness tiers, rate limiting & API-key security
│   │   ├── ingestion/               Async multi-source scheduler, registry & rate limiters
│   │   ├── ml/                      Pure-Rust preprocessor, XGBoost/RF tree walk, TreeSHAP & FoS
│   │   ├── models/                  SQLx PostgreSQL/SQLite persistence, seeder & serde schemas
│   │   └── services/                Weather reconciliation, satellite, alerts, PDF & assistant
│   ├── migrations/                  SQLx database schema migrations
│   ├── models/                      Exported JSON ML models & golden verification vectors
│   ├── data/                        788 official LGD districts, landmarks & shelter registries
│   └── tests/                       Integration, golden-vector & HTTP contract tests
└── frontend/
    ├── src/                         Vite + React interactive dashboard & Leaflet GIS
    └── data/
        └── geo_data.json            Client-side LGD geospatial coordinates & terrain metadata
```

---

## Getting Started

### 1. Prerequisites
- Rust toolchain (`rustup` / `rustc` / `cargo`)
- Node.js 18+ and npm

### 2. Backend Setup (Pure Rust)
```bash
cd landsafe-rs

# Configure environment variables
cp .env.example .env

# Seed PostgreSQL or SQLite with authoritative 36 States/UTs & 788 LGD districts
cargo run --release --bin seed

# Run API server (default http://0.0.0.0:8000)
cargo run --release --bin landsafe-rs
```

### 3. Frontend Setup
```bash
cd frontend
npm install
npm run dev
# Dashboard opens at http://localhost:5173
```

Or launch both backend and frontend together from the repository root:
```bash
cd landsafe-rs && cargo run --bin run_system
```

### 4. Running Tests
```bash
# Rust unit, golden-vector ML parity, security & API contract tests
cd landsafe-rs
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test

# Frontend audit test suite
node ../frontend/src/frontend.test.mjs
```

---

## Multi-Source Ingestion & Hydrological Physics

1. **Precipitation Reconciliation (Priority Arbitration)**:
   - Priority 1: ISRO MOSDAC INSAT-3D/3DR QPE & IMSRA
   - Priority 2: NASA GPM IMERG Half-Hourly Early/Late Run
   - Priority 3: Open-Meteo Numerical Weather Forecast Model

2. **10-Day Antecedent Saturation Index (ASI)**:
   $$ASI_{10d} = \sum_{k=1}^{10} (0.85)^k \cdot R_k$$

3. **Geotechnical Factor of Safety (FoS)**:
   - Infinite-slope geotechnical equilibrium incorporating pore water pressure, friction angles, and IS 1893 pseudo-static seismic acceleration.

---

## Known Limitations

- **The ML model weights were trained on synthetic data.** Risk scores are an uncalibrated prototype hazard index on `[0, 1]`, not a validated probability of real landslides.
- Not an official warning system. Follow IMD, NDMA, and NCS.

## Security Notes

- Operator endpoints (`/api/notifications/subscribers`, `/api/debug/memory`, `/api/sources/{id}/trigger`) require the `X-API-Key` header matching `ADMIN_API_KEY`. If the variable is empty, they return HTTP `503`.
- When real SMS delivery is enabled (Twilio configured and `NOTIFICATION_DEMO_MODE=false`), `/api/notifications/test` also requires `X-API-Key`.
- Phone numbers are validated and stored in E.164 format; the public notification log shows masked numbers.
- Subscribe, unsubscribe, test, and assistant endpoints are rate limited per client IP.
