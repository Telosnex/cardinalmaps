"""Planted-effect check: one route made persistently 15% slower on a random half of its segments.

The route is the median, by passages there, of the routes with >= 40 units on segments other
routes also run. Every passage of its units on the planted segments, training and held-out,
has `unflagged_s` x 1.15. One leave-one-week-out fold (the middle one), no inner CV.

Checks (the script fails otherwise), as the change in bias from the plant (after - before,
the same held-out cells, own >= 10 training passages, segment cells other units share):
- `eb` and `ebo` keep the planted route's own level: they move by < 2 points, as `own` (0);
- `pool` does not: it moves by more than -3 points (it averages the plant with the other routes);
- other routes on planted segments: `pool` moves up (contamination), `eb` / `ebo` by < 1 point.
Prints biases (and xrmse) per predictor for: planted route on planted / unplanted segments,
and other routes on planted segments, before and after the plant.

Usage: plant.py [seed]   (ROAD_POOLING selects the agency's directory)
"""
import sys

import numpy as np

import rp

seed = int(sys.argv[1]) if len(sys.argv) > 1 else 7
OUT = rp.out_dir()
sys.stdout = rp.Tee(f"{OUT}/plant.txt")
D = rp.Data()
rng = np.random.default_rng(seed)
route = D.U["route"].astype(np.int64)
nroutes = np.bincount(np.unique(D.useg * 100000 + route) // 100000, minlength=D.ns)
shared_units = nroutes[D.useg] >= 2
cnt = np.bincount(route[shared_units], minlength=route.max() + 1)
npass = np.bincount(D.unit, minlength=D.nu)
pas = np.bincount(route[shared_units], npass[shared_units], minlength=route.max() + 1)
# Among routes on >= 40 shared segments, the median by passages there: neither a trunk line
# that dominates every segment it runs nor a token route.
cand = np.nonzero(cnt >= 40)[0]
cand = cand[np.argsort(pas[cand])]
R = int(cand[len(cand) // 2])
segs = np.unique(D.useg[(route == R) & shared_units])
planted = np.zeros(D.ns, bool)
planted[rng.choice(segs, len(segs) // 2, replace=False)] = True
print(f"route code {R}: {cnt[R]} units on shared segments, {len(segs)} segments, planted {planted.sum()}")
unit_planted = (route == R) & planted[D.useg]
pm = unit_planted[D.unit]
u2 = D.u * np.where(pm, 1.15, 1.0)
print(f"planted passages {pm.sum()} ({pm.mean():.2%})")
w = D.folds[len(D.folds) // 2]
tr = D.ok & (D.week != w)
te = D.ok & (D.week == w)
res = {}
for name, uu in (("before", D.u), ("after", u2)):
    M = rp.Model(D, tr, uu)
    T = rp.Targets(D, te, uu)
    P = M.predict(T.cells)
    res[name] = (T, M, P)
    print(f"{name}: k {M.k:.2f}, k_f {M.k_f:.1f}, k_g {M.k_g:.2f}")
T0 = res["before"][0]
assert (res["after"][0].cells == T0.cells).all()
unit = T0.cells // 72
names = ["own", "pool", "corr", "eb", "off", "ebo"]
groups = {
    "route, planted segs": (route[unit] == R) & planted[D.useg[unit]],
    "route, unplanted segs": (route[unit] == R) & ~planted[D.useg[unit]],
    "other routes, planted segs": (route[unit] != R) & planted[D.useg[unit]],
}
out = {}
for gname, gm in groups.items():
    for name in ("before", "after"):
        T, M, P = res[name]
        m = gm & (M.N[T.cells] >= rp.MIN_TRAIN) & np.isfinite(P["pool_xself"])
        line = f"{gname:<28}{name:<8}cells {m.sum():>6}  "
        for k in names:
            sc = rp.score(P[k][m], T.target[m], T.n[m], np.nan_to_num(T.v[m]))
            out[(gname, name, k)] = sc[2]
            line += f"{k} {100 * sc[2]:+6.2f}/{100 * sc[4]:5.1f}  "
        print(line)
print("(bias % / xrmse %, own >= 10 training passages, shared segment cells)")
rho = res["after"][1].rho
rb = res["before"][1].rho
print(f"rho of planted units: before {np.median(rb[unit_planted]):.3f}, after {np.median(rho[unit_planted]):.3f} (median)")
fail = []
d = lambda g, k: out[(g, "after", k)] - out[(g, "before", k)]
for k in ("eb", "ebo"):
    if abs(d("route, planted segs", k)) > 0.02:
        fail.append(f"{k} moved {d('route, planted segs', k):+.3f} on the planted route")
    if abs(d("other routes, planted segs", k)) > 0.01:
        fail.append(f"{k} moved {d('other routes, planted segs', k):+.3f} on other routes")
if d("route, planted segs", "pool") > -0.03:
    fail.append(f"pool keeps the plant (moved {d('route, planted segs', 'pool'):+.3f})")
if d("other routes, planted segs", "pool") <= 0:
    fail.append("pool on other routes did not move up")
for g in groups:
    print(f"moved by the plant, {g}: " + "  ".join(f"{k} {100 * d(g, k):+.2f}" for k in names))
print("FAIL: " + "; ".join(fail) if fail else "plant check passed")
if fail:
    sys.exit(1)
