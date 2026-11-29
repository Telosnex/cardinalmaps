"""Questions 1 to 3: how fast does a tile (or district) and class learn, and with what constants?

Held out by week and by session at once: two folds, each training on the sessions of the even
(or odd) calendar weeks and scoring against the hour-of-week mean pace of all sessions of the
other weeks. For every area (a tile, or with `cell` a district) with enough data, and fold:

- the parent comes from data the area doesn't contain: for a tile, the region (every other
  tile pooled, per class, training weeks); for a district, its tile without it. The shape is
  the region's (other tiles, training weeks).
- the truth is, per class and hour of week, the held-out weeks' pace ratio (sum of running
  seconds over sum of default seconds), scored where it has >= MIN_KM kilometres. Its own
  sampling variance, from two random halves of the held-out sessions, is subtracted from every
  squared error (so a perfect predictor scores 0 on average; it can go below 0 by noise).
- N sessions are drawn at random from the area's training-week sessions (`all`), or only from
  those whose rows in the area all fall on weekday 16:00 to 17:59 (`pm`: one slow drive at 17:00),
  and only those sessions' rows are used for the area's own fit.

Predictors, each scored at every hour with truth, separately where the draw has data for the
class and hour and where it has none:
- `prior`: the parent alone;
- `naive`: the drawn sessions' per-hour mean where there is one, else the parent;
- `model[kL, kD, kh]`: the shrinkage model for every combination of the constants in KL, KD
  (level, depth) and KH (hour tier; inf = none).
Also kept per draw: kilometres drawn per class, and the model's squared error in log level
and in depth against the area's own parameters fitted on all its training-week data.

Writes `<OUT>/kcm/learn_<level>.npz` (one row per draw and class) for `report.py`.

With a third argument alpha < 1, every row's deviation from the mean of its district, class,
signal flag, default-speed bin, and hour (over all sessions) is scaled by alpha (linearly: a
row's signal-flag part can have negative running seconds, from the dwell sampling) before
anything else: a quieter source than buses, to see how the constants and crossovers
depend on the per-session noise (they are in kilometres of this source). Output then goes to
`learn_<level>_a<alpha>.npz`.

Usage: learn.py <tile | cell> [draws per N] [alpha]
"""
import sys
import time

import numpy as np

import model
from common import ARTERIALS, HOW, OUT, Tee, arterial_rows, cube, load_rows, period_of

level = sys.argv[1]
DRAWS = int(sys.argv[2]) if len(sys.argv) > 2 else 40
ALPHA = float(sys.argv[3]) if len(sys.argv) > 3 else 1.0
TAG = level if ALPHA == 1.0 else f"{level}_a{ALPHA:g}"
say = Tee(f"{OUT}/kcm/learn_{TAG}.txt")
rng = np.random.default_rng(7)

KL = np.array([1, 3, 10, 30, 100, 300, 1000], float)
KD = np.array([1, 3, 10, 30, 100, 300, 1000], float)
KH = np.array([np.inf, 1000, 300, 100, 30, 10], float)
NS = [1, 2, 5, 10, 20, 50, 100, 200, 500, 1000, 2000]
MIN_KM = 20.0 if level == "tile" else 10.0
MIN_AREA_KM = 2000.0 if level == "tile" else 1000.0  # per class and half, for a unit to be scored
SCHEME, SPLIT = "3", 13
per = period_of(np.arange(HOW), split=SPLIT, scheme=SCHEME)
P = 3
C = len(ARTERIALS)
kl = np.repeat(KL, len(KD))[:, None]
kd = np.tile(KD, len(KL))[:, None]
NK = len(kl)

R = load_rows("kcm")
m = arterial_rows(R)
tile, cell = R["tile"][m], R["cell"][m]
cls = np.searchsorted(ARTERIALS, R["class_code"][m])
how = R["how"][m].astype(np.int64)
s, d, km = R["run_s_clamped"][m], R["default_s"][m], R["metres"][m] / 1000
sess, week = R["session"][m].astype(np.int64), R["week"][m]
if ALPHA != 1.0:
    key = (((cell.astype(np.int64) * 10 + R["class_code"][m]) * 2 + R["signalled"][m]) * 32 + R["dbin"][m]) * HOW + how
    _, ki = np.unique(key, return_inverse=True)
    yref = np.bincount(ki, weights=s) / np.bincount(ki, weights=d)
    s = d * yref[ki] + ALPHA * (s - d * yref[ki])
    say(f"row deviations scaled by alpha = {ALPHA} around {len(yref)} reference means")
del R
area = tile if level == "tile" else cell
pm_row = ((how // 24) < 5) & ((how % 24) >= 16) & ((how % 24) <= 17)


def fit_pooled(sel, shape):
    """One unit per class over the selected rows, no shrinkage."""
    S, D, K = cube(cls[sel], how[sel], s[sel], d[sel], km[sel], C)
    L, Dp, _, _ = model.fit(S, D, K, shape, per, P, np.ones(C), np.zeros((C, P)), 0.0, 0.0)
    return L, Dp


out = {k: [] for k in ("fold", "area", "cls", "mode", "N", "km", "nodata_h", "data_h",
                       "noise_nodata", "noise_data", "e_prior", "e_naive", "e_model", "par_L", "par_D")}
t0 = time.time()
areas = np.unique(area)
for fold in (0, 1):
    train = (week % 2) != fold
    test = ~train
    for a in areas:
        in_a = area == a
        a_tile = tile[in_a][0]
        # Units of the area worth scoring.
        km_tr = np.bincount(cls[in_a & train], weights=km[in_a & train], minlength=C)
        km_te = np.bincount(cls[in_a & test], weights=km[in_a & test], minlength=C)
        ok_cls = (km_tr >= MIN_AREA_KM) & (km_te >= MIN_AREA_KM)
        if not ok_cls.any():
            continue
        # Shape: the region's other tiles, training weeks.
        oth = train & (tile != a_tile)
        tiles_o = np.unique(tile[oth])
        tu = np.searchsorted(tiles_o, tile[oth]) * C + cls[oth]
        So, Do, _ = cube(tu, how[oth], s[oth], d[oth], km[oth], len(tiles_o) * C)
        shape = model.shape_fit(So, Do, per, P)[0]
        # Parent: the region without the tile, or the tile without the district.
        par_sel = oth if level == "tile" else (train & (tile == a_tile) & ~in_a)
        L_par, D_par = fit_pooled(par_sel, shape)
        prior = model.predict(L_par, D_par, shape, per, P)  # [C, 168]
        # Truth and its noise from two random halves of the held-out sessions.
        te = in_a & test
        St, Dt, Kt = cube(cls[te], how[te], s[te], d[te], km[te], C)
        with np.errstate(invalid="ignore", divide="ignore"):
            y = St / Dt
        te_s = np.unique(sess[te])
        halfA = np.isin(sess[te], te_s[rng.permutation(len(te_s))[: len(te_s) // 2]])
        SA, DA, _ = cube(cls[te][halfA], how[te][halfA], s[te][halfA], d[te][halfA], km[te][halfA], C)
        SB, DB, _ = cube(cls[te][~halfA], how[te][~halfA], s[te][~halfA], d[te][~halfA], km[te][~halfA], C)
        with np.errstate(invalid="ignore", divide="ignore"):
            # var of the full-sample ratio ~ (yA - yB)^2 / 4 for equal halves
            noise = np.where((DA > 0) & (DB > 0), ((SA / DA - SB / DB) / 2) ** 2 / y**2, 0.0)
        scored = (Kt >= MIN_KM) & ok_cls[:, None] & (Dt > 0)
        # Own parameters on all training-week data of the area.
        L_full, D_full = fit_pooled(in_a & train, shape)
        # Session pool, rows sorted by session.
        tr = np.flatnonzero(in_a & train)
        tr = tr[np.argsort(sess[tr], kind="stable")]
        ss = sess[tr]
        u_s, first = np.unique(ss, return_index=True)
        last = np.r_[first[1:], len(ss)]
        allpm = np.logical_and.reduceat(pm_row[tr], first)
        pools = {"all": np.arange(len(u_s)), "pm": np.flatnonzero(allpm)}
        for mode, pool in pools.items():
            for N in NS:
                if N > len(pool) or (N > len(pool) // 2 and N > 1):
                    continue  # draws would mostly repeat each other
                for _ in range(DRAWS):
                    pick = pool[rng.choice(len(pool), N, replace=False)]
                    lens = last[pick] - first[pick]
                    idx = tr[np.repeat(first[pick] - np.cumsum(np.r_[0, lens[:-1]]), lens) + np.arange(lens.sum())]
                    S, D, K = cube(cls[idx], how[idx], s[idx], d[idx], km[idx], C)
                    L, Dp, _, _ = model.fit(S, D, K, shape, per, P, L_par, D_par, kl, kd)  # [NK, C]
                    base = model.predict(L, Dp, shape, per, P)  # [NK, C, 168]
                    preds = np.stack([model.hour_tier(base, S, D, K, kh) for kh in KH], 1)  # [NK, H, C, 168]
                    nv = model.naive(S, D, prior)
                    has = D > 0
                    for c in np.flatnonzero(ok_cls):
                        sc = scored[c]
                        nd, dd = sc & ~has[c], sc & has[c]
                        with np.errstate(invalid="ignore"):
                            e2 = lambda p: (p / y[c] - 1) ** 2
                            ep, en, em = e2(prior[c]), e2(nv[c]), e2(preds[:, :, c])
                        out["fold"].append(fold); out["area"].append(a); out["cls"].append(ARTERIALS[c])
                        out["mode"].append(mode == "pm"); out["N"].append(N); out["km"].append(K[c].sum())
                        out["nodata_h"].append(nd.sum()); out["data_h"].append(dd.sum())
                        out["noise_nodata"].append(noise[c][nd].sum()); out["noise_data"].append(noise[c][dd].sum())
                        out["e_prior"].append([ep[nd].sum(), ep[dd].sum()])
                        out["e_naive"].append([en[nd].sum(), en[dd].sum()])
                        out["e_model"].append(np.stack([em[..., nd].sum(-1), em[..., dd].sum(-1)], -1).astype(np.float32))
                        out["par_L"].append((np.log(L[:, c] / L_full[c]) ** 2).astype(np.float32))
                        out["par_D"].append(((Dp[:, c] - D_full[c]) ** 2).mean(-1).astype(np.float32))
        say(f"fold {fold} area {a}: classes {np.array(ARTERIALS)[ok_cls].tolist()}, train km {np.round(km_tr[ok_cls]).tolist()}, "
            f"pool {len(u_s)} sessions ({len(pools['pm'])} PM-only), scored hours {scored.sum(1)[ok_cls].tolist()}, "
            f"{time.time() - t0:.0f} s")

np.savez_compressed(f"{OUT}/kcm/learn_{TAG}.npz", KL=KL, KD=KD, KH=KH, **{k: np.asarray(v) for k, v in out.items()})
say(f"{len(out['N'])} draw-units written in {time.time() - t0:.0f} s")
