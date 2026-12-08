"""align_schema_with_models

Revision ID: d9a3b4c5e6f7
Revises: c8f1a2d3e4b5
Create Date: 2026-12-08 21:58:00.000000

"""
from typing import Sequence, Union

from alembic import context, op
import sqlalchemy as sa


# revision identifiers, used by Alembic.
revision: str = "d9a3b4c5e6f7"
down_revision: Union[str, Sequence[str], None] = "c8f1a2d3e4b5"
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None

_WEATHER_UQ_COLS = ["district_id", "source_id", "observation_time", "is_forecast"]


def _inspect_schema():
    """Return (offline, tables, inspector) safely across online and --sql modes."""
    if context.is_offline_mode():
        return True, set(), None
    bind = op.get_bind()
    inspector = sa.inspect(bind)
    return False, set(inspector.get_table_names()), inspector


def _columns_of(inspector, table: str) -> dict[str, dict]:
    return {col["name"]: col for col in inspector.get_columns(table)}


def _has_unique(inspector, table: str, constraint_name: str) -> bool:
    uqs = {uc.get("name") for uc in inspector.get_unique_constraints(table)}
    idxs = {idx.get("name") for idx in inspector.get_indexes(table)}
    return constraint_name in uqs or constraint_name in idxs


def upgrade() -> None:
    offline, tables, inspector = _inspect_schema()

    # 1. states.geom
    if offline or "states" in tables:
        state_cols = {} if offline else _columns_of(inspector, "states")
        if offline or "geom" not in state_cols:
            op.add_column("states", sa.Column("geom", sa.Text(), nullable=True))

    # 2. districts.geom & districts.centroid
    if offline or "districts" in tables:
        dist_cols = {} if offline else _columns_of(inspector, "districts")
        if offline or "geom" not in dist_cols:
            op.add_column("districts", sa.Column("geom", sa.Text(), nullable=True))
        if offline or "centroid" not in dist_cols:
            op.add_column("districts", sa.Column("centroid", sa.Text(), nullable=True))

    # 3. grid_cells
    if offline or "grid_cells" not in tables:
        op.create_table(
            "grid_cells",
            sa.Column("id", sa.Integer(), nullable=False),
            sa.Column("district_id", sa.Integer(), nullable=False),
            sa.Column("cell_code", sa.String(length=50), nullable=False),
            sa.Column("resolution_m", sa.Float(), nullable=True),
            sa.Column("elevation_m", sa.Float(), nullable=True),
            sa.Column("slope_deg", sa.Float(), nullable=True),
            sa.Column("geom", sa.Text(), nullable=True),
            sa.ForeignKeyConstraint(["district_id"], ["districts.id"], ondelete="CASCADE"),
            sa.PrimaryKeyConstraint("id"),
        )
        op.create_index(op.f("ix_grid_cells_id"), "grid_cells", ["id"], unique=False)
        op.create_index(op.f("ix_grid_cells_district_id"), "grid_cells", ["district_id"], unique=False)
        op.create_index(op.f("ix_grid_cells_cell_code"), "grid_cells", ["cell_code"], unique=True)

    # 4. reports
    if offline or "reports" not in tables:
        op.create_table(
            "reports",
            sa.Column(
                "id",
                sa.BigInteger().with_variant(sa.Integer(), "sqlite"),
                primary_key=True,
                autoincrement=True,
            ),
            sa.Column("scope", sa.String(length=20), nullable=False),
            sa.Column("scope_id", sa.Integer(), nullable=True),
            sa.Column("title", sa.String(length=200), nullable=False),
            sa.Column("generated_at", sa.DateTime(timezone=True), nullable=True),
            sa.Column("report_data", sa.JSON(), nullable=False),
            sa.Column("pdf_path", sa.String(length=255), nullable=True),
            sa.Column("disclaimer", sa.Text(), nullable=False),
        )
        op.create_index(op.f("ix_reports_generated_at"), "reports", ["generated_at"], unique=False)

    # 5. model_versions
    if offline or "model_versions" in tables:
        mv_cols = {} if offline else _columns_of(inspector, "model_versions")
        if offline or "name" not in mv_cols:
            op.add_column(
                "model_versions",
                sa.Column("name", sa.String(length=100), nullable=False, server_default=""),
            )
        if offline or "hazard_type" not in mv_cols:
            op.add_column(
                "model_versions",
                sa.Column("hazard_type", sa.String(length=50), nullable=False, server_default="Landslide"),
            )
        if offline or "description" not in mv_cols:
            op.add_column("model_versions", sa.Column("description", sa.Text(), nullable=True))
        if offline or "trained_at" not in mv_cols:
            op.add_column("model_versions", sa.Column("trained_at", sa.DateTime(timezone=True), nullable=True))
        if offline or "features_used" not in mv_cols:
            op.add_column("model_versions", sa.Column("features_used", sa.JSON(), nullable=True))
        if offline or "is_active" not in mv_cols:
            op.add_column(
                "model_versions",
                sa.Column("is_active", sa.Boolean(), nullable=True, server_default=sa.true()),
            )

        legacy_required = [
            ("model_type", sa.String(length=50)),
            ("version_tag", sa.String(length=50)),
            ("algorithm", sa.String(length=100)),
        ]
        to_relax = [
            (col_name, col_type)
            for col_name, col_type in legacy_required
            if offline or (col_name in mv_cols and not mv_cols[col_name].get("nullable", True))
        ]
        if to_relax:
            with op.batch_alter_table("model_versions") as batch_op:
                for col_name, col_type in to_relax:
                    batch_op.alter_column(col_name, existing_type=col_type, nullable=True)

    # 6. weather_observations
    if offline or "weather_observations" in tables:
        wo_cols = {} if offline else _columns_of(inspector, "weather_observations")
        if offline or "ingestion_time" not in wo_cols:
            op.add_column(
                "weather_observations",
                sa.Column("ingestion_time", sa.DateTime(timezone=True), nullable=True),
            )
        if offline or "antecedent_saturation_index" not in wo_cols:
            op.add_column(
                "weather_observations",
                sa.Column("antecedent_saturation_index", sa.Float(), nullable=True),
            )
        if offline or not _has_unique(inspector, "weather_observations", "uq_district_weather_slot"):
            with op.batch_alter_table("weather_observations") as batch_op:
                batch_op.create_unique_constraint("uq_district_weather_slot", _WEATHER_UQ_COLS)


def downgrade() -> None:
    offline, tables, inspector = _inspect_schema()

    if offline or "weather_observations" in tables:
        wo_cols = {} if offline else _columns_of(inspector, "weather_observations")
        if offline or _has_unique(inspector, "weather_observations", "uq_district_weather_slot"):
            with op.batch_alter_table("weather_observations") as batch_op:
                batch_op.drop_constraint("uq_district_weather_slot", type_="unique")
        if offline or "antecedent_saturation_index" in wo_cols:
            op.drop_column("weather_observations", "antecedent_saturation_index")
        if offline or "ingestion_time" in wo_cols:
            op.drop_column("weather_observations", "ingestion_time")

    if offline or "model_versions" in tables:
        mv_cols = {} if offline else _columns_of(inspector, "model_versions")
        for col_name in ("is_active", "features_used", "trained_at", "description", "hazard_type", "name"):
            if offline or col_name in mv_cols:
                op.drop_column("model_versions", col_name)

    if offline or "reports" in tables:
        op.drop_index(op.f("ix_reports_generated_at"), table_name="reports")
        op.drop_table("reports")

    if offline or "grid_cells" in tables:
        op.drop_index(op.f("ix_grid_cells_cell_code"), table_name="grid_cells")
        op.drop_index(op.f("ix_grid_cells_district_id"), table_name="grid_cells")
        op.drop_index(op.f("ix_grid_cells_id"), table_name="grid_cells")
        op.drop_table("grid_cells")

    if offline or "districts" in tables:
        dist_cols = {} if offline else _columns_of(inspector, "districts")
        if offline or "centroid" in dist_cols:
            op.drop_column("districts", "centroid")
        if offline or "geom" in dist_cols:
            op.drop_column("districts", "geom")

    if offline or "states" in tables:
        state_cols = {} if offline else _columns_of(inspector, "states")
        if offline or "geom" in state_cols:
            op.drop_column("states", "geom")
