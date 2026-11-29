"""Graph-aware propagation of residuals onto held-out stretches, with a kernel learned per
relation and network distance (pairs.parquet), fitted inside training routes only.

For a target stretch A and each (relation, network-distance bin) k, the feature is the
shrunken passage-weighted mean of the trained stretches' residuals in that bin,
  z_k(A) = sum_B n_B r_B / (sum_B n_B + N0)   (0 when the bin is empty),
for the level (r_B = log(sum n y / sum n prior), in sample) and, per cell, for the shape (the
cell residual minus the level; B having that cell). The correction is
  pred = prior x exp(sum_k beta_k z_k(A) + sum_k gamma_k z_k(A, cell)),
with beta (level) and gamma (shape) ridge-fitted on the inner folds of the outer fold (lib.py),
where A = inner validation stretches (residuals out of sample, against a prior refitted on
inner training) and B = inner training stretches, weighting each A by sum n prior^2 (xrmse's
weighting). The fitted weights per bin are a learned kernel; they're printed per fold.

The prior is S (refitted per fold and inner fold), or with --prior gbm:<name> the cells
written by gbm.py --inner (in-fold predictions for outer and inner folds).

Checks:
- --shuffle: B's residuals are permuted across trained stretches (within class) before
  building features, in inner and outer folds alike: any gain must vanish.
- --plant AMP: every cell's time is multiplied by exp(AMP x field(x, y)), a smooth random
  field (sum of 12 plane waves, wavelengths 2-8 km, unit variance), before anything is fitted
  or scored (scored against the planted targets, against S refitted on them): propagation
  must recover a clear share of it.

Usage: propagate.py --name NAME [--parts level,shape] [--rels all|line] [--shuffle] [--plant AMP]
"""
import argparse
import sys

import numpy as np
import pyarrow.parquet as pq
from scipy.optimize import minimize

from lib import PROP, Data, extra_breakdowns, fit_S, row_index, run_score, write_pred, y2_rows
from common import Tee, compare, score

ap = argparse.ArgumentParser()
ap.add_argument("--name", required=True)
ap.add_argument("--parts", default="level,shape")
ap.add_argument("--rels", default="all", help="all: relation x network distance; line: straight-line distance bins only")
ap.add_argument("--prior", default="S")
ap.add_argument("--shuffle", action="store_true")
ap.add_argument("--plant", type=float, default=0.0)
ap.add_argument("--N0", type=float, default=200.0)
ap.add_argument("--ridge", type=float, default=1.0)
ap.add_argument("--form", default="nw", help="nw: Nadaraya-Watson kernel weights per bin; ridge: ridge on shrunken bin means")
args = ap.parse_args()
sys.stdout = Tee(f"{PROP}/{args.name}.txt")
parts = args.parts.split(",")

RELS = ["opposite", "same_down", "same_up", "same_opp", "parallel", "crossing", "other"]
BINS = [0, 1, 200, 500, 1000, 2000, 2501]
D = Data()
st = D.st
st_fold = st["fold"].to_numpy()
st_cls = st["class_code"].to_numpy()
pairs = pq.read_table(f"{PROP}/pairs.parquet").to_pandas()
P_a, P_b = pairs["a"].to_numpy().astype(np.int64), pairs["b"].to_numpy().astype(np.int64)
if args.rels == "line":
    P_k = (np.digitize(pairs["d_line"].to_numpy(), BINS) - 1).astype(np.int64)
    NK = len(BINS) - 1
else:
    P_k = (pairs["rel"].to_numpy().astype(np.int64) * (len(BINS) - 1) + np.digitize(pairs["d_net"].to_numpy(), BINS) - 1)
    NK = len(RELS) * (len(BINS) - 1)

y_true = D.y.copy()
if args.plant:
    rng = np.random.default_rng(7)
    mx, my = st["mx"].to_numpy(), st["my"].to_numpy()
    field = np.zeros(D.NS)
    for _ in range(12):
        lam = rng.uniform(2000, 8000)
        th = rng.uniform(0, np.pi)
        ph = rng.uniform(0, 2 * np.pi)
        field += np.sqrt(2 / 12) * np.cos(2 * np.pi * (mx * np.cos(th) + my * np.sin(th)) / lam + ph)
    mult = np.exp(args.plant * field)[D.sid]
    D.y = D.y * mult
    D.v = D.v * mult ** 2
    print(f"planted field: amplitude {args.plant}, field sd over stretches {field.std():.2f}")

if args.prior != "S":
    Pc = pq.read_table(f"{PROP}/pred/{args.prior}_cells.parquet").to_pandas()


def prior_for(f, g, tr, targets):
    """The prior's predictions for outer fold f (g None) or inner fold (f, g)."""
    if args.prior == "S":
        return fit_S(D, tr, targets)
    sel = Pc[(Pc["fold"] == f) & (Pc["inner"] == (-1 if g is None else g))]
    key = (D.sid * 3 + D.dt) * 24 + D.hr
    k2 = (sel["stretch_id"].to_numpy() * 3 + sel["day_type"].to_numpy()) * 24 + sel["hour"].to_numpy()
    out = np.full(D.n, np.nan)
    o = np.argsort(key)
    jj = o[np.searchsorted(key[o], k2)]
    out[jj] = sel["pred_s"].to_numpy()
    out[~targets] = np.nan
    return out


def residuals(prior, mask):
    use = mask & np.isfinite(prior) & (prior > 0) & (D.y > 0)
    num = np.bincount(D.sid[use], D.w[use] * D.y[use], D.NS)
    den = np.bincount(D.sid[use], D.w[use] * prior[use], D.NS)
    npas = np.bincount(D.sid[use], D.w[use], D.NS)
    with np.errstate(divide="ignore", invalid="ignore"):
        lev = np.where(npas > 0, np.log(num / den), np.nan)
    cr = np.full(D.n, np.nan)
    cr[use] = np.log(D.y[use] / prior[use]) - lev[D.sid[use]]
    return lev, npas, cr


def features(A_st, B_ok, lev, npas, cr, rng=None):
    """Level features (len(A_st), NK) and shape features (cells of A_st, NK) from trained
    stretches B_ok (bool per stretch)."""
    lev_b, cr_b = lev.copy(), cr.copy()
    if rng is not None:
        # Permute trained stretches' residuals (level and their cells' shapes together) within class.
        perm = np.arange(D.NS)
        for c in np.unique(st_cls):
            idx = np.nonzero(B_ok & (st_cls == c))[0]
            perm[idx] = rng.permutation(idx)
        lev_b = lev[perm]
        # Shape: cell residual of the permuted partner at the same cell, where it has one.
        key = D.sid * 72 + D.cell
        o = np.argsort(key)
        kk = perm[D.sid] * 72 + D.cell
        jj = np.minimum(np.searchsorted(key[o], kk), D.n - 1)
        hit = key[o][jj] == kk
        cr_b = np.where(hit, cr[o][jj], np.nan)
        npas = npas[perm]
    isA = np.zeros(D.NS, bool); isA[A_st] = True
    m = isA[P_a] & B_ok[P_b] & np.isfinite(lev_b[P_b])
    a, b, k = P_a[m], P_b[m], P_k[m]
    Aidx = np.full(D.NS, -1); Aidx[A_st] = np.arange(len(A_st))
    gk = Aidx[a] * NK + k
    sw = np.bincount(gk, npas[b], len(A_st) * NK)
    sx = np.bincount(gk, npas[b] * lev_b[b], len(A_st) * NK)
    Wl, Xl = sw.reshape(len(A_st), NK), sx.reshape(len(A_st), NK)
    # Shape: per cell of A, over B having the same cell.
    cellsA = np.nonzero(isA[D.sid])[0]
    Ws = np.zeros((len(cellsA), NK))
    Xs = np.zeros((len(cellsA), NK))
    okb = np.isfinite(cr_b)
    key = D.sid * 72 + D.cell
    o = np.argsort(key); ks = key[o]
    cA = np.full(D.n, -1); cA[cellsA] = np.arange(len(cellsA))
    for c0 in range(72):
        kb = b * 72 + c0
        jb = np.minimum(np.searchsorted(ks, kb), D.n - 1)
        hb = (ks[jb] == kb)
        ka = a * 72 + c0
        ja = np.minimum(np.searchsorted(ks, ka), D.n - 1)
        ha = (ks[ja] == ka)
        h = hb & ha
        if not h.any():
            continue
        rb = o[jb[h]]
        h2 = okb[rb]
        rb = rb[h2]
        ra = cA[o[ja[h][h2]]]
        g2 = ra * NK + k[h][h2]
        w2 = D.w[rb]
        s_w = np.bincount(g2, w2, len(cellsA) * NK)
        s_x = np.bincount(g2, w2 * cr_b[rb], len(cellsA) * NK)
        Ws.ravel()[:] += s_w
        Xs.ravel()[:] += s_x
    return (Wl, Xl), cellsA, (Ws, Xs)


def ridge_feats(WX, n0):
    W, X = WX
    return X / (W + n0)


def nw_fit(WX, t, w, mu=1.0):
    """Nadaraya-Watson with a weight per bin and shrinkage: r = lam sum_k a_k X_k / (sum_k a_k W_k + tau),
    a_k = exp(p_k), tau = exp(p_tau), lam = exp(p_lam); penalty mu x var(p_k) keeps bins together."""
    W, X = WX
    sc = np.median(W[W > 0]) if (W > 0).any() else 1.0
    W, X = W / sc, X / sc
    ww = w / w.sum()

    def pred(p):
        a = np.exp(p[:NK])
        return np.exp(p[NK + 1]) * (X @ a) / (W @ a + np.exp(p[NK]))

    def loss(p):
        return (ww * (t - pred(p)) ** 2).sum() * 1e3 + mu * np.var(p[:NK]) * 1e-2

    p0 = np.r_[np.zeros(NK), 0.0, 0.0]
    r = minimize(loss, p0, method="L-BFGS-B", bounds=[(-8, 4)] * NK + [(-8, 12), (-4, 1)])
    return r.x


def nw_apply(p, WX):
    W, X = WX
    sc = np.median(W[W > 0]) if (W > 0).any() else 1.0
    a = np.exp(p[:NK])
    return np.exp(p[NK + 1]) * ((X / sc) @ a) / ((W / sc) @ a + np.exp(p[NK]))


def ridge(Z, t, w, lam):
    sw = np.sqrt(w / w.mean())
    A_ = Z * sw[:, None]
    return np.linalg.solve(A_.T @ A_ + lam * len(t) / 1000 * np.eye(Z.shape[1]), A_.T @ (t * sw))


rows = y2_rows()
j = row_index(D, rows)
pred_rows = np.full(len(rows), np.nan)
prior_rows = np.full(len(rows), np.nan)
rng = np.random.default_rng(3) if args.shuffle else None
for f in range(5):
    # --- Fit beta, gamma on inner folds.
    ZL, TL, WL, ZS, TS, WS = [], [], [], [], [], []
    for g in range(5):
        if g == f:
            continue
        tri = D.train_mask(f, g)
        val = D.inner_val_mask(f, g)
        prior = prior_for(f, g, tri, tri | val)
        lev, npas, cr = residuals(prior, tri | val)
        B_ok = np.zeros(D.NS, bool); B_ok[np.unique(D.sid[tri & np.isfinite(prior)])] = True
        A_st = np.unique(D.sid[val & np.isfinite(prior)])
        A_st = A_st[np.isfinite(lev[A_st])]
        WXl, cellsA, WXs = features(A_st, B_ok, lev, npas, cr, rng)
        wA = np.bincount(D.sid[val], D.w[val] * np.nan_to_num(prior[val]) ** 2, D.NS)[A_st]
        ZL.append(WXl); TL.append(lev[A_st]); WL.append(wA)
        okc = np.isfinite(cr[cellsA])
        ZS.append((WXs[0][okc], WXs[1][okc])); TS.append(cr[cellsA][okc]); WS.append((D.w * np.nan_to_num(prior) ** 2)[cellsA][okc])
    ZL = (np.concatenate([z[0] for z in ZL]), np.concatenate([z[1] for z in ZL]))
    ZS = (np.concatenate([z[0] for z in ZS]), np.concatenate([z[1] for z in ZS]))
    TL, WL, TS, WS = np.concatenate(TL), np.concatenate(WL), np.concatenate(TS), np.concatenate(WS)
    if args.form == "ridge":
        beta = ridge(ridge_feats(ZL, args.N0), TL, WL, args.ridge) if "level" in parts else np.zeros(NK)
        gamma = ridge(ridge_feats(ZS, args.N0 / 10), TS, WS, args.ridge) if "shape" in parts else np.zeros(NK)
    else:
        beta = nw_fit(ZL, TL, WL) if "level" in parts else None
        gamma = nw_fit(ZS, TS, WS) if "shape" in parts else None
        for nm, p in (("level", beta), ("shape", gamma)):
            if p is not None:
                print(f"fold {f} {nm}: tau {np.exp(p[NK]):.3g} (x median bin passages), lam {np.exp(p[NK + 1]):.3f}; kernel weights a_k:")
                for ri, rn in enumerate(RELS if args.rels != "line" else ["line"]):
                    print(f"   {rn:<10} {' '.join(f'{x:6.2f}' for x in np.exp(p[ri * 6:(ri + 1) * 6]))}")
    if args.form != "ridge":
        pass
    elif args.rels == "line":
        print(f"fold {f}: level weights by straight-line bin {np.round(beta, 2).tolist()}; shape {np.round(gamma, 2).tolist()}")
    else:
        print(f"fold {f}: weights per relation x network bin (rows {RELS}; cols 0, 1-200, 200-500, 500-1k, 1k-2k, 2k-2.5k m)")
        for ri, rn in enumerate(RELS):
            print(f"   {rn:<10} level {' '.join(f'{x:+.2f}' for x in beta[ri * 6:(ri + 1) * 6])}   shape {' '.join(f'{x:+.2f}' for x in gamma[ri * 6:(ri + 1) * 6])}")
    # --- Apply to the outer fold.
    tr = D.train_mask(f)
    te = D.test_mask(f)
    prior = prior_for(f, None, tr, tr | te)
    lev, npas, cr = residuals(prior, tr)
    B_ok = np.zeros(D.NS, bool); B_ok[np.unique(D.sid[tr & np.isfinite(prior)])] = True
    A_st = np.unique(D.sid[te])
    WXl, cellsA, WXs = features(A_st, B_ok, lev, npas, cr, rng)
    corr = np.zeros(D.n)
    Aidx = np.full(D.NS, -1); Aidx[A_st] = np.arange(len(A_st))
    if args.form == "ridge":
        cl, cs = ridge_feats(WXl, args.N0) @ beta, ridge_feats(WXs, args.N0 / 10) @ gamma
    else:
        cl = nw_apply(beta, WXl) if beta is not None else np.zeros(len(A_st))
        cs = nw_apply(gamma, WXs) if gamma is not None else np.zeros(len(cellsA))
    corr[cellsA] = cl[Aidx[D.sid[cellsA]]] + cs
    pr = prior * np.exp(corr)
    m = rows["fold"].to_numpy() == f
    pred_rows[m] = pr[j[m]]
    prior_rows[m] = prior[j[m]]

w, v = rows["n"].to_numpy().astype(float), rows["var_s2"].to_numpy()
if args.plant:
    # Planted targets: scored here, against S refitted on the planted data (score.py's rows are unplanted).
    t = D.y[j]
    vv = D.v[j]
    print(f"\n== planted (amplitude {args.plant}): scores against the planted targets")
    compare({"prior": prior_rows, args.name: pred_rows}, t, w, {"route": rows["route_id"].to_numpy()}, "prior", v=vv, B=100)
    from common import breakdown
    d = rows["dist_trained_m"].to_numpy()
    tf = field[rows["stretch_id"].to_numpy()] * args.plant
    print("by distance to the nearest trained stretch (planted targets)")
    breakdown({"prior": prior_rows, args.name: pred_rows}, t, w, np.digitize(d, [50, 250, 1000]), ["<50 m", "50-250 m", "250 m-1 km", ">1 km"], "distance", v=vv)
    corr_hat = np.log(pred_rows / prior_rows)
    print(f"passage-weighted corr(planted log effect, applied log correction) {np.corrcoef(tf, corr_hat)[0, 1]:.3f};"
          f" regression slope of correction on effect {np.cov(tf, corr_hat)[0, 1] / np.var(tf):.3f}")
    sys.exit(0)
preds = {"S": rows["pred_S"].to_numpy(), "prior": prior_rows, args.name: pred_rows}
if args.shuffle:
    print("\n== shuffled residuals (gain must vanish)")
    compare(preds, rows["target_s"].to_numpy(), w, {"route": rows["route_id"].to_numpy()}, "prior", v=v, B=200)
    sys.exit(0)
path = write_pred(rows, pred_rows, args.name)
out = run_score(path, args.name, f"{PROP}/{args.name}_score.txt")
print("\n" + out)
print("\nagainst the prior it corrects:")
compare({"prior": prior_rows, args.name: pred_rows}, rows["target_s"].to_numpy(), w, {"route": rows["route_id"].to_numpy(), "stretch": rows["stretch_id"].to_numpy()}, "prior", v=v)
extra_breakdowns(rows, preds, st)
