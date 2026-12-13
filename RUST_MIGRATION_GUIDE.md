# LANDSAFE-NER: Python → Rust Migration Guide

Written for `AI-land-slide-alert` (`landsafe-rs/` alongside `backend/`) and for use with **Google Antigravity**.

> **Honest note on "without errors":** nobody can promise a 6,000+ line port compiles with zero errors on the first try, and that includes an AI agent. What this guide gives you instead is a process where **the agent is not allowed to move to the next step until `cargo check`, `cargo clippy` and `cargo test` all pass with 0 errors and 0 warnings**. That is how you end up with an error-free result.

---

## 1. What you have today (what must be converted)

| Part | Python today | Size | Convert? |
|---|---|---|---|
| Web API | FastAPI (`backend/app/main.py`, `api/routes.py`, `api/assistant.py`) | ~30 endpoints | **Yes** |
| Config | pydantic-settings (`core/config.py`) | 8 KB | **Yes** |
| Database | SQLAlchemy + Alembic + psycopg2 / SQLite (`core/database.py`, `models/db_models.py`, `alembic/`) | 14 tables | **Yes** |
| Schemas | Pydantic (`models/schema.py`) | ~18 models | **Yes** |
| Services | `ml_service`, `weather_service`, `satellite_service`, `alert_service`, `evacuation_service`, `notification_service`, `report_service`, `weather_reconciliation`, `assistant_service` (52 KB, biggest file) | ~150 KB | **Yes** |
| Ingestion | APScheduler + `ingestion/` (base, registry, rate limiter, 5 sources) | ~50 KB | **Yes** |
| Security | `core/security.py`, `core/rate_limit.py`, `core/freshness.py`, `core/mode.py` | small | **Yes** |
| ML model | `best_landslide_model.joblib` (XGBoost) + `preprocessor.joblib` (sklearn) | binary | **Yes, special handling (Section 5)** |
| Tests | pytest, 11 files | ~80 KB | **Yes** (become `cargo test`) |
| Frontend | React + Vite + Leaflet (`frontend/`) | | **No, keep it** (Section 3) |
| Data builders | `backend/data/build_lgd_dataset.py`, `frontend/data/build_geo.py`, `backend/ml/train_models.py` | | **No, keep as Python offline tools** |

### Two decisions that save you weeks

1. **Keep the React frontend.** Rewriting it in a Rust web framework (Leptos/Yew) is a separate project. Make the Rust backend return *exactly the same JSON* as the Python one and the frontend works unchanged.
2. **Keep the three data/training scripts in Python.** They run once offline and produce JSON/model files. Porting them gives you no benefit and adds risk.

---

## 2. Target Rust stack (mapping)

Do **not** hard-code crate versions. Always use `cargo add <name>` so Cargo picks versions that work together (this alone prevents many "version mismatch" errors).

| Python | Rust crate |
|---|---|
| FastAPI | `axum` + `tokio` + `tower-http` (CORS, tracing) |
| Uvicorn | `tokio` runtime (built in) |
| Pydantic models | `serde`, `serde_json`, `validator` |
| pydantic-settings / `.env` | `dotenvy` + `envy` (or plain `std::env`) |
| SQLAlchemy | `sqlx` (features: `runtime-tokio`, `postgres`, `chrono`, `json`, `migrate`) |
| Alembic migrations | `sqlx migrate` (`migrations/*.sql`) |
| httpx | `reqwest` (features: `json`, `rustls-tls`) |
| APScheduler | `tokio-cron-scheduler` or `tokio::time::interval` |
| requests / sessions | `reqwest::Client` (one shared client) |
| pandas / numpy | plain `Vec<f64>` + structs (you do not need `ndarray` here) |
| joblib + XGBoost + SHAP | custom tree evaluator, see Section 5 |
| JWT (`PyJWT`) | `jsonwebtoken` |
| phonenumbers | `phonenumber` |
| Twilio SDK | `reqwest` calls to Twilio REST API |
| SSE (`/events/stream`) | `axum::response::sse` + `tokio-stream` |
| rate limiter (`core/rate_limit.py`) | `tower_governor` or small `DashMap` limiter |
| logging | `tracing` + `tracing-subscriber` |
| errors | `thiserror` + `anyhow` |
| `datetime` | `chrono` |
| pytest | `cargo test` + `tower::ServiceExt` (call the router without a server) |
| Hand-made PDF writer (`report_service.py`) | `printpdf` or `genpdf` |
| psutil (`/debug/memory`) | `sysinfo` |

---

## 3. Target folder layout

Create this inside the repo alongside `backend/` (do not delete the Python code until Phase 9):

```
landsafe-rs/
├── Cargo.toml
├── .env.example
├── migrations/                  # converted from alembic/versions/*.py
├── data/                        # copy: lgd_administrative_units.json, ne_india_locations.json, safe_shelters.json
├── models/                      # exported ML files (Section 5)
│   ├── landslide_model.json
│   ├── preprocessor.json
│   └── golden_vectors.json      # expected outputs from Python for testing
├── scripts/
│   ├── record_fixtures.py
│   └── export_model.py
├── tests/
│   ├── fixtures/                # JSON responses recorded from the Python API
│   └── *.rs
└── src/
    ├── main.rs                  # startup, router, scheduler  (from main.py)
    ├── config.rs                # (core/config.py)
    ├── error.rs                 # one AppError type -> HTTP responses
    ├── state.rs                 # AppState { db, http, model, settings }
    ├── core/                    # freshness.rs, mode.rs, security.rs, rate_limit.rs
    ├── api/                     # routes.rs, assistant.rs
    ├── models/                  # db.rs, schema.rs
    ├── ml/                      # tree.rs, preprocess.rs, shap.rs, fos.rs
    ├── services/                # one file per Python service
    └── ingestion/               # base.rs, registry.rs, scheduler.rs, sources/
```

---

## 4. API contract: must not change

The React frontend (`frontend/src/services/api.js`) calls these. The Rust server must return the **same paths, methods, status codes and JSON field names**.

| Method | Path | Notes |
|---|---|---|
| GET | `/` , `/health` | `/health` always 200, `status` = healthy/degraded |
| GET | `/api/locations`, `/api/hierarchy`, `/api/location/{loc_id}` | |
| GET | `/api/weather/district/{district_id}`, `/api/weather/asi/{district_id}`, `/api/weather/{lat}/{lon}` | |
| POST | `/api/predict`, `/api/predict/flood` | |
| GET | `/api/risk/{loc_id}` | |
| GET | `/api/satellite/{loc_id}`, `/api/satellite/layers/info` | |
| GET / POST | `/api/alerts` | POST returns 201 |
| GET | `/api/events/stream` | Server-Sent Events |
| GET | `/api/history/{loc_id}` | |
| POST | `/api/simulation`, `/api/simulate` | |
| POST | `/api/notifications/subscribe` (5/hour), `/unsubscribe` (10/hour), `/test` (10/hour) | rate limited per IP |
| GET | `/api/notifications/log` | phone numbers masked |
| GET | `/api/notifications/subscribers` | **admin** (`X-API-Key`) |
| GET | `/api/evacuation/{district_id}` | |
| GET | `/api/debug/memory` | **admin** |
| GET | `/api/model/info` | |
| GET | `/api/export/report/{loc_id}` and `/pdf` | |
| GET | `/api/sources`, `/api/sources/{id}/health` | |
| POST | `/api/sources/{id}/trigger` | **admin** |
| POST | `/api/assistant/chat` | 20 per 60 s per IP |

Keep these behaviours exactly:
- Admin endpoints return **503** if `ADMIN_API_KEY` is empty, **401/403** on a wrong key, and compare keys in **constant time** (`secrets.compare_digest` → `subtle::ConstantTimeEq`).
- CORS: no wildcard with credentials. `allow_credentials=false`, methods `GET, POST, OPTIONS, HEAD`.
- Every response carries the headers `X-LANDSAFE-Advisory`, `X-LANDSAFE-Mode`, and in demo mode `X-LANDSAFE-Data-Mode` (Python middleware `add_advisory_headers`).
- Keep the ADVISORY_NOTICE text and the "no fabricated data" behaviour (see `tests/test_m0_no_fabrication.py`).

---

## 5. The hard part: the ML model

Python loads `.joblib` files (pickled scikit-learn + XGBoost). **Rust cannot read pickle/joblib.** Do this instead:

### Step A: export once, in Python (a one-time script)
1. Load the XGBoost model and save it as XGBoost's own JSON: `model.get_booster().save_model("landslide_model.json")`.
2. Export the preprocessor to JSON: for each numeric column the scaler `mean_` and `scale_` (if a `StandardScaler` is used), and for categorical columns the category lists in order. The final feature order is already in `backend/ml/models/model_metadata.json` → `transformed_feature_names` (47 features). Use it as the source of truth.
3. Generate **golden test vectors**: 50 to 100 input rows (including edge cases) with the exact Python outputs for probability/hazard index and the SHAP contributions (`booster.predict(DMatrix(X), pred_contribs=True)`). Save to `golden_vectors.json`.

### Step B: implement in Rust (`src/ml/`)
- `preprocess.rs`: scale numerics, one-hot categoricals, bool → 0/1, in the exact column order of `transformed_feature_names`. Unknown category → all zeros (sklearn `handle_unknown="ignore"` behaviour; verify against your preprocessor).
- `tree.rs`: parse the XGBoost JSON trees and walk them (sum leaf values + base score, then sigmoid for binary logistic). Handle missing values (default direction) and the `base_score`.
- `shap.rs`: implement TreeSHAP (path-dependent) to replace `pred_contribs`.
- `fos.rs`: direct math port of `compute_geotechnical_fos` (infinite-slope Factor of Safety with IS 1893 seismic coefficient). This is plain arithmetic.

### Step C: prove it matches
A test that loads `golden_vectors.json` and asserts every Rust output equals the Python output within `1e-5` (SHAP within `1e-4`). **If this test is red, nothing else in the project is trustworthy**, so this is the most important test in the migration.

### Fallback options if Step B is too heavy
- Use a crate that loads XGBoost models (e.g. the `xgboost` crate, which binds the C library): easier, but needs a C toolchain and can fail to build on Windows/Render.
- Or temporarily keep the Python model as a tiny sidecar HTTP service and call it from Rust. It works, but the result is not pure Rust.

> Reminder from your own README: the model is trained on **synthetic data**, so its output is an uncalibrated hazard index and not a real probability. The port must keep that wording.

---

## 6. File-by-file conversion map

| Python file | Rust file | Notes |
|---|---|---|
| `main.py` | `main.rs`, `state.rs` | lifespan → startup/shutdown in `main`; keep-alive ping → `tokio::spawn` loop (only when `ENABLE_KEEP_ALIVE`) |
| `core/config.py` | `config.rs` | same env names; keep `postgres://` → normalised URL logic and `cors_origin_list`; keep `SOURCE_CADENCE` table and freshness multipliers (1,2,6) |
| `core/database.py` | `state.rs` (`PgPool`) | |
| `core/freshness.py` | `core/freshness.rs` | FRESH/RECENT/AGING/STALE/OFFLINE tiers |
| `core/mode.py` | `core/mode.rs` | production vs demo |
| `core/security.py` | `core/security.rs` | `X-API-Key` extractor |
| `core/rate_limit.py` | `core/rate_limit.rs` | sliding window per IP |
| `models/db_models.py` | `models/db.rs` + `migrations/` | 14 tables: states, districts, grid_cells, data_sources, source_health, weather_observations, satellite_observations, hazard_events, model_versions, risk_assessments, predictions, alerts, subscribers, reports |
| `models/schema.py` | `models/schema.rs` | `#[derive(Serialize, Deserialize)]`; keep field names with `#[serde(rename = "...")]` where needed |
| `alembic/versions/*` (4 files) | `migrations/0001_*.sql` | translate schema state after the 4th migration, not each step |
| `api/routes.py` | `api/routes.rs` | 38 KB, split into modules if needed |
| `api/assistant.py` | `api/assistant.rs` | |
| `services/ml_service.py` | `ml/*` + `services/ml_service.rs` | predict, simulate_scenario, simulate_interactive, model info |
| `services/weather_service.py`, `weather_reconciliation.py` | same names `.rs` | priority arbitration MOSDAC → GPM → Open-Meteo; ASI = Σ 0.85^k · R_k over 10 days |
| `services/satellite_service.py` | `satellite_service.rs` | |
| `services/alert_service.py` | `alert_service.rs` | dedupe, cooldown, escalation |
| `services/evacuation_service.py` + `data/safe_shelters.json` | `evacuation_service.rs` | |
| `services/notification_service.py` | `notification_service.rs` | Twilio via REST; demo mode default; E.164 validation; masked numbers |
| `services/report_service.py` | `report_service.rs` | PDF generation |
| `services/assistant_service.py` (52 KB) | `assistant_service.rs` (split into `assistant/tools.rs`, `assistant/gemini.rs`, `assistant/openai.rs`, `assistant/fallback.rs`) | **port last**; keep the grounded offline fallback working with no API key |
| `services/db_seeder.py` | `bin/seed.rs` (`cargo run --bin seed`) | seeds 788 districts from `lgd_administrative_units.json` |
| `ingestion/base.py, registry.py, rate_limiter.py, scheduler.py` | `ingestion/*.rs` | `trait DataSource` with `async fn run_cycle()`; unverified sources blocked from scheduling |
| `ingestion/sources/*` (open_meteo, nasa_gpm, mosdac_insat3d, usgs_earthquake, copernicus_sentinel) | `ingestion/sources/*.rs` | |
| `demo/fake_satellite.py` | `demo/fake_satellite.rs` | only used in demo mode |
| `tests/*.py` (11 files) | `tests/*.rs` | see Section 8 |
| `run_system.py` | `README` command or `Makefile` / `justfile` | starts Rust API + `npm run dev` |

---

## 7. Phases (do them in this order; each ends with a green gate)

**The gate (run after every phase and after every file):**
```bash
cargo fmt --all
cargo check --all-targets
cargo clippy --all-targets -- -D warnings
cargo test
```
All four must pass with **0 errors and 0 warnings** before moving on.

| Phase | Goal | Done when |
|---|---|---|
| 0 | Install Rust, `cargo new`, add crates, create folders | gate passes on empty project |
| 1 | Record Python API responses into `tests/fixtures/` (contract baseline) | fixture files exist for every GET endpoint |
| 2 | `config.rs`, `error.rs`, `state.rs`, `core/*` | unit tests for freshness, mode, security, rate limit pass |
| 3 | `schema.rs` + DB `migrations/` + `db.rs` + seeder | `cargo run --bin seed` loads 788 districts |
| 4 | ML export (Python) + `ml/*` in Rust | **golden vector test passes** |
| 5 | Pure services: weather_reconciliation, alert, evacuation, FoS, report/PDF | unit tests pass |
| 6 | HTTP routes (all except assistant), CORS, headers, SSE | contract tests match fixtures |
| 7 | Ingestion framework + 5 sources + scheduler | mocked-HTTP tests pass |
| 8 | notification service + assistant service | fallback works with no API key |
| 9 | Full run with the React frontend; delete nothing until this works | dashboard loads with no console errors |

---

## 8. Test conversion (pytest → cargo test)

| Python test | What it protects | Rust approach |
|---|---|---|
| `test_contract_api.py` | API shape | compare Rust JSON to `tests/fixtures/*.json` (check keys and types, not live values) |
| `test_m0_no_fabrication.py` | no invented data when sources are down | same scenarios, assert `null`/error states |
| `test_security_hardening.py` | admin key, rate limit, CORS, masking | `tower::ServiceExt::oneshot` against the router |
| `test_database.py` | schema and seeding | `#[sqlx::test]` |
| `test_ingestion_framework.py`, `test_weather_ingestion.py`, `test_weather_service.py` | ingestion, arbitration | mock HTTP with `wiremock` |
| `test_assistant.py` | assistant tools/fallback | unit tests on fallback path |
| `test_fixes_regression.py`, `test_memory_optimizations.py`, `test_symposium_features.py` | regressions | port case by case |

---

## 9. Deployment notes (Render / Docker)

- Release binary: `cargo build --release` → `target/release/landsafe-rs`. Use a multi-stage Dockerfile (`rust:slim` builder → `debian:bookworm-slim` runtime) and cache dependencies with `cargo-chef`.
- Copy `data/` and `models/` into the image. Read their paths from env vars, not relative to the source file.
- Rust uses far less memory than the Python version, which fits comfortably within the Render free tier.
- Update `frontend/vercel.json` / API base URL only if the backend hostname changes.
