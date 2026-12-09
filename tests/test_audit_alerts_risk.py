"""Regression tests for alerts, risk, freshness, and simulation audit fixes."""
from datetime import datetime, timedelta, timezone

import pytest

from backend.app.core import freshness
from backend.app.services import alert_service


def test_severity_rank_includes_severe_and_extreme_escalation():
    """SEVERE and EXTREME must rank above HIGH/WARNING and not be suppressed by ADVISORY."""
    alert_service.reset_alerts()
    try:
        a1 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory", "Moderate rain"
        )
        # SEVERE must escalate over ADVISORY (not be suppressed as rank 1 <= 2)
        a2 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "SEVERE", "Severe Alert", "Heavy rain"
        )
        assert a2["id"] != a1["id"]
        assert a2["severity"] == "SEVERE"

        # EXTREME must escalate over SEVERE
        a3 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "EXTREME", "Extreme Alert", "Extreme rain"
        )
        assert a3["id"] != a2["id"]
        assert a3["severity"] == "EXTREME"

        # ADVISORY must NOT escalate over active EXTREME
        a4 = alert_service.create_alert(
            266, "Gangtok", "Sikkim", "Landslide", "ADVISORY", "Advisory 2", "Should suppress"
        )
        assert a4["id"] == a3["id"]
        assert a4["severity"] == "EXTREME"
    finally:
        alert_service.reset_alerts()
