"""Sanity check for the planted nowcast test: how strongly does live evidence respond to a planted
x1.5 slowdown 30 minutes into it, with a fast window (W = 30, k = 20) and with the fitted slow one
(W = 240, k = 320)? Separates "the evidence carries the effect" from "the tuned model damps it".

Usage:
    uv run --with numpy --with pyarrow --with scipy check_planted_response.py
"""

import numpy as np

from common import EVAL_WEEKS, Data
from q3_nowcast import plant_effect

D = Data()
eval_days = [d for d in D.days if D.week(d) in EVAL_WEEKS]
mult, events = plant_effect(D, eval_days, factor=1.5, n_events=400, minutes=60, length_m=1500)
rows = []
for ev in events:
    sl = D.day_slice(ev["day"])
    region = np.array(ev["region"])
    t = ev["start_s"] + 30 * 60
    inr = np.isin(D.sid[sl], region)
    u = D.u[sl] * mult[sl]
    c = D.c[sl] * mult[sl]
    out = D.t_out[sl]
    r = {}
    for name, W, k, val, exp in (("fast u", 30, 20, u, D.e[sl]), ("slow c", 240, 320, c, D.ec[sl])):
        m = inr & (out >= t - (W + 2) * 60) & (out < t - 120)
        r[name] = ((val[m].sum() + k) / (exp[m].sum() + k), exp[m].sum())
    rows.append(r)
for name in ("fast u", "slow c"):
    A = np.array([r[name][0] for r in rows])
    E = np.array([r[name][1] for r in rows])
    print(f"{name}: events with evidence (E >= 20 s) {100 * np.mean(E >= 20):.0f}%, "
          f"median A {np.median(A):.2f}, mean A {A.mean():.2f}, median A where E >= 60 s {np.median(A[E >= 60]):.2f}")
