"""Shared pieces of the road-pooling evaluation: passages by pattern unit, the training-side model
(per-unit and pooled cell sums, the route-term regression, variance components), held-out
targets, and every predictor. Imported by the scripts; not run on its own.

Notation (all per training mask):
- unit cell c = (unit, day type, hour); segment cell g = (segment, day type, hour);
  segment-route cell r = (segment, route, day type, hour);
- N_c, S_c: training passages and sum of `unflagged_s` in c; own_c = S_c / N_c;
- route terms t_c = x_u . beta + gamma * trolley_u * m_g: the seconds the unit's own stops (by
  class), a turn out of / into the segment (> 45 deg), and (KCM) trolleybuses add, fit as a
  within-segment-cell regression of unit-cell means on unit facts (weights min(N_c, 30));
  m_g is g's raw pooled mean. `plus` adds shape-start / shape-end on the segment, timepoints,
  stops on the links just before / after, and RapidRide;
- corrected level L_g = sum_c (S_c - N_c t_c) / N_g: the segment's time with every route term
  at zero (the car-relevant level).

Predictors of a target unit cell (what one route will see on that road then):
- `own` (a): own_c (today's estimator on road units);
- `pool` (b): S_g / N_g, every route on the segment, raw;
- `corr` (c): L_g + t_c; `corrp`: the same with the `plus` terms; `_xself`: from the other
  units only; `_xroute`: from other routes only (the route held out on the segment);
- `today_xroute`: other routes' unit cells, less the fixed per-stop seconds of
  `write-separated` (StopSeconds::MEASURED), passage-weighted as `ratios` pools stretch paces
  per edge, plus the target's stop seconds: today's rule transposed to road units, for a route
  with no history; `today10_xroute`: only other units' cells with >= 10 passages;
- `eb` (d): lambda own_c + (1 - lambda) corr_xself_c, precision-weighted:
  lambda = N_c / (N_c + k'), k' = 1 / (1 / k + 1 / n_x) with n_x the other units' passages
  behind the prior and k = s2 / tau2 from training variance components (s2: per-passage variance of a unit-cell mean,
  day-clustered, relative to the cell mean squared; tau2: the persistent between-unit variance
  of own_c - corr_xself_c beyond sampling, same scale); `eb_cv`: k from inner CV instead;
- `off` (f): corr_xself_c x rho_u, rho_u the unit's own time over its other-unit prediction
  across all its training cells (ratio of sums, clipped to [1/3, 3]), shrunk toward 1 with
  k_f = s2 / tau2_f;
- `ebo` (g): lambda own_c + (1 - lambda) off_c, with k_g = s2 / tau2_g (the hour-specific
  residual between-unit variance once the unit's offset is known).
Every level is floored at the segment's length at 130 km/h (separated.rs MAX_KPH).
Where a pooled quantity has no passages, `eb`, `off`, `ebo` fall back to `own` (and vice versa).
"""
import importlib.util
import os

import numpy as np
import pyarrow.parquet as pq

# The bus harness' metrics, bootstrap and printing (eval/bus/common.py), loaded under another name.
_spec = importlib.util.spec_from_file_location(
    "bus_common", os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "bus", "common.py"))
bus = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(bus)
CLASSES, PERIODS, Bootstrap, Tee, breakdown, compare, day_type, period, score = (
    bus.CLASSES, bus.PERIODS, bus.Bootstrap, bus.Tee, bus.breakdown, bus.compare, bus.day_type, bus.period, bus.score)

HOLIDAY = 65
MIN_TRAIN = 10  # the harness' base-cell training threshold
MIN_TARGET = 3  # held-out passages a target cell needs
STOP_S_FIXED = np.array([2.34, 3.74, 0.0, 1.95, 4.96])  # StopSeconds::MEASURED: mid far near both other
BANDS = [(0, 0), (1, 2), (3, 9), (10, 29), (30, 99), (100, 299), (300, 10 ** 9)]
BAND_NAMES = ["0", "1-2", "3-9", "10-29", "30-99", "100-299", ">=300"]
K_GRID = [0, 1, 3, 10, 30, 100, 300, 1e9]
W_CAP = 30.0
MAX_KPH = 130.0  # separated.rs: no time below the length at this speed


def out_dir():
    return os.environ.get("ROAD_POOLING", "/mnt/maps/cardinal/gtfsrt-traffic/kcm/road-pooling")


class Data:
    def __init__(self, d=None):
        d = d or out_dir()
        self.dir = d
        t = pq.read_table(f"{d}/passages.parquet")
        col = lambda n, dt: t.column(n).to_numpy().astype(dt, copy=False)
        self.unit = col("unit", np.int64)
        self.seg = col("seg", np.int64)
        self.day = col("day", np.int16)
        self.dow = col("dow", np.int16)
        self.hour = col("hour", np.int16)
        self.u = col("u", np.float64)
        del t
        self.week = self.day // 7
        self.dt = day_type(self.dow)
        self.tod = (self.dt * 24 + self.hour).astype(np.int64)
        U = pq.read_table(f"{d}/units.parquet").to_pydict()
        U = {k: np.array(v) for k, v in U.items()}
        assert (U["unit"] == np.arange(len(U["unit"]))).all()
        self.U = U
        self.nu = len(U["unit"])
        S = pq.read_table(f"{d}/segments.parquet").to_pydict()
        self.S = {k: np.array(v) for k, v in S.items()}
        self.ns = len(self.S["seg"])
        self.useg = U["seg"].astype(np.int64)
        _, self.usr = np.unique(U["seg"].astype(np.int64) * 100000 + U["route"].astype(np.int64), return_inverse=True)
        self.nsr = self.usr.max() + 1
        self.c = self.unit * 72 + self.tod
        f = lambda k: np.nan_to_num(U[k].astype(float))
        stops = np.stack([f("mid"), f("far"), f("near"), f("both"), f("other")], 1)
        out45 = (np.nan_to_num(U["turn_out"].astype(float)) > 45).astype(float)
        in45 = (np.nan_to_num(U["turn_in"].astype(float)) > 45).astype(float)
        self.X = {"corr": np.column_stack([stops, out45, in45]),
                  "corrp": np.column_stack([stops, out45, in45, f("starts"), f("ends"), f("timepoints"),
                                            f("stops_before"), f("stops_after"), f("rapid")])}
        self.xnames = {"corr": ["mid", "far", "near", "both", "other", "turn_out45", "turn_in45"],
                       "corrp": ["mid", "far", "near", "both", "other", "turn_out45", "turn_in45", "starts", "ends",
                                 "timepoints", "stops_before", "stops_after", "rapid"]}
        self.trolley = f("trolley")
        self.has_trolley = self.trolley.max() > 0
        self.stop_fixed = stops @ STOP_S_FIXED
        self.cls_u = U["class_code"].astype(np.int64)
        self.lane_u = U["bus_lane"].astype(bool)
        tro = np.nan_to_num(U["turn_out"].astype(float), nan=0)
        tri = np.nan_to_num(U["turn_in"].astype(float), nan=0)
        self.carlike = ((U["stops"] == 0) & (tro < 20) & (tri < 20) & (U["starts"] == 0) & (U["ends"] == 0)
                        & (self.trolley < 0.2) & ~np.isnan(U["turn_out"].astype(float))
                        & ~np.isnan(U["turn_in"].astype(float)))
        weeks, cnt = np.unique(self.day[self.day != HOLIDAY] // 7, return_counts=True)
        days = [len(np.unique(self.day[(self.week == w) & (self.day != HOLIDAY)])) for w in weeks]
        self.folds = [int(w) for w, nd in zip(weeks, days) if nd >= 3]
        self.ok = self.day != HOLIDAY


def bc(k, w, n):
    return np.bincount(k, w, n)


def div(a, b):
    with np.errstate(invalid="ignore", divide="ignore"):
        return np.where(b > 0, a / np.where(b > 0, b, 1), np.nan)


class Model:
    """Everything the predictors need, from the training passages `mask` (and `u`, the
    per-passage times, so a planted copy can be passed)."""

    def __init__(self, D, mask, u=None, beta=None):
        u = D.u if u is None else u
        nc = D.nu * 72
        c = D.c[mask]
        uu = u[mask]
        self.D = D
        self.N = bc(c, None, nc)
        self.Sm = bc(c, uu, nc)
        half = (D.day[mask] % 2 == 0)
        nA = bc(c, half.astype(float), nc)
        sA = bc(c, uu * half, nc)
        self.own = div(self.Sm, self.N)
        A, B = div(sA, nA), div(self.Sm - sA, self.N - nA)
        self.V = np.where((nA > 0) & (self.N - nA > 0), (A - B) ** 2 * nA * (self.N - nA) / np.maximum(self.N, 1) ** 2, np.nan)
        ucell = np.arange(nc) // 72
        tod = np.arange(nc) % 72
        self.floor_c = D.U["length_m"].astype(float)[ucell] * 3.6 / MAX_KPH
        self.gk = D.useg[ucell] * 72 + tod  # segment cell of each unit cell
        self.rk = D.usr[ucell] * 72 + tod
        self.ucell = ucell
        ng, nr = D.ns * 72, D.nsr * 72
        self.Ng = bc(self.gk, self.N, ng)
        self.Sg = bc(self.gk, self.Sm, ng)
        self.Nr = bc(self.rk, self.N, nr)
        self.Sr = bc(self.rk, self.Sm, nr)
        mg = div(self.Sg, self.Ng)
        self.mg_c = mg[self.gk]
        # Variance components, relative to the cell mean squared.
        ok = (self.N >= 4) & np.isfinite(self.V) & (self.own > 0)
        self.s2 = (self.N[ok] * self.V[ok]).sum() / (self.own[ok] ** 2).sum()
        # Route-term regressions.
        self.beta, self.t = {}, {}
        for name in ("corr", "corrp"):
            b = self.fit_terms(D.X[name]) if beta is None else beta[name]
            self.beta[name] = b
            p = D.X[name].shape[1]
            t = D.X[name][ucell] @ b[:p]
            if D.has_trolley:
                t = t + b[p] * D.trolley[ucell] * np.nan_to_num(self.mg_c)
            self.t[name] = t
        self.adj = {}
        for name in self.t:
            sadj = self.Sm - self.N * self.t[name]
            self.adj[name] = (sadj, bc(self.gk, sadj, ng), bc(self.rk, sadj, nr))
        # today_xroute: other routes' cells less the fixed stop seconds, passage-weighted (as
        # `ratios` pools stretch paces per edge); today10_xroute: only cells with >= MIN_TRAIN.
        st = self.Sm - self.N * D.stop_fixed[ucell]
        self.today = {}
        for name, big in (("today", np.ones(nc, bool)), ("today10", self.N >= MIN_TRAIN)):
            self.today[name] = (bc(self.gk, st * big, ng), bc(self.gk, self.N * big, ng),
                                bc(self.rk, st * big, nr), bc(self.rk, self.N * big, nr))
        # Between-unit variance of own - corr_xself (cells with >= 10 passages on both sides).
        cx = self.level("corr", "xself")
        nx = self.Ng[self.gk] - self.N
        m = (self.N >= MIN_TRAIN) & (nx >= MIN_TRAIN) & np.isfinite(cx) & (self.own > 0)
        o2 = self.own[m] ** 2
        d2 = (self.own[m] - cx[m]) ** 2 - self.s2 * o2 / self.N[m] - self.s2 * o2 / nx[m]
        self.tau2 = max(d2.sum() / o2.sum(), 1e-6)
        self.k = self.s2 / self.tau2
        # Unit offsets rho_u over every training cell with a positive other-unit prediction.
        has = (self.N > 0) & np.isfinite(cx) & (cx > self.floor_c)
        num = bc(ucell[has], self.Sm[has], D.nu)
        den = bc(ucell[has], (self.N * cx)[has], D.nu)
        self.Nt = bc(ucell[has], self.N[has], D.nu)
        rho = np.clip(div(num, den), 1 / 3, 3)
        mm = (self.Nt >= 30) & np.isfinite(rho)
        e = (rho[mm] - 1) ** 2 - self.s2 / self.Nt[mm]
        e = e[e <= np.quantile(e, 0.99)]  # a few broken units would set the scale otherwise
        self.tau2_f = max(e.mean(), 1e-6)
        self.k_f = self.s2 / self.tau2_f
        self.rho = np.where(np.isfinite(rho), 1 + (rho - 1) * self.Nt / (self.Nt + self.k_f), 1.0)
        off = cx * self.rho[ucell]
        m2 = (self.N >= MIN_TRAIN) & np.isfinite(off) & (self.own > 0)
        o2 = self.own[m2] ** 2
        self.tau2_g = max((((self.own[m2] - off[m2]) ** 2 - self.s2 * o2 / self.N[m2]).sum()) / o2.sum(), 1e-6)
        self.k_g = self.s2 / self.tau2_g

    def fit_terms(self, X):
        D = self.D
        ucell = np.arange(D.nu * 72) // 72
        m = self.N > 0
        gk = self.gk[m]
        units_in_g = bc(gk, None, D.ns * 72)
        m[m] = units_in_g[gk] >= 2
        idx = np.nonzero(m)[0]
        gk = self.gk[idx]
        y = self.own[idx]
        Xr = X[ucell[idx]]
        if D.has_trolley:
            Xr = np.column_stack([Xr, D.trolley[ucell[idx]] * self.mg_c[idx]])
        w = np.minimum(self.N[idx], W_CAP)
        ng = D.ns * 72
        sw = bc(gk, w, ng)
        y = y - (bc(gk, w * y, ng) / np.maximum(sw, 1e-12))[gk]
        Xd = np.empty_like(Xr)
        for j in range(Xr.shape[1]):
            Xd[:, j] = Xr[:, j] - (bc(gk, w * Xr[:, j], ng) / np.maximum(sw, 1e-12))[gk]
        A = (Xd * w[:, None]).T @ Xd + 1e-6 * np.eye(Xd.shape[1])
        return np.linalg.solve(A, (Xd * w[:, None]).T @ y)

    def level(self, name, excl=None, cells=None):
        """L_g + t_c for unit cells `cells` (all if None): `excl` None, 'xself' or 'xroute'."""
        cells = np.arange(self.D.nu * 72) if cells is None else cells
        s, sg, sr = self.adj[name]
        g, r = self.gk[cells], self.rk[cells]
        if excl is None:
            num, den = sg[g], self.Ng[g]
        elif excl == "xself":
            num, den = sg[g] - s[cells], self.Ng[g] - self.N[cells]
        else:
            num, den = sg[g] - sr[r], self.Ng[g] - self.Nr[r]
        with np.errstate(invalid="ignore", divide="ignore"):
            lv = np.where(den > 0.5, num / np.where(den > 0.5, den, 1), np.nan)
        return np.maximum(lv + self.t[name][cells], self.floor_c[cells])

    def car_level(self, name="corr"):
        """L_g per segment cell (route terms at zero)."""
        return div(self.adj[name][1], self.Ng)

    def predict(self, cells, k_cv=None):
        D = self.D
        N, own = self.N[cells], self.own[cells]
        g, r = self.gk[cells], self.rk[cells]
        P = {"own": own,
             "pool": div(self.Sg[g], self.Ng[g]),
             "pool_xself": div(self.Sg[g] - self.Sm[cells], self.Ng[g] - N),
             "pool_xroute": div(self.Sg[g] - self.Sr[r], self.Ng[g] - self.Nr[r])}
        for name in ("corr", "corrp"):
            P[name] = self.level(name, None, cells)
            P[name + "_xself"] = self.level(name, "xself", cells)
            P[name + "_xroute"] = self.level(name, "xroute", cells)
        for name, (a, b, c_, d_) in self.today.items():
            P[name + "_xroute"] = np.maximum(div(a[g] - c_[r], b[g] - d_[r]) + D.stop_fixed[self.ucell[cells]],
                                             self.floor_c[cells])
        nx = self.Ng[g] - N  # passages behind the other-unit prior

        def blend(k, prior):
            # Precision weights: own mean ~ s2 / N, prior ~ tau2 + s2 / nx (k = s2 / tau2), so
            # lambda = N / (N + k'), k' = 1 / (1 / k + 1 / nx).
            kk = 1.0 / (1.0 / max(k, 1e-9) + 1.0 / np.maximum(nx, 1e-9)) if k < 1e9 else np.full(len(N), 1e9)
            lam = np.where(N > 0, N / (N + kk), 0.0)
            p = lam * np.nan_to_num(own) + (1 - lam) * np.nan_to_num(prior)
            p = np.where(np.isfinite(prior), p, own)
            return np.where((N > 0) | np.isfinite(prior), p, np.nan)

        cx = P["corr_xself"]
        P["eb"] = blend(self.k, cx)
        off = cx * self.rho[self.ucell[cells]]
        P["off"] = np.where(np.isfinite(off), off, own)
        P["ebo"] = blend(self.k_g, off)
        if k_cv is not None:
            P["eb_cv"] = blend(k_cv[0], cx)
            P["ebo_cv"] = blend(k_cv[1], off)
        return P


class Targets:
    """Held-out unit cells (unit, day type, hour) over the passages in `mask` (one week): count,
    mean, and the split-half variance of the mean (random halves, seeded)."""

    def __init__(self, D, mask, u=None, min_n=MIN_TARGET, seed=11):
        u = D.u if u is None else u
        idx = np.nonzero(mask)[0]
        key = D.c[idx]
        rnd = np.random.default_rng(seed).random(len(idx))
        o = np.lexsort((rnd, key))
        uniq, start, cnt = np.unique(key[o], return_index=True, return_counts=True)
        rank = np.arange(len(o)) - np.repeat(start, cnt)
        cell = np.repeat(np.arange(len(uniq)), cnt)
        uo = u[idx][o]
        n = cnt.astype(float)
        s = np.bincount(cell, uo, len(uniq))
        a = rank % 2 == 0
        nA = np.bincount(cell, a.astype(float), len(uniq))
        sA = np.bincount(cell, uo * a, len(uniq))
        with np.errstate(invalid="ignore", divide="ignore"):
            A, B = sA / nA, (s - sA) / (n - nA)
            v = (A - B) ** 2 * nA * (n - nA) / n ** 2
        keep = cnt >= min_n
        self.cells = uniq[keep]
        self.n = n[keep]
        self.target = (s / n)[keep]
        self.v = v[keep]


def band_of(n):
    b = np.zeros(len(n), np.int64)
    for i, (lo, hi) in enumerate(BANDS):
        b[(n >= lo) & (n <= hi)] = i
    return b


def inner_k(D, train_weeks, u=None):
    """k for `eb` and `ebo` by inner CV: 3 inner folds of whole training weeks (round robin),
    least passage-weighted squared error on inner targets, grid K_GRID."""
    weeks = sorted(train_weeks)
    err = np.zeros((2, len(K_GRID)))
    for g in [weeks[i::3] for i in range(3)]:
        te = D.ok & np.isin(D.week, g)
        tr = D.ok & np.isin(D.week, weeks) & ~te
        M = Model(D, tr, u)
        T = Targets(D, te, u)
        N = M.N[T.cells]
        m = N > 0
        cells = T.cells[m]
        for i, k in enumerate(K_GRID):
            M.k, M.k_g = k, k
            P = M.predict(cells)
            for j, name in enumerate(("eb", "ebo")):
                err[j, i] += np.nansum(T.n[m] * (P[name] - T.target[m]) ** 2)
    return K_GRID[int(np.argmin(err[0]))], K_GRID[int(np.argmin(err[1]))]
