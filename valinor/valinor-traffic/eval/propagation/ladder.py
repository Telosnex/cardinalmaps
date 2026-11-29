"""Question 2: how much of the GBM's gain over S survives in a portable form? Two forms, each
with features added by forward selection inside training (never on test rows):
- Sx: S's per (class, day type, hour) WLS with extra regressors (xlib.EXTRA: per-km facts times
  length, so a coefficient is seconds per km per unit of the fact);
- Ex: S x exp(b0 + beta . z), one beta for all classes and hours (xlib.EXP, standardised).
Ladder: k = 1, 3, 5, 10 features.

In-city (`own`): per outer fold f of a region's route holdout, greedy selection by pooled
noise-corrected squared error on the four inner folds (lib.py's inner rule), then refit on the
fold's training rows. Cross-city (`x`): selection on the source region's five route-holdout
folds (all its data, no target rows), refit on every source route, applied to the target.

Writes $PROP/x/<region>_ladder.parquet (own-holdout test rows, every ladder model, own and
cross), $PROP/x/ladder.txt (selections, scores with route-bootstrap deltas against S and against
the GBMs), and Y2-row prediction files pred/L_*.parquet scored with score.py.

Usage: ladder.py [report]
"""
import os
import sys

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from lib import PROP, run_score, write_pred, y2_rows
from xlib import CLASSES, EXP, EXTRA, ExpLin, Region, S_COLS, WLS, inner_val, score
sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "bus"))
from common import Tee, breakdown, compare  # noqa: E402

X = f"{PROP}/x"
sys.stdout = Tee(f"{X}/ladder{'_report' if len(sys.argv) > 1 else ''}.txt")
KS = [1, 3, 5, 10]
MAXK = 10


class GramWLS:
    """WLS over S's columns + all candidate extras, with per-group Gram matrices so that any
    subset fits in one batched solve. Same groups, fallbacks, and floor as xlib.WLS."""

    def __init__(self, R, tr):
        self.R = R
        self.names = list(EXTRA)
        self.Xall = np.hstack([R.XS] + [EXTRA[e](R)[:, None] for e in self.names])
        self.gk = [(R.cls * 3 + R.dt) * 24 + R.hr, R.cls * 3 + R.dt, R.cls]
        self.ng = [576, 24, 8]
        X, w, y = self.Xall[tr], R.w[tr], R.y[tr]
        self.G, self.b, self.cnt = [], [], []
        for lev in range(3):
            g = self.gk[lev][tr]
            Gm = np.zeros((self.ng[lev], X.shape[1], X.shape[1]))
            for gv in np.unique(g):
                m = g == gv
                Xm = X[m] * np.sqrt(w[m])[:, None]
                Gm[gv] = Xm.T @ Xm
            bm = np.zeros((self.ng[lev], X.shape[1]))
            for gv in np.unique(g):
                m = g == gv
                bm[gv] = X[m].T @ (w[m] * y[m])
            self.G.append(Gm); self.b.append(bm); self.cnt.append(np.bincount(g, minlength=self.ng[lev]))

    def predict(self, extras, mask):
        cols = list(range(len(S_COLS))) + [len(S_COLS) + self.names.index(e) for e in extras]
        R = self.R
        out = np.full(R.n, np.nan)
        for lev in range(3):
            G = self.G[lev][:, cols][:, :, cols]
            b = self.b[lev][:, cols]
            d = np.einsum("gii->gi", G)
            # Columns that are all zero in a group are dropped, as lsq() does.
            keep = d > 0
            Gr = G + np.where(keep, 0, 1)[:, :, None] * np.eye(len(cols))[None] + 1e-9 * d.max(1)[:, None, None] * np.eye(len(cols))[None]
            coef = np.linalg.solve(Gr, np.where(keep, b, 0)[:, :, None])[:, :, 0]
            ok = self.cnt[lev] >= 50
            todo = mask & np.isnan(out) & ok[self.gk[lev]]
            idx = np.nonzero(todo)[0]
            out[idx] = np.einsum("ij,ij->i", self.Xall[idx][:, cols], coef[self.gk[lev][idx]])
        return np.maximum(out, R.cap)


def forward_sx(folds):
    """folds: list of (GramWLS on training rows, validation mask). Greedy by pooled error."""
    chosen, path = [], []
    for _ in range(MAXK):
        best = None
        for e in EXTRA:
            if e in chosen:
                continue
            err = sum(((gw.R.w[m] * ((gw.predict(chosen + [e], m)[m] - gw.R.y[m]) ** 2 - gw.R.v[m])).sum()) for gw, m in folds)
            if best is None or err < best[0]:
                best = (err, e)
        chosen.append(best[1])
        path.append(best[0])
    base = sum(((gw.R.w[m] * ((gw.predict([], m)[m] - gw.R.y[m]) ** 2 - gw.R.v[m])).sum()) for gw, m in folds)
    return chosen, [base] + path


def forward_ex(folds):
    """folds: list of (region, train mask, val mask, S predictions from the train rows)."""
    chosen, path = [], []
    def err_of(feats):
        tot = 0.0
        for R, tr, val, Sp in folds:
            m = ExpLin(feats).fit([(R, tr)], [Sp])
            p = m.predict(R, Sp)
            tot += (R.w[val] * ((p[val] - R.y[val]) ** 2 - R.v[val])).sum()
        return tot
    base = err_of([])
    for _ in range(MAXK):
        best = None
        for e in EXP:
            if e in chosen:
                continue
            err = err_of(chosen + [e])
            if best is None or err < best[0]:
                best = (err, e)
        chosen.append(best[1])
        path.append(best[0])
    return chosen, [base] + path


regions = {n: Region(n) for n in ("kcm", "mt")}
REPORT_ONLY = len(sys.argv) > 1 and sys.argv[1] == "report"
res = {}
for n, R in ({} if REPORT_ONLY else regions).items():
    out = {}
    te_all = R.test_fold >= 0
    for k in KS:
        out[f"Sx{k}"] = np.full(R.n, np.nan); out[f"Ex{k}"] = np.full(R.n, np.nan)
    for f in range(5):
        tr, te = R.train(f), R.test_fold == f
        sx_folds, ex_folds = [], []
        for g in range(5):
            if g == f:
                continue
            tri, val = R.train(f, g), inner_val(R, f, g)
            sx_folds.append((GramWLS(R, tri), val))
            ex_folds.append((R, tri, val, WLS().fit([(R, tri)]).predict(R)))
        sel_sx, path_sx = forward_sx(sx_folds)
        sel_ex, path_ex = forward_ex(ex_folds)
        print(f"{n} fold {f} Sx order: {sel_sx}; inner error relative to S: {np.round(np.array(path_sx) / path_sx[0], 3).tolist()}")
        print(f"{n} fold {f} Ex order: {sel_ex}; inner error relative to S: {np.round(np.array(path_ex) / path_ex[0], 3).tolist()}", flush=True)
        gw = GramWLS(R, tr)
        Sp = WLS().fit([(R, tr)]).predict(R)
        for k in KS:
            out[f"Sx{k}"][te] = gw.predict(sel_sx[:k], te)[te]
            out[f"Ex{k}"][te] = ExpLin(sel_ex[:k]).fit([(R, tr)], [Sp]).predict(R, Sp)[te]
    res[n] = out

# Cross-city: selection on the source's own route-holdout folds, fit on all source routes.
for sn, tn in (() if REPORT_ONLY else (("kcm", "mt"), ("mt", "kcm"))):
    Src, T = regions[sn], regions[tn]
    sx_folds = [(GramWLS(Src, Src.train(f)), Src.test_fold == f) for f in range(5)]
    ex_folds = [(Src, Src.train(f), Src.test_fold == f, WLS().fit([(Src, Src.train(f))]).predict(Src)) for f in range(5)]
    sel_sx, path_sx = forward_sx(sx_folds)
    sel_ex, path_ex = forward_ex(ex_folds)
    print(f"cross {sn} -> {tn}: Sx order {sel_sx} ({np.round(np.array(path_sx) / path_sx[0], 3).tolist()}); "
          f"Ex order {sel_ex} ({np.round(np.array(path_ex) / path_ex[0], 3).tolist()})", flush=True)
    # Fit on all source routes and apply: WLS with extras pooled per group, ExpLin on S.
    S_src = WLS().fit([(Src, Src.train())])
    for k in KS:
        res[tn][f"Sx{k}_x"] = WLS(sel_sx[:k]).fit([(Src, Src.train())]).predict(T)
        res[tn][f"Ex{k}_x"] = ExpLin(sel_ex[:k]).fit([(Src, Src.train())], [S_src.predict(Src)]).predict(T, S_src.predict(T))

for n in regions:
    if REPORT_ONLY:
        res[n] = pq.read_table(f"{X}/{n}_ladder_raw.parquet").to_pandas().to_dict("series")
        res[n] = {k: v.to_numpy() for k, v in res[n].items()}
    else:
        pq.write_table(pa.table(res[n]), f"{X}/{n}_ladder_raw.parquet")
if not os.path.exists(f"{X}/kcm_preds.parquet"):
    sys.exit("ladder predictions saved; run `ladder.py report` once xcity.py fit has written its predictions")
for n, R in regions.items():
    P = pq.read_table(f"{X}/{n}_preds.parquet").to_pandas()
    te = R.test_fold >= 0
    allp = {k: P[k].to_numpy() for k in ("S_c", "G_road_c", "G_rbo_c", "S_x", "G_road_x", "G_rbo_x")}
    for k in KS:
        allp[f"Sx{k}"] = res[n][f"Sx{k}"]; allp[f"Ex{k}"] = res[n][f"Ex{k}"]
    for k in KS:
        allp[f"Sx{k}_x"] = res[n][f"Sx{k}_x"]; allp[f"Ex{k}_x"] = res[n][f"Ex{k}_x"]
    pq.write_table(pa.table({"unit": R.uid, "day_type": R.dt, "hour": R.hr, **{k: v for k, v in allp.items()}}), f"{X}/{n}_ladder.parquet")
    t, w, v = R.y[te], R.w[te], R.v[te]
    sub = {k: p[te] for k, p in allp.items()}
    print(f"\n######## {n}: own route holdout test rows ({te.sum()} cells); *_x = fitted on the other city")
    for ref in ("S_c", "G_road_c"):
        print(f"\n== deltas against {ref} (pp, 95% paired route bootstrap)")
        compare(sub, t, w, {"route": R.route[te]}, ref, v=v, B=200)
    print("\nby road class")
    breakdown({k: sub[k] for k in ("S_c", "Sx5", "Ex5", "Sx10", "Ex10", "G_road_c", "S_x", "Sx5_x", "Ex5_x", "G_road_x")}, t, w, R.cls[te], CLASSES, "class", v=v)
    if n == "kcm":
        rows = y2_rows()
        key = (R.uid * 3 + R.dt) * 24 + R.hr
        o = np.argsort(key)
        rk = (rows["stretch_id"].to_numpy() * 3 + rows["day_type"].to_numpy()) * 24 + rows["hour"].to_numpy()
        j = o[np.searchsorted(key[o], rk)]
        for k in [f"Sx{k}" for k in KS] + [f"Ex{k}" for k in KS] + ["Sx5_x", "Ex5_x"]:
            path = write_pred(rows, allp[k][j], "L_" + k)
            run_score(path, "L_" + k, f"{X}/score_L_{k}.txt")
