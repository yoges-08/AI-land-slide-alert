"""Export flood_model.joblib (RandomForestClassifier) and model_metadata.json to pure JSON for landsafe-rs."""

from __future__ import annotations

import json
import shutil
from pathlib import Path

import joblib
import numpy as np

REPO_ROOT = Path(__file__).resolve().parent.parent.parent
SRC_MODELS = REPO_ROOT / "backend" / "ml" / "models"
OUT_MODELS = REPO_ROOT / "landsafe-rs" / "models"


def main() -> None:
    rf = joblib.load(SRC_MODELS / "flood_model.joblib")
    trees = []
    for est in rf.estimators_:
        t = est.tree_
        vals = t.value  # shape (n_nodes, 1, 2)
        leaf_probs = []
        for idx in range(t.node_count):
            counts = vals[idx][0]
            total = float(counts[0] + counts[1])
            leaf_probs.append(float(counts[1] / total) if total > 0.0 else 0.0)
        trees.append(
            {
                "children_left": [int(x) for x in t.children_left.tolist()],
                "children_right": [int(x) for x in t.children_right.tolist()],
                "feature": [int(x) for x in t.feature.tolist()],
                "threshold": [float(x) for x in t.threshold.tolist()],
                "leaf_probs": leaf_probs,
            }
        )

    golden_path = OUT_MODELS / "golden_vectors.json"
    with open(golden_path, "r", encoding="utf-8") as f:
        golden = json.load(f)

    flood_golden = []
    max_diff = 0.0
    for vec in golden["vectors"]:
        X = np.asarray([vec["transformed_features"]], dtype=np.float64)
        p_sklearn = float(rf.predict_proba(X)[0, 1])

        # Pure-float32 comparison parity check
        x32 = np.asarray(vec["transformed_features"], dtype=np.float32)
        sum_p = 0.0
        for tree in trees:
            node = 0
            while tree["children_left"][node] != -1:
                feat = tree["feature"][node]
                thresh = tree["threshold"][node]
                if float(x32[feat]) <= thresh:
                    node = tree["children_left"][node]
                else:
                    node = tree["children_right"][node]
            sum_p += tree["leaf_probs"][node]
        p_json = sum_p / len(trees)
        max_diff = max(max_diff, abs(p_sklearn - p_json))
        flood_golden.append({"id": vec["id"], "flood_proba_class_1": p_sklearn})

    out_flood = {
        "n_estimators": len(trees),
        "n_features": int(rf.n_features_in_),
        "trees": trees,
        "golden_checks": flood_golden,
    }
    with open(OUT_MODELS / "flood_model.json", "w", encoding="utf-8") as f:
        json.dump(out_flood, f)

    shutil.copy2(SRC_MODELS / "model_metadata.json", OUT_MODELS / "model_metadata.json")
    print(f"Exported {len(trees)} RF trees -> {OUT_MODELS / 'flood_model.json'}, max_diff={max_diff:.3e}")


if __name__ == "__main__":
    main()
