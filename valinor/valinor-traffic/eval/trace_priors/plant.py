"""Planted-parameter checks of the estimator (asserts; run before any sweep).

Takes the real session rows of the arterial classes (their default seconds, kilometres, and
hours of week, so coverage is as sparse and uneven as the data), replaces the running seconds
with a planted model (a known shape, and per tile and class a known level and three depths)
times log-normal noise with mean 1, and checks that

1. `shape_fit` recovers the planted shape from the pooled units,
2. `fit` with no shrinkage recovers every unit's level and depths,
3. with shrinkage and a parent equal to the truth, a small sample stays at the truth,
4. a sample of PM-only sessions moves the PM depth and not the AM depth,
5. the hour tier with k = 0 reproduces the per-hour means.

Usage: plant.py [city]
"""
import sys

import numpy as np

import model
from common import ARTERIALS, OUT, Tee, load_rows

city = sys.argv[1] if len(sys.argv) > 1 else "kcm"
say = Tee(f"{OUT}/{city}/plant.txt")
rng = np.random.default_rng(1)
R = load_rows(city)
m = np.isin(R["class_code"], ARTERIALS) & ~R["lane"]
tile, cls, how = R["tile"][m], R["class_code"][m], R["how"][m].astype(int)
d, km, sess = R["default_s"][m], R["metres"][m] / 1000, R["session"][m]
tiles = np.unique(tile)
units = np.unique(tile * 10 + cls)
ui = np.searchsorted(units, tile * 10 + cls)
U = len(units)
per = model.default_periods()
P = 3

# Planted shape: a smooth weekday double peak and a weekend hump, 0 to 1 per period.
t = np.arange(168)
h, dow = t % 24, t // 24
true_shape = np.where(dow < 5, np.exp(-0.5 * ((h - 8) / 1.3) ** 2) + np.exp(-0.5 * ((h - 17) / 1.6) ** 2),
                      np.exp(-0.5 * ((h - 14) / 3) ** 2))
for p in range(P):
    true_shape[per == p] /= true_shape[per == p].max()
true_shape[true_shape < 0.02] = 0.0
L_true = rng.uniform(1.1, 1.6, U)
D_true = rng.uniform(0.1, 0.8, (U, P))
pace = model.predict(L_true, D_true, true_shape, per, P)  # [U, 168]
sigma = 0.3
s = d * pace[ui, how] * np.exp(rng.normal(-sigma**2 / 2, sigma, len(d)))


def agg(sel):
    S = np.zeros((U, 168)); Dd = np.zeros((U, 168)); K = np.zeros((U, 168))
    np.add.at(S, (ui[sel], how[sel]), s[sel])
    np.add.at(Dd, (ui[sel], how[sel]), d[sel])
    np.add.at(K, (ui[sel], how[sel]), km[sel])
    return S, Dd, K


S, Dd, K = agg(np.ones(len(d), bool))
say(f"{U} units, {len(d)} rows, {K.sum():.0f} km")

# 1. shape
shape, Rrel, r_free, a = model.shape_fit(S, Dd, per, P)
busy = Dd.sum(0) > 0
err = np.abs(shape - true_shape)[busy]
say(f"1. shape: max |error| {err.max():.3f}, mean {err.mean():.4f}")
assert err.max() < 0.08, "shape not recovered"

# 2. no shrinkage, all data, true shape
L, D, nL, nD = model.fit(S, Dd, K, true_shape, per, P, np.ones(U), np.zeros((U, P)), 0.0, 0.0)
big = nD.min(1) > 1000
eL = np.abs(L / L_true - 1)[big]
eD = np.abs(D - D_true)[big]
say(f"2. no shrinkage: level max rel error {eL.max():.4f}; depth max abs error {eD.max():.4f} "
    f"on {big.sum()} units with >= 1000 peak-km in every period "
    f"(all units: {np.abs(L / L_true - 1).max():.3f}, {np.abs(D - D_true).max():.3f}; the small ones are noise)")
assert eL.max() < 0.02 and eD.max() < 0.05, "level/depth not recovered"
# and with the fitted shape
L2, D2, _, _ = model.fit(S, Dd, K, shape, per, P, np.ones(U), np.zeros((U, P)), 0.0, 0.0)
say(f"   with the fitted shape: level max rel error {np.abs(L2 / L_true - 1)[big].max():.4f}, "
    f"depth max abs error {np.abs(D2 - D_true)[big].max():.4f}")

# 3. shrinkage toward a true parent: small samples stay near the truth on average
sids = np.unique(sess)
bias_L, bias_D = [], []
for _ in range(200):
    pick = rng.choice(sids, 5, replace=False)
    S5, D5, K5 = agg(np.isin(sess, pick))
    L5, Dp5, _, _ = model.fit(S5, D5, K5, true_shape, per, P, L_true, D_true, 10.0, 10.0)
    bias_L.append(np.log(L5 / L_true).mean())
    bias_D.append((Dp5 - D_true).mean())
say(f"3. 5 sessions, k = 10, true parent: mean log level bias {np.mean(bias_L):+.4f}, "
    f"mean depth bias {np.mean(bias_D):+.4f}")
assert abs(np.mean(bias_L)) < 0.01 and abs(np.mean(bias_D)) < 0.03

# 4. PM-only rows against a parent with no PM depth. At 16:00 to 17:59 the shape is near 1, so
# a few such rows can't tell a slow level from a deep PM peak (the split then follows the
# constants; that is what the experiment's k sweep tunes). With every PM row of 75 days the
# shape's change between 16:00 and 17:00 identifies both, so the fit must reproduce the PM hours,
# leave the AM depth (relative to the level) at its parent, and put little of the excess into
# the level on average.
pm = (how // 24 < 5) & (how % 24 >= 16) & (how % 24 <= 17)
D_wrong = D_true.copy(); D_wrong[:, 1] = 0.0
S4, D4, K4 = agg(pm)
L4, Dp4, _, nD4 = model.fit(S4, D4, K4, true_shape, per, P, L_true, D_wrong, 10.0, 10.0)
ok = nD4[:, 1] > 5000
pr = model.predict(L4, Dp4, true_shape, per, P)
pm_t = (t // 24 < 5) & (t % 24 >= 16) & (t % 24 <= 17)
e_pm = np.abs(pr[ok][:, pm_t] / pace[ok][:, pm_t] - 1).max()
share = np.log(L4[ok] / L_true[ok]) / np.log(pace[ok][:, pm_t].mean(1) / model.predict(L_true, D_wrong, true_shape, per, P)[ok][:, pm_t].mean(1))
say(f"4. PM-only rows, parent PM depth 0, {ok.sum()} units with > 5000 peak-km: PM hours reproduced "
    f"within {e_pm:.3f}; AM depth relative to level kept; level took {share.mean():.2f} of the "
    f"(log) PM excess (range {share.min():.2f} to {share.max():.2f})")
assert np.abs(Dp4[ok, 0] - D_true[ok, 0]).max() < 1e-9
assert e_pm < 0.05
assert abs(share.mean()) < 0.2

# 5. hour tier with k = 0 is the per-hour mean
pred = model.predict(L, D, true_shape, per, P)
ht = model.hour_tier(pred, S, Dd, K, 0.0)
nv = model.naive(S, Dd, pred)
assert np.allclose(ht[Dd > 0], nv[Dd > 0])
say("5. hour tier with k = 0 equals the per-hour means")
say("all planted checks passed")
