"""LANDSAFE-NER backend package initialization.

Configure conservative thread-pool and allocator limits before scientific libraries
(numpy, pandas, scikit-learn, xgboost) initialize so multi-core container hosts
stay comfortably within Render's 512 MB Free Tier RAM budget.
"""
import os

os.environ.setdefault("OMP_NUM_THREADS", "1")
os.environ.setdefault("OPENBLAS_NUM_THREADS", "1")
os.environ.setdefault("MKL_NUM_THREADS", "1")
os.environ.setdefault("NUMEXPR_NUM_THREADS", "1")
os.environ.setdefault("MALLOC_ARENA_MAX", "2")
