"""Score a model's predictions on the fixed Y1 or Y2 rows, next to the baselines, with paired
bootstrap intervals. See README.md for the contract.

Y1 (temporal, leave one week out): predictions keyed (stretch_id, day, hour) for every row of
y1_rows.parquet; Y2 (route holdout): keyed (fold, stretch_id, day_type, hour) for every row of
y2_rows.parquet. Either way one column `pred_s`, the predicted mean `unflagged_s` per passage.
The task is told apart by the key columns. A prediction file that misses rows is refused
unless --allow-missing (then every predictor is scored on the covered rows only, and the
coverage is printed first).

Usage: score.py <predictions.parquet> [--name NAME] [--allow-missing] [--B 200]
"""
import argparse
import sys

import numpy as np
import pyarrow.parquet as pq

from common import CLASSES, EVAL, PERIODS, breakdown, compare, period

ap = argparse.ArgumentParser()
ap.add_argument("predictions")
ap.add_argument("--name", default="model")
ap.add_argument("--allow-missing", action="store_true")
ap.add_argument("--B", type=int, default=200)
args = ap.parse_args()

pred_t = pq.read_table(args.predictions)
cols = set(pred_t.column_names)
if {"stretch_id", "day", "hour", "pred_s"} <= cols:
    task, keys, rows_path, ref = "y1", ["stretch_id", "day", "hour"], f"{EVAL}/y1_rows.parquet", "base"
elif {"fold", "stretch_id", "day_type", "hour", "pred_s"} <= cols:
    task, keys, rows_path, ref = "y2", ["fold", "stretch_id", "day_type", "hour"], f"{EVAL}/y2_rows.parquet", "F"
else:
    sys.exit("predictions need (stretch_id, day, hour, pred_s) for Y1 or (fold, stretch_id, day_type, hour, pred_s) for Y2")
rows = pq.read_table(rows_path)


def combined(t):
    k = np.zeros(t.num_rows, np.int64)
    for c, mul in zip(keys, ([100, 1 << 20, 80 * 4, 24] if task == "y2" else [1 << 20, 80, 24])):
        k = k * mul + t.column(c).to_numpy().astype(np.int64)
    return k


rk = combined(rows)
pk = combined(pred_t)
pv = pred_t.column("pred_s").to_numpy().astype(float)
if len(np.unique(pk)) != len(pk):
    sys.exit("duplicate keys in the predictions")
o = np.argsort(pk)
j = np.minimum(np.searchsorted(pk[o], rk), len(pk) - 1)
hit = pk[o][j] == rk
pred = np.where(hit, pv[o][j], np.nan)
have = hit & np.isfinite(pred)
print(f"{task}: {len(rk)} rows, {have.sum()} predicted ({have.mean():.2%}), {len(pk) - hit.sum()} extra prediction rows ignored")
if not have.all():
    if not args.allow_missing:
        sys.exit("some rows have no finite prediction; pass --allow-missing to score the covered rows only")
    print("scoring the covered rows only: the baselines below are on the same rows")

R = {c: rows.column(c).to_numpy() for c in rows.column_names}
R = {c: (v[have] if hasattr(v, "__len__") and len(v) == len(have) else v) for c, v in R.items()}
pred = pred[have]
baselines = {c[5:]: R[c].astype(float) for c in R if c.startswith("pred_")}
if task == "y1":
    baselines = {k: baselines[k] for k in ("base", "base_smooth", "q15_smooth", "dow_shrunk") if k in baselines}
preds = {**baselines, args.name: pred}
w, t, v = R["n"].astype(float), R["target_s"].astype(float), R["var_s2"].astype(float)
if task == "y1":
    clusters = {"week": R["fold"], "stretch": R["stretch_id"]}
    P_st = pq.read_table(f"{EVAL}/stretches.parquet")
    cls = P_st.column("class_code").to_numpy()[R["stretch_id"]]
    lane = P_st.column("bus_lane").to_numpy(zero_copy_only=False)[R["stretch_id"]].astype(bool)
    per = period(R["dow"], R["hour"])
else:
    clusters = {"route": R["route_id"], "stretch": R["stretch_id"]}
    cls = np.array([CLASSES.index(x) for x in R["road_class"]])
    lane = R["bus_lane"].astype(bool)
    per = period(np.where(R["day_type"] == 1, 6, np.where(R["day_type"] == 2, 7, 1)), R["hour"])
print(f"{len(w)} cells, {int(w.sum())} passages. Metrics in %, deltas against {ref} with 95% paired bootstrap intervals")
compare(preds, t, w, clusters, ref, v=v, B=args.B)
print("\nwithout bus-lane stretches")
nl = ~lane
compare({k: p[nl] for k, p in preds.items()}, t[nl], w[nl], {k: c[nl] for k, c in clusters.items()}, ref, v=v[nl], B=args.B)
print("\nby road class (med / mape / bias / xrmse)")
breakdown(preds, t, w, cls, CLASSES, "class", v=v)
print("\nby period")
breakdown(preds, t, w, per, PERIODS, "period", v=v)
print("\nbus lane")
breakdown(preds, t, w, lane.astype(int), ["no bus lane", "bus lane"], "lane", v=v)
