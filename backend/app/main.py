import asyncio
import gc
import logging
import os
from contextlib import asynccontextmanager

import httpx
from fastapi import FastAPI, Request

from backend.app.api.routes import router as api_router
from backend.app.core.config import ADVISORY_NOTICE, settings
from backend.app.core.database import engine, init_db
from backend.app.core.mode import DEMO_LABEL, is_demo
from backend.app.ingestion.scheduler import ingestion_scheduler
from backend.app.services.ml_service import load_ml_assets

logger = logging.getLogger(__name__)


async def _keep_alive(base_url: str):
    """Background task to self-ping every 10 minutes to prevent Render free instance sleeping."""
    health_url = f"{base_url.rstrip('/')}/health"
    while True:
        await asyncio.sleep(600)  # 10 minutes
        try:
            async with httpx.AsyncClient(timeout=8.0) as client:
                await client.get(health_url)
        except Exception:
            pass


@asynccontextmanager
async def lifespan(app: FastAPI):
    logger.info("[LANDSAFE-NER] starting in %s mode", settings.LANDSAFE_MODE)
    if is_demo():
        logger.warning("[LANDSAFE-NER] DEMO MODE — every response carries %s", DEMO_LABEL)
    try:
        init_db()             # creates any missing tables (idempotent), e.g. subscribers
    except Exception as exc:
        logger.error("[LANDSAFE-NER] init_db failed: %s", exc)
    load_ml_assets()          # real infrastructure, kept (defect 6)
    logger.info("[LANDSAFE-NER] model and SHAP explainer configured (UNCALIBRATED, lazy SHAP)")
    if settings.SCHEDULER_AUTOSTART:
        ingestion_scheduler.start()
        jobs = ingestion_scheduler.get_jobs_status()
        logger.info("[LANDSAFE-NER] Ingestion scheduler started with %d jobs: %s",
                    len(jobs), [j.get("name") or j.get("id") for j in jobs])

    keep_alive_task = (
        asyncio.create_task(_keep_alive(settings.SELF_PING_URL))
        if (settings.ENABLE_KEEP_ALIVE and settings.SELF_PING_URL)
        else None
    )
    gc.collect()

    yield

    if keep_alive_task:
        keep_alive_task.cancel()
    if ingestion_scheduler.is_running:
        ingestion_scheduler.shutdown()
        logger.info("[LANDSAFE-NER] Ingestion scheduler stopped")

    # Cleanly close shared HTTP clients on shutdown
    from backend.app.services import satellite_service, weather_service
    if weather_service._SHARED_WEATHER_CLIENT and not weather_service._SHARED_WEATHER_CLIENT.is_closed:
        try:
            await weather_service._SHARED_WEATHER_CLIENT.aclose()
        except Exception:
            pass
    weather_service._SHARED_WEATHER_CLIENT = None
    weather_service._SHARED_WEATHER_LOOP = None
    if satellite_service._SHARED_SAT_CLIENT and not satellite_service._SHARED_SAT_CLIENT.is_closed:
        try:
            await satellite_service._SHARED_SAT_CLIENT.aclose()
        except Exception:
            pass
    satellite_service._SHARED_SAT_CLIENT = None
    satellite_service._SHARED_SAT_LOOP = None
    logger.info("[LANDSAFE-NER] shutting down")


app = FastAPI(
    title=settings.PROJECT_NAME,
    description=(
        "Advisory landslide and multi-hazard monitoring for Northeast India. "
        "Not an official warning system — IMD, NDMA and NCS are the sole authorities."
    ),
    version="0.1.0",
    lifespan=lifespan,
)

# M0, defect 7: the baseline used allow_origins=["*"] with allow_credentials=True.
# That combination is a real security gap and is additionally rejected outright
# by browsers, so it never worked as intended either. Origins now come from
# config/.env. Auth on write endpoints lands in M11.
from fastapi.middleware.cors import CORSMiddleware  # noqa: E402

app.add_middleware(
    CORSMiddleware,
    allow_origins=settings.cors_origin_list,
    allow_origin_regex=settings.CORS_ORIGIN_REGEX or None,
    allow_credentials=False,
    allow_methods=["GET", "POST", "OPTIONS", "HEAD"],
    allow_headers=["*"],
)


@app.middleware("http")
async def add_advisory_headers(request: Request, call_next):
    response = await call_next(request)
    response.headers["X-LANDSAFE-Advisory"] = (
        "Advisory only. IMD, NDMA and NCS are the official authorities."
    )
    response.headers["X-LANDSAFE-Mode"] = settings.LANDSAFE_MODE
    if is_demo():
        response.headers["X-LANDSAFE-Data-Mode"] = DEMO_LABEL
    return response


app.include_router(api_router, prefix=settings.API_V1_STR)


@app.get("/")
async def root():
    return {
        "system": settings.PROJECT_NAME,
        "description": "Advisory landslide and multi-hazard monitoring, Northeast India",
        "advisory_notice": ADVISORY_NOTICE,
        "academic_prototype_disclaimer": settings.PROTOTYPE_DISCLAIMER,
        "mode": settings.LANDSAFE_MODE,
        "api_docs": "/docs",
        "api_prefix": settings.API_V1_STR,
        "status": "operational",
    }


@app.get("/health")
async def health_check():
    """Liveness plus basic readiness: database reachable and ML model loaded.

    Always HTTP 200 (so the host does not restart the service); ``status`` is
    "degraded" when a check fails.
    """
    from sqlalchemy import text
    from backend.app.services import ml_service

    try:
        with engine.connect() as conn:
            conn.execute(text("SELECT 1"))
        database_ok = True
    except Exception:
        database_ok = False
    model_ok = ml_service._LANDSLIDE_MODEL is not None

    return {
        "status": "healthy" if (database_ok and model_ok) else "degraded",
        "service": "LANDSAFE-NER API",
        "mode": settings.LANDSAFE_MODE,
        "checks": {"database": database_ok, "model_loaded": model_ok},
    }


if __name__ == "__main__":
    import uvicorn
    uvicorn.run("backend.app.main:app", host="0.0.0.0", port=8000, reload=True)
