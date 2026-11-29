"""Scores several Y2 prediction files ($PROP/pred/<name>.parquet) on y2_rows.parquet against S,
with paired route and stretch bootstrap intervals on each delta (eval/bus/common.compare), and
the breakdowns by class, period, distance to the nearest trained stretch, and corridor-likeness.
score.py stays the contract (every file here was also run through it); this only adds the
deltas against S, which score.py doesn't print (it compares with F).

Usage: compare.py NAME [NAME ...] [--ref S|NAME] [--out FILE] [--B 200]
"""
import argparse
import sys

import numpy as np
import pyarrow.parquet as pq

from lib import CLASSES, PERIODS, PROP, Data, extra_breakdowns, y2_rows
from common import Tee, breakdown, compare, period

ap = argparse.ArgumentParser()
ap.add_argument("names", nargs="+")
ap.add_argument("--out", default="compare")
ap.add_argument("--B", type=int, default=200)
ap.add_argument("--ref", default="S", help="the predictor deltas are taken against (S or one of NAME)")
args = ap.parse_args()
sys.stdout = Tee(f"{PROP}/{args.out}.txt")
rows = y2_rows()
key = lambda t: ((t["fold"].to_numpy() * 100000 + t["stretch_id"].to_numpy()) * 3 + t["day_type"].to_numpy()) * 24 + t["hour"].to_numpy()
rk = key(rows)
preds = {"S": rows["pred_S"].to_numpy()}
for n in args.names:
    p = pq.read_table(f"{PROP}/pred/{n}.parquet").to_pandas()
    pk = key(p)
    o = np.argsort(pk)
    j = o[np.searchsorted(pk[o], rk)]
    assert (pk[j] == rk).all(), n
    preds[n] = p["pred_s"].to_numpy()[j]
    assert np.isfinite(preds[n]).all(), n
w, t, v = rows["n"].to_numpy().astype(float), rows["target_s"].to_numpy(), rows["var_s2"].to_numpy()
cl = {"route": rows["route_id"].to_numpy(), "stretch": rows["stretch_id"].to_numpy()}
print(f"{len(w)} Y2 rows, {int(w.sum())} passages; deltas against {args.ref} in percentage points, 95% paired bootstrap")
compare(preds, t, w, cl, args.ref, v=v, B=args.B)
nl = ~rows["bus_lane"].to_numpy()
print("\nwithout bus-lane stretches")
compare({k: p[nl] for k, p in preds.items()}, t[nl], w[nl], {k: c[nl] for k, c in cl.items()}, args.ref, v=v[nl], B=args.B)
print("\nby road class (med / mape / bias / xrmse)")
breakdown(preds, t, w, np.array([CLASSES.index(x) for x in rows["road_class"]]), CLASSES, "class", v=v)
print("\nby period")
dt = rows["day_type"].to_numpy()
breakdown(preds, t, w, period(np.where(dt == 1, 6, np.where(dt == 2, 7, 1)), rows["hour"].to_numpy()), PERIODS, "period", v=v)
extra_breakdowns(rows, preds, Data().st)
