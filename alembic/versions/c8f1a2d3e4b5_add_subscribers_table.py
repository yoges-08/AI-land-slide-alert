"""add_subscribers_table

Revision ID: c8f1a2d3e4b5
Revises: b7e29184c201
Create Date: 2026-12-05 12:00:00.000000

"""
from typing import Sequence, Union
from alembic import op
import sqlalchemy as sa


# revision identifiers, used by Alembic.
revision: str = 'c8f1a2d3e4b5'
down_revision: Union[str, Sequence[str], None] = 'b7e29184c201'
branch_labels: Union[str, Sequence[str], None] = None
depends_on: Union[str, Sequence[str], None] = None


def upgrade() -> None:
    op.create_table(
        'subscribers',
        sa.Column('id', sa.BigInteger().with_variant(sa.Integer(), 'sqlite'), primary_key=True, autoincrement=True),
        sa.Column('phone_number', sa.String(length=20), nullable=False),
        sa.Column('district', sa.String(length=100), nullable=False, server_default='All Districts'),
        sa.Column('name', sa.String(length=100), nullable=False, server_default='Citizen'),
        sa.Column('is_active', sa.Boolean(), nullable=False, server_default=sa.true()),
        sa.Column('subscribed_at', sa.DateTime(timezone=True), nullable=True),
    )
    op.create_index(op.f('ix_subscribers_phone_number'), 'subscribers', ['phone_number'], unique=True)
    op.create_index(op.f('ix_subscribers_is_active'), 'subscribers', ['is_active'], unique=False)


def downgrade() -> None:
    op.drop_index(op.f('ix_subscribers_is_active'), table_name='subscribers')
    op.drop_index(op.f('ix_subscribers_phone_number'), table_name='subscribers')
    op.drop_table('subscribers')
