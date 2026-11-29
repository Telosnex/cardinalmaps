"""Shared pieces of the cross-city experiments (xcity.py) and the portable ladder (ladder.py):
a region's cells and common features (prep_region.py), the models in one interface, regional
calibration, and scoring with the eval/bus metrics.

Models, each fitted on a row mask of one or more regions and predicting any rows:
- S: y2.py's per (class, day type, hour) WLS on S's regressors, with its fallbacks and floor;
- Sx(extra): S's WLS with extra regressors (length-scaled facts, so a coefficient is seconds
  per metre per unit of the fact, or counts, seconds each);
- Ex(feats): S x exp(beta . z), one beta for all classes and hours, z standardised facts,
  fitted by Gauss-Newton on L2 in seconds (xrmse's loss);
- GBM(groups, rounds): gbm.py's LightGBM on the residual to S (log link, L2 in seconds),
  road and bus facts in separate interaction groups.
"""
import os
import sys

import lightgbm as lgb
import numpy as np
import pyarrow.parquet as pq

from lib import EVAL, PROP

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "bus"))
from common import CLASSES, Bootstrap, score  # noqa: E402

S_COLS = ["base_s", "sig_minor", "sig_major", "n_ss", "n_mid", "n_near", "n_far", "n_other"]
ROAD = ["class_code", "length_m", "base_pace", "r_speed", "r_limit", "r_limit_gap", "r_tagged", "r_lanes", "r_density",
        "r_oneway", "r_link", "r_turn_lanes", "r_bridge", "r_curv", "r_roundabout", "r_inter_pkm", "r_access_pkm",
        "sig_pkm", "sig_major_pkm", "ss_pkm", "r_meets_bigger_pkm", "r_inter_500", "r_inter_1500",
        "r_sig_500", "r_sig_1500", "r_access_500", "r_access_1500", "r_res_share_500", "r_major_km_500"]
BUSF = ["stops_pkm", "mid_pkm", "near_pkm", "far_pkm", "other_pkm", "b_turn_start", "b_turn_end", "b_inner_turns"]
OSM = ["o_poi_150", "o_poi_400", "o_bld_150", "o_bld_400", "o_parking_tagged", "o_parking"]
MIN_ROWS = 50


class Region:
    def __init__(self, name):
        self.name = name
        u = pq.read_table(f"{PROP}/{name}/units.parquet").to_pandas()
        km = u["length_m"] / 1000
        u = u.assign(sig_minor=u["n_sig"] - u["sig_major"], base_pace=u["base_s"] / u["length_m"], sig_pkm=u["n_sig"] / km,
                     sig_major_pkm=u["sig_major"] / km, ss_pkm=u["n_ss"] / km, mid_pkm=u["n_mid"] / km,
                     near_pkm=u["n_near"] / km, far_pkm=u["n_far"] / km, other_pkm=u["n_other"] / km,
                     stops_pkm=(u["n_mid"] + u["n_near"] + u["n_far"] + u["n_other"]) / km)
        self.u = u
        ce = pq.read_table(f"{PROP}/{name}/cells.parquet").to_pandas()
        self.uid = ce["unit"].to_numpy().astype(np.int64)
        self.dt = ce["day_type"].to_numpy().astype(np.int64)
        self.hr = ce["hour"].to_numpy().astype(np.int64)
        self.w = ce["n"].to_numpy().astype(float)
        self.y = ce["y"].to_numpy().astype(float)
        self.v = ce["v"].to_numpy().astype(float)
        self.n = len(self.y)
        g = lambda c: u[c].to_numpy()[self.uid]
        self.cls = g("class_code").astype(np.int64)
        self.lane = g("bus_lane").astype(bool)
        self.L = g("length_m").astype(float)
        self.fold = g("fold").astype(np.int64)
        self.test_fold = g("test_fold").astype(np.int64)
        self.route = g("route_id")
        self.XS = u[S_COLS].to_numpy().astype(float)[self.uid]
        self.cap = self.L * 3.6 / 130

    def col(self, c):
        return self.u[c].to_numpy().astype(float)[self.uid]

    def train(self, f=None, g=None):
        m = ~self.lane
        if f is not None:
            m &= self.fold != f
        if g is not None:
            m &= self.fold != g
        return m


def lsq(F, yy, ww):
    sw = np.sqrt(ww)
    keep = F.any(0)
    coef = np.zeros(F.shape[1])
    if keep.any():
        coef[keep], *_ = np.linalg.lstsq(F[:, keep] * sw[:, None], yy * sw, rcond=None)
    return coef


class WLS:
    """S (extra=[]) or S with extra regressor columns, fitted on rows of possibly several
    regions (pooled per group). `extra` maps a name to a function region -> column."""

    def __init__(self, extra=()):
        self.extra = list(extra)

    def X(self, R):
        cols = [R.XS] + [EXTRA[e](R)[:, None] for e in self.extra]
        return np.hstack(cols)

    def fit(self, parts):
        """parts: list of (region, mask)."""
        X = np.vstack([self.X(R)[m] for R, m in parts])
        y = np.concatenate([R.y[m] for R, m in parts])
        w = np.concatenate([R.w[m] for R, m in parts])
        cls = np.concatenate([R.cls[m] for R, m in parts])
        dt = np.concatenate([R.dt[m] for R, m in parts])
        hr = np.concatenate([R.hr[m] for R, m in parts])
        self.coef = []
        for lev in range(3):
            gk = [(cls * 3 + dt) * 24 + hr, cls * 3 + dt, cls][lev]
            d = {}
            for gv in np.unique(gk):
                m = gk == gv
                if m.sum() >= MIN_ROWS:
                    d[gv] = lsq(X[m], y[m], w[m])
            self.coef.append(d)
        return self

    def predict(self, R, mask=None):
        mask = np.ones(R.n, bool) if mask is None else mask
        X = self.X(R)
        out = np.full(R.n, np.nan)
        for lev in range(3):
            gk = [(R.cls * 3 + R.dt) * 24 + R.hr, R.cls * 3 + R.dt, R.cls][lev]
            todo = mask & np.isnan(out)
            for gv in np.unique(gk[todo]):
                if gv in self.coef[lev]:
                    m = todo & (gk == gv)
                    out[m] = X[m] @ self.coef[lev][gv]
        return np.maximum(out, R.cap)


def _fill(x):
    return np.where(np.isfinite(x), x, 0.0)


# Extra WLS regressors, all length-scaled (per km of the fact) or counts.
EXTRA = {
    "turn_lanes": lambda R: R.L / 1000 * _fill(R.col("r_turn_lanes")),
    "lanes": lambda R: R.L / 1000 * _fill(R.col("r_lanes")),
    "inter": lambda R: R.L / 1000 * _fill(R.col("r_inter_pkm")),
    "access": lambda R: R.L / 1000 * _fill(R.col("r_access_pkm")),
    "meets_bigger": lambda R: R.L / 1000 * _fill(R.col("r_meets_bigger_pkm")),
    "limit_gap": lambda R: R.L / 1000 * _fill(R.col("r_limit_gap")),
    "density": lambda R: R.L / 1000 * _fill(R.col("r_density")),
    "oneway": lambda R: R.L / 1000 * _fill(R.col("r_oneway")),
    "link": lambda R: R.L / 1000 * _fill(R.col("r_link")),
    "curv": lambda R: R.L / 1000 * _fill(R.col("r_curv")),
    "sig_500": lambda R: R.L / 1000 * np.log1p(_fill(R.col("r_sig_500"))),
    "inter_500": lambda R: R.L / 1000 * np.log1p(_fill(R.col("r_inter_500"))),
    "inter_1500": lambda R: R.L / 1000 * np.log1p(_fill(R.col("r_inter_1500"))),
    "access_500": lambda R: R.L / 1000 * np.log1p(_fill(R.col("r_access_500"))),
    "res_share_500": lambda R: R.L / 1000 * _fill(R.col("r_res_share_500")),
    "major_km_500": lambda R: R.L / 1000 * np.log1p(_fill(R.col("r_major_km_500"))),
    "poi_150": lambda R: R.L / 1000 * np.log1p(_fill(R.col("o_poi_150"))),
    "poi_400": lambda R: R.L / 1000 * np.log1p(_fill(R.col("o_poi_400"))),
    "bld_150": lambda R: R.L / 1000 * np.log1p(_fill(R.col("o_bld_150"))),
    "bld_400": lambda R: R.L / 1000 * np.log1p(_fill(R.col("o_bld_400"))),
}
# Features of the exp-linear form (intensive; standardised with the training rows' moments).
EXP = {
    "turn_lanes": lambda R: _fill(R.col("r_turn_lanes")),
    "lanes": lambda R: _fill(R.col("r_lanes")),
    "inter_pkm": lambda R: np.log1p(_fill(R.col("r_inter_pkm"))),
    "access_pkm": lambda R: np.log1p(_fill(R.col("r_access_pkm"))),
    "sig_pkm": lambda R: np.log1p(_fill(R.col("sig_pkm"))),
    "sig_major_pkm": lambda R: np.log1p(_fill(R.col("sig_major_pkm"))),
    "meets_bigger": lambda R: _fill(R.col("r_meets_bigger_pkm")),
    "limit_gap": lambda R: _fill(R.col("r_limit_gap")),
    "density": lambda R: _fill(R.col("r_density")),
    "oneway": lambda R: _fill(R.col("r_oneway")),
    "link": lambda R: _fill(R.col("r_link")),
    "curv": lambda R: _fill(R.col("r_curv")),
    "base_pace": lambda R: np.log(R.col("base_pace")),
    "length": lambda R: np.log(R.L),
    "sig_500": lambda R: np.log1p(_fill(R.col("r_sig_500"))),
    "inter_500": lambda R: np.log1p(_fill(R.col("r_inter_500"))),
    "inter_1500": lambda R: np.log1p(_fill(R.col("r_inter_1500"))),
    "access_500": lambda R: np.log1p(_fill(R.col("r_access_500"))),
    "res_share_500": lambda R: _fill(R.col("r_res_share_500")),
    "major_km_500": lambda R: np.log1p(_fill(R.col("r_major_km_500"))),
    "poi_150": lambda R: np.log1p(_fill(R.col("o_poi_150"))),
    "poi_400": lambda R: np.log1p(_fill(R.col("o_poi_400"))),
    "bld_150": lambda R: np.log1p(_fill(R.col("o_bld_150"))),
    "bld_400": lambda R: np.log1p(_fill(R.col("o_bld_400"))),
}


class ExpLin:
    """prior x exp(b0 + beta . z): z standardised on the training rows; the prior is a
    fitted WLS (S) given per region as an array."""

    def __init__(self, feats):
        self.feats = list(feats)

    def Z(self, R):
        if not self.feats:
            return np.ones((R.n, 1))
        Z = np.column_stack([EXP[f](R) for f in self.feats])
        return np.column_stack([np.ones(R.n), (Z - self.mu) / self.sd])

    def fit(self, parts, priors, iters=12):
        """parts: (region, mask); priors: per part, the prior's predictions for that region."""
        if self.feats:
            Zr = np.vstack([np.column_stack([EXP[f](R) for f in self.feats])[m] for R, m in parts])
            ww = np.concatenate([R.w[m] for R, m in parts])
            self.mu = np.average(Zr, axis=0, weights=ww)
            self.sd = np.sqrt(np.average((Zr - self.mu) ** 2, axis=0, weights=ww)) + 1e-9
        Z = np.vstack([self.Z(R)[m] for R, m in parts])
        p = np.concatenate([P[m] for (R, m), P in zip(parts, priors)])
        y = np.concatenate([R.y[m] for R, m in parts])
        w = np.concatenate([R.w[m] for R, m in parts])
        b = np.zeros(Z.shape[1])
        for _ in range(iters):
            mu = p * np.exp(Z @ b)
            J = Z * mu[:, None]
            A = (J * w[:, None]).T @ J + 1e-6 * np.eye(len(b)) * (w * mu * mu).sum() / len(b)
            step = np.linalg.solve(A, (J * w[:, None]).T @ (y - mu))
            b = b + np.clip(step, -1, 1)
            if np.abs(step).max() < 1e-6:
                break
        self.b = b
        return self

    def predict(self, R, prior):
        return prior * np.exp(self.Z(R) @ self.b)


def gbm_X(R, groups):
    cols = ROAD + (BUSF if "bus" in groups else []) + (OSM if "osm" in groups else [])
    X = np.column_stack([R.col(c) for c in cols] + [R.dt, R.hr]).astype(np.float32)
    return X, cols + ["day_type", "hour"]


def gbm_params(names, groups, leaves, min_data, threads=10):
    ti = [len(names) - 2, len(names) - 1]
    bus = set(BUSF)
    road_side = [i for i, c in enumerate(names[:-2]) if c not in bus]
    bus_side = [i for i, c in enumerate(names[:-2]) if c in bus]
    cons = [c + ti for c in (road_side, bus_side) if c]
    return dict(learning_rate=0.05, feature_fraction=0.8, bagging_fraction=0.8, bagging_freq=1, lambda_l2=10.0,
                max_bin=63, verbose=-1, num_threads=threads, seed=1, interaction_constraints=cons,
                num_leaves=leaves, min_data_in_leaf=min_data, categorical_feature=[names.index("class_code")])


def l2log(preds, data):
    y, w = data.get_label(), data.get_weight()
    mu = np.exp(preds)
    return w * (mu - y) * mu, w * mu * mu


class GBM:
    def __init__(self, groups, leaves=7, min_data=8000):
        self.groups, self.leaves, self.min_data = groups, leaves, min_data

    def fit(self, parts, priors, rounds):
        Xs, ys, ws, inits = [], [], [], []
        for (R, m), P in zip(parts, priors):
            X, self.names = gbm_X(R, self.groups)
            ok = m & np.isfinite(P)
            Xs.append(X[ok]); ys.append(R.y[ok]); ws.append(R.w[ok]); inits.append(np.log(P[ok]))
        y, w = np.concatenate(ys), np.concatenate(ws)
        w = w / np.average(y ** 2, weights=w)
        p = {**gbm_params(self.names, self.groups, self.leaves, self.min_data), "objective": l2log}
        ds = lgb.Dataset(np.vstack(Xs), y, weight=w, init_score=np.concatenate(inits), free_raw_data=False, params={"max_bin": 63})
        self.bst = lgb.train(p, ds, num_boost_round=rounds)
        return self

    def predict(self, R, prior, k=None):
        X, _ = gbm_X(R, self.groups)
        return prior * np.exp(self.bst.predict(X, num_iteration=k, raw_score=True))


def sq_err(pred, R, m):
    """Noise-corrected squared error sum and target square sum (xrmse's pieces)."""
    return (R.w[m] * ((pred[m] - R.y[m]) ** 2 - R.v[m])).sum(), (R.w[m] * R.y[m] ** 2).sum()


def calibrate(pred, R, cal, kind, k_class=2000.0, k_cell=500.0):
    """Multiplier per row of R from calibration rows `cal` (passage-weighted ratio of observed to
    predicted time): 'scalar'; 'class' (per class, shrunk to the scalar with k_class passages);
    'cell' (per class x day type x hour, shrunk to the class value with k_cell passages)."""
    w, y, p = R.w[cal], R.y[cal], pred[cal]
    r0 = (w * y).sum() / (w * p).sum()
    if kind == "scalar":
        return np.full(R.n, r0)
    cl = R.cls[cal]
    sy = np.bincount(cl, w * y, 8); sp = np.bincount(cl, w * p, 8); sn = np.bincount(cl, w, 8)
    # Shrink: (sum n y + k r0 mean_pred n) / (sum n p + k mean_pred n), i.e. k pseudo-passages at r0.
    mp = np.where(sn > 0, sp / np.maximum(sn, 1), 1.0)
    rc = (sy + k_class * mp * r0) / (sp + k_class * mp)
    if kind == "class":
        return rc[R.cls]
    gk = (cl * 3 + R.dt[cal]) * 24 + R.hr[cal]
    sy = np.bincount(gk, w * y, 576); sp = np.bincount(gk, w * p, 576); sn = np.bincount(gk, w, 576)
    mp = np.where(sn > 0, sp / np.maximum(sn, 1), 1.0)
    rcg = (sy + k_cell * mp * rc[np.arange(576) // 72]) / (sp + k_cell * mp)
    return rcg[(R.cls * 3 + R.dt) * 24 + R.hr]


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
