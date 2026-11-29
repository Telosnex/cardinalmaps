"""Supplement to xcity.py report: the same comparisons without bus-lane rows (Metro Transit has
many: busways and bus-on-shoulder motorways), and by class for the calibrated cross models
(calibration from every route outside the test fold), from xcity.py fit's predictions.

Usage: xcity_extra.py
"""
import os
import sys

import numpy as np
import pyarrow.parquet as pq

from lib import PROP
from xlib import CLASSES, Region, calibrate
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "bus"))
from common import Tee, breakdown, compare  # noqa: E402

X = f"{PROP}/x"
sys.stdout = Tee(f"{X}/xcity_extra.txt")
for tn in ("mt", "kcm"):
    T = Region(tn)
    P = pq.read_table(f"{X}/{tn}_preds.parquet").to_pandas()
    pr = {k: P[k].to_numpy() for k in ("S_c", "G_road_c", "G_rbo_c", "S_x", "G_road_x", "G_rbo_x", "G_rbo_pool")}
    for base in ("S_x", "G_rbo_x"):
        for kind in ("scalar", "cell"):
            out = np.full(T.n, np.nan)
            for f in range(5):
                tf = T.test_fold == f
                cal = (T.fold != f) & ~T.lane
                out[tf] = pr[base][tf] * calibrate(pr[base], T, cal, kind)[tf]
            pr[f"{base}+{kind}"] = out
    te = (T.test_fold >= 0) & ~T.lane
    sub = {k: p[te] for k, p in pr.items()}
    print(f"\n######## {tn}, own route holdout test rows without bus lane: {te.sum()} cells, {int(T.w[te].sum())} passages")
    compare(sub, T.y[te], T.w[te], {"route": T.route[te]}, "G_rbo_c", v=T.v[te], B=200)
    print("\nby class, all test rows (incl. bus lane)")
    ta = T.test_fold >= 0
    breakdown({k: pr[k][ta] for k in ("G_rbo_c", "G_rbo_x", "G_rbo_x+scalar", "G_rbo_x+cell", "G_rbo_pool")}, T.y[ta], T.w[ta], T.cls[ta], CLASSES, "class", v=T.v[ta])
    print(f"bus-lane share of test passages: {T.w[ta & T.lane].sum() / T.w[ta].sum():.1%}")
