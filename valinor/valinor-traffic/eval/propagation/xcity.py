"""Question 1: does "road facts -> pace" travel between King County Metro (kcm) and Metro
Transit (mt)? Stage `fit` computes predictions, stage `report` scores them.

Rows scored in a target region: its own route holdout's test rows ("own Y2": prep_region.py's
folds, the y2.py rule on units, cells with >= 10 passages). On KCM those are a superset of
Y2's rows; the KCM numbers are also scored on Y2's exact rows with score.py.
Predictions per target region, all on those rows:
- own (ceiling): S_c, G_road_c, G_rbo_c fitted on the target's other routes (no bus lane),
  GBM rounds and leaves tuned on inner route folds (lib.py's rule);
- cross: the same three fitted on every route of the other region (no bus lane), GBM rounds
  and leaves = the source region's own choice (median over its folds), applied unchanged;
- pooled: fitted on the target's other routes plus every route of the other region, rounds
  as the target's own choice for that fold.
Calibration (report stage) of a cross prediction: for test fold f, k routes drawn at random
from the target's routes outside f; their cells (no bus lane) give the calibration (xlib.
calibrate: scalar, per class, per class x day type x hour); 20 draws per k.

Common features only (prep_region.py): r_dist_cbd_km, b_routes, b_trips are not used, and the
major-crossing signal, stops and base time are computed the same way in both regions.

Writes $PROP/x/<target>_preds.parquet, $PROP/x/xcity_fit.txt, $PROP/x/xcity_report.txt, and
$PROP/pred/X_*.parquet (KCM predictions on Y2 rows, for score.py).

Usage: xcity.py fit | report
"""
import os
import sys

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from lib import PROP, y2_rows, write_pred, run_score
from xlib import CLASSES, GBM, WLS, Region, calibrate, score, sq_err
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "bus"))
from common import Tee, breakdown, compare  # noqa: E402

STAGE = sys.argv[1]
X = f"{PROP}/x"
os.makedirs(X, exist_ok=True)
sys.stdout = Tee(f"{X}/xcity_{STAGE}.txt")
GRID = [(7, 8000), (15, 2000)]
STEPS = list(range(25, 801, 25))
GROUPS = {"G_road_c": "road", "G_rbo_c": "road,bus,osm"}


def inner_val(R, f, g):
    """Units of fold g that are test units when only routes outside f exist (lib.py's rule)."""
    ue = pq.read_table(f"{PROP}/{R.name}/unit_edges.parquet", columns=["unit", "edge_id"]).to_pandas()
    e_u = ue["unit"].to_numpy().astype(np.int64)
    e_uni, e_inv = np.unique(ue["edge_id"].to_numpy(), return_inverse=True)
    uf = R.u["fold"].to_numpy()
    alive = uf[e_u] != f
    cov = np.zeros((len(e_uni), 5), bool)
    cov[e_inv[alive], uf[e_u[alive]]] = True
    held = np.where(cov.sum(1) == 1, cov.argmax(1), -1)
    ok = np.ones(len(uf), bool)
    np.logical_and.at(ok, e_u, held[e_inv] == uf[e_u])
    return (ok & (uf == g))[R.uid]


def fit_stage():
    regions = {n: Region(n) for n in ("kcm", "mt")}
    chosen = {n: {} for n in regions}  # region -> model -> [(leaves, min_data, rounds)] per fold
    preds = {}
    for n, R in regions.items():
        P = {k: np.full(R.n, np.nan) for k in ("S_c", "G_road_c", "G_rbo_c")}
        for f in range(5):
            tr, te = R.train(f), R.test_fold == f
            S = WLS().fit([(R, tr)])
            Sp = S.predict(R)
            P["S_c"][te] = Sp[te]
            for name, groups in GROUPS.items():
                sq = np.zeros((len(GRID), len(STEPS)))
                for g in range(5):
                    if g == f:
                        continue
                    tri, val = R.train(f, g), inner_val(R, f, g)
                    Si = WLS().fit([(R, tri)]).predict(R)
                    for gi, (lv, md) in enumerate(GRID):
                        m = GBM(groups, lv, md).fit([(R, tri)], [Si], STEPS[-1])
                        for si, k in enumerate(STEPS):
                            sq[gi, si] += sq_err(m.predict(R, Si, k), R, val)[0]
                gi, si = np.unravel_index(np.argmin(sq), sq.shape)
                lv, md = GRID[gi]
                chosen[n].setdefault(name, []).append((lv, md, STEPS[si]))
                m = GBM(groups, lv, md).fit([(R, tr)], [Sp], STEPS[si])
                P[name][te] = m.predict(R, Sp)[te]
                print(f"{n} fold {f} {name}: leaves {lv}, min_data {md}, rounds {STEPS[si]}", flush=True)
        preds[n] = P
    # Cross and pooled.
    for tn, T in regions.items():
        sn = "mt" if tn == "kcm" else "kcm"
        Src = regions[sn]
        P = preds[tn]
        te_all = T.test_fold >= 0
        S_src = WLS().fit([(Src, Src.train())])
        P["S_x"] = S_src.predict(T)  # every row: calibration rows need it too
        Sp_src_on_src = S_src.predict(Src)
        for name, groups in GROUPS.items():
            ch = chosen[sn][name]
            lv, md = max(set((a, b) for a, b, _ in ch), key=lambda t: sum(1 for a, b, _ in ch if (a, b) == t))
            rounds = int(np.median([r for a, b, r in ch if (a, b) == (lv, md)]))
            m = GBM(groups, lv, md).fit([(Src, Src.train())], [Sp_src_on_src], rounds)
            P[name.replace("_c", "_x")] = m.predict(T, P["S_x"])
            print(f"cross {sn} -> {tn} {name}: leaves {lv}, min_data {md}, rounds {rounds}", flush=True)
        P["S_pool"] = np.full(T.n, np.nan)
        for name in GROUPS:
            P[name.replace("_c", "_pool")] = np.full(T.n, np.nan)
        for f in range(5):
            tr, te = T.train(f), T.test_fold == f
            parts = [(T, tr), (Src, Src.train())]
            S = WLS().fit(parts)
            St, Ss = S.predict(T), S.predict(Src)
            P["S_pool"][te] = St[te]
            for name, groups in GROUPS.items():
                lv, md, rounds = chosen[tn][name][f]
                m = GBM(groups, lv, md).fit(parts, [St, Ss], rounds)
                P[name.replace("_c", "_pool")][te] = m.predict(T, St)[te]
            print(f"pooled -> {tn} fold {f}", flush=True)
        cols = {"unit": T.uid, "day_type": T.dt, "hour": T.hr, "test_fold": T.test_fold}
        cols.update(P)
        pq.write_table(pa.table(cols), f"{X}/{tn}_preds.parquet")


def metrics_line(name, pred, R, m):
    s = score(pred[m], R.y[m], R.w[m], R.v[m])
    return f"{name:<22}{100 * s[0]:7.1f}{100 * s[1]:7.1f}{100 * s[2]:+7.1f}{100 * s[4]:7.1f}"


def report_stage():
    rng = np.random.default_rng(11)
    for tn in ("mt", "kcm"):
        T = Region(tn)
        sn = "kcm" if tn == "mt" else "mt"
        P = pq.read_table(f"{X}/{tn}_preds.parquet").to_pandas()
        assert (P["unit"].to_numpy() == T.uid).all()
        te = T.test_fold >= 0
        names = ["S_c", "G_road_c", "G_rbo_c", "S_x", "G_road_x", "G_rbo_x", "S_pool", "G_road_pool", "G_rbo_pool"]
        pr = {k: P[k].to_numpy() for k in names}
        # Calibrations at k = all routes outside the fold (one draw).
        routes = np.unique(T.route)
        r_fold = {r: T.fold[T.route == r][0] for r in routes}
        cal_all = {}
        for base in ("S_x", "G_road_x", "G_rbo_x"):
            for kind in ("scalar", "class", "cell"):
                out = np.full(T.n, np.nan)
                for f in range(5):
                    tf = T.test_fold == f
                    cal = (T.fold != f) & ~T.lane & np.isfinite(pr[base])
                    out[tf] = pr[base][tf] * calibrate(pr[base], T, cal, kind)[tf]
                cal_all[f"{base}+{kind}"] = out
        pr.update(cal_all)
        print(f"\n######## target {tn} (models from {sn} applied unchanged = *_x), own route holdout test rows: "
              f"{te.sum()} cells, {int(T.w[te].sum())} passages, {len(np.unique(T.route[te]))} routes")
        t, w, v = T.y[te], T.w[te], T.v[te]
        cl = {"route": T.route[te]}
        sub = {k: p[te] for k, p in pr.items()}
        for ref in ("S_c", "G_rbo_c"):
            print(f"\n== deltas against {ref} (pp, 95% paired route bootstrap)")
            compare(sub, t, w, cl, ref, v=v, B=200)
        print("\nby road class (med / mape / bias / xrmse)")
        breakdown({k: sub[k] for k in ["S_c", "G_road_c", "G_rbo_c", "S_x", "G_road_x", "G_rbo_x", "G_rbo_x+cell", "G_rbo_pool"]},
                  t, w, T.cls[te], CLASSES, "class", v=v)
        # Calibration with k random routes.
        print(f"\n== calibration from k random {tn} routes outside the test fold: mean over 20 draws [10th, 90th percentile]; "
              f"calibration passages median")
        print(f"{'model':<24}{'k':>4}{'cal pass.':>11}{'med':>16}{'bias':>18}{'xrmse':>18}")
        for base in ("S_x", "G_road_x", "G_rbo_x"):
            for kind in ("scalar", "class", "cell"):
                for k in (1, 3, 10, 30):
                    res, npas = [], []
                    for d in range(20):
                        out = np.full(T.n, np.nan)
                        tot = 0
                        for f in range(5):
                            tf = T.test_fold == f
                            pool = [r for r in routes if r_fold[r] != f]
                            pick = set(rng.choice(pool, size=min(k, len(pool)), replace=False))
                            cal = np.isin(T.route, list(pick)) & ~T.lane & np.isfinite(pr[base])
                            tot += T.w[cal].sum()
                            if T.w[cal].sum() == 0:
                                out[tf] = pr[base][tf]
                                continue
                            out[tf] = pr[base][tf] * calibrate(pr[base], T, cal, kind)[tf]
                        s = score(out[te], t, w, v)
                        res.append(s); npas.append(tot / 5)
                    res = np.array(res)
                    q = lambda j: f"{100 * res[:, j].mean():6.1f} [{100 * np.percentile(res[:, j], 10):5.1f},{100 * np.percentile(res[:, j], 90):5.1f}]"
                    print(f"{base + '+' + kind:<24}{k:>4}{np.median(npas):>11.0f}{q(0):>18}{q(2):>18}{q(4):>18}")
        if tn == "kcm":
            rows = y2_rows()
            key = (T.uid * 3 + T.dt) * 24 + T.hr
            o = np.argsort(key)
            rk = (rows["stretch_id"].to_numpy() * 3 + rows["day_type"].to_numpy()) * 24 + rows["hour"].to_numpy()
            j = o[np.searchsorted(key[o], rk)]
            assert (key[j] == rk).all() and np.allclose(T.y[j], rows["target_s"].to_numpy())
            for k in ("S_c", "G_road_c", "G_rbo_c", "S_x", "G_road_x", "G_rbo_x", "G_rbo_x+cell", "G_road_x+cell", "S_x+cell",
                      "S_pool", "G_road_pool", "G_rbo_pool"):
                path = write_pred(rows, pr[k][j], "X_" + k.replace("+", "_"))
                run_score(path, "X_" + k.replace("+", "_"), f"{X}/score_X_{k.replace('+', '_')}.txt")
            print("\nKCM predictions written to pred/X_*.parquet and scored with score.py on Y2's rows (score_X_*.txt)")


if STAGE == "fit":
    fit_stage()
else:
    report_stage()
