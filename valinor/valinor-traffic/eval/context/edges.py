"""Does the context prior survive per-edge windowing? Scored on Y2's route holdout rows.

The study (eval/propagation/ladder.py) fitted S x exp(b0 + beta . z) on bus stretches, with z
the stretch's own five features. `write-separated --context` applies it per edge, with each
edge's features over a window along its street (`valinor-traffic edge-context`). Here every
stretch's predicted time is the sum of its edges' predictions, as the tile writer's per-edge
prior would add up along it:

  pred = sum_e f_e * (time_factor * default_e + signal delay_e + stop-sign delay_e)
         + (bus-stop terms) * (length-weighted mean f_e),

with S's coefficients for the stretch's (class, day type, hour) cell, so with every f_e equal
this is the study's stretch-level S x f exactly (and the floor at 130 km/h is applied to S, as
there). Controls sit on the edge whose end has them (not spread over the 100 m approach as the
writer does: a second-order difference). Bus-stop terms stay in: the target is a bus's time.

Per route fold f, S and the context fit use only training rows (routes outside f, no bus
lane), as ladder.py; f_e is clamped to the fit's range on its own training rows, as the writer
clamps it. Variants:
  S             S alone (ladder.py's S_c; Y2's own S is pred_S)
  L_Ex5         the study's Ex5 (per-fold forward selection), from $PROP/pred/L_Ex5.parquet
  X5            the five fixed features, stretch level, the study's features (refitted here)
  X5_rs         the same with this code's stretch features (`edge-context --stretches-out`)
  E5_w<m>       X5's per-fold fit applied per edge, windows of +-m metres (m = 0: the edge alone)
  E5_dens       windowed (150 m) POIs, signals, and intersections; the edge's own turn lanes
                and pace
  E5_rust       the Rust per-fold fits (`fit-context` on make_cells.py's fold files) per edge
  R5, R5_w150   the running-part form ("running" fit): the factor on S's running time only

Writes $CTX/pred/<name>.parquet (score.py's contract), $CTX/score_<name>.txt (score.py),
and $CTX/edges.txt (this printout).

Usage: edges.py     (uv run --with duckdb --with numpy --with pyarrow --with pandas --with scipy
                     --with lightgbm, from this directory)
"""
import json
import os
import subprocess
import sys

import duckdb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, os.path.join(HERE, "..", "propagation"))
sys.path.insert(0, os.path.join(HERE, "..", "bus"))
from xlib import EXP, ExpLin, Region, WLS  # noqa: E402
from lib import PROP, y2_rows  # noqa: E402
from common import CLASSES, Tee, breakdown, compare  # noqa: E402

K = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
CTX = os.environ.get("CTX", f"{K}/context")
BUS = os.path.join(HERE, "..", "bus")
os.makedirs(f"{CTX}/pred", exist_ok=True)
sys.stdout = Tee(f"{CTX}/edges.txt")
FEATS = ["poi_150", "sig_pkm", "turn_lanes", "base_pace", "inter_500"]
RAW = ["poi_150", "signals_per_km", "turn_lane_share", "base_pace_s_per_m", "intersections_500"]


def transform(raw):
    """RawFeatures::transformed, on an (n, 5) array of raw features."""
    f = np.where(np.isfinite(raw), raw, 0.0)
    return np.column_stack([np.log1p(f[:, 0]), np.log1p(f[:, 1]), f[:, 2], np.log(raw[:, 3]), np.log1p(f[:, 4])])


R = Region("kcm")
NU = len(R.u)
print(f"KCM: {NU} stretches, {R.n} cells")

# ---------------------------------------------------------------------------------------------
# Per-edge S regressors, as prep_region.py computes them per stretch (copied from it, KCM only),
# checked to sum to its units.parquet columns exactly.
c = duckdb.connect()
G = f"{PROP}/graph"
nd = pq.read_table(f"{G}/nodes.parquet", columns=["node_id", "lat", "lon", "signal"]).to_pandas()
tr = pq.read_table(f"{G}/transitions.parquet").to_pandas()
node_index = {int(n): i for i, n in enumerate(nd["node_id"].to_numpy())}
parent = np.arange(len(nd))


def find(i):
    while parent[i] != i:
        parent[i] = parent[parent[i]]
        i = parent[i]
    return i


for a, b in zip(tr["node_id"].to_numpy(), tr["other_node_id"].to_numpy()):
    ia, ib = node_index.get(int(a)), node_index.get(int(b))
    if ia is None or ib is None:
        continue
    ra, rb = find(ia), find(ib)
    if ra != rb:
        parent[max(ra, rb)] = min(ra, rb)
canon = np.array([find(i) for i in range(len(nd))])
_, canon = np.unique(canon, return_inverse=True)
NC = canon.max() + 1
E = pq.read_table(f"{G}/edges.parquet").to_pandas()
E["s"] = canon[E["start_node"].map(node_index).to_numpy()]
en = E["end_node"].map(node_index)
E["e"] = np.where(en.isna(), -1, canon[en.fillna(0).astype(int).to_numpy()])
car = (E["fwd_auto"] == 1) | (E["rev_auto"] == 1)
road = E["road_use"].isin(["Some(Road)", "Some(Ramp)", "Some(TurnChannel)", "Some(LivingStreet)", "Some(CulDeSac)"]) & car
gi = {int(k): i for i, k in enumerate(E["edge_id"].to_numpy())}
opp_idx = E["opp_edge"].map(gi).fillna(-1).astype(int).to_numpy()
ri = np.nonzero(road.to_numpy())[0]
o = np.argsort(E["s"].to_numpy()[ri], kind="stable")
arm_e = ri[o]
arm_ptr = np.searchsorted(E["s"].to_numpy()[arm_e], np.arange(NC + 1))
ecls = E["class"].to_numpy()
S = c.sql(f"""select x.stretch_id unit, x.position, x.seq, x.edge_id, x.length_m, s.shape_id, s.first_seq, s.last_seq
  from '{K}/passages-rhd/stretch_edges.parquet' x join '{K}/eval-bus/stretches.parquet' s using (stretch_id) order by 1, 2""").fetchnumpy()
S = {k: np.asarray(v) for k, v in S.items()}
g = np.array([gi.get(int(e), -1) for e in S["edge_id"]])
assert (g >= 0).all()
sid = S["unit"].astype(np.int64)
w_e = S["length_m"].astype(float)
se = c.sql(f"select shape_id::varchar shape_id, seq, edge_id, shape_start_m, shape_end_m, signal_at_end, stop_sign_at_end "
           f"from read_csv_auto('{K}/shape-match-rhd/shape_edges.csv', types={{'shape_id': 'VARCHAR'}})").fetchnumpy()
seq_key = {(s, int(q)): i for i, (s, q) in enumerate(zip(se["shape_id"], se["seq"]))}
row = np.array([seq_key[(s, int(q))] for s, q in zip(S["shape_id"], S["seq"])])
shape_len = np.asarray(se["shape_end_m"])[row] - np.asarray(se["shape_start_m"])[row]
sig_end = np.asarray(se["signal_at_end"])[row].astype(bool)
ss_end = np.asarray(se["stop_sign_at_end"])[row].astype(bool)
nxt = np.full(len(g), -1)
for i in range(len(g)):
    k = seq_key.get((S["shape_id"][i], int(S["seq"][i]) + 1))
    if k is not None:
        nxt[i] = gi.get(int(se["edge_id"][k]), -1)
endn = E["e"].to_numpy()[g]
cross = np.full(len(g), 9)
for i in range(len(g)):
    n = endn[i]
    if n < 0:
        continue
    for a in arm_e[arm_ptr[n]:arm_ptr[n + 1]]:
        if a == opp_idx[g[i]] or a == nxt[i]:
            continue
        cross[i] = min(cross[i], ecls[a])
spd = E["speed"].to_numpy().astype(float)[g]
base_e = shape_len * 3.6 / spd
X_e = np.column_stack([base_e, (sig_end & (cross > 3)).astype(float), (sig_end & (cross <= 3)).astype(float), ss_end.astype(float)])
for j, col in enumerate(["base_s", "sig_minor", "sig_major", "n_ss"]):
    want = R.u[col].to_numpy() if col != "sig_minor" else R.u["n_sig"].to_numpy() - R.u["sig_major"].to_numpy()
    got = np.bincount(sid, X_e[:, j], NU)
    assert np.allclose(got, want, rtol=1e-12, atol=1e-9), col
print(f"per-edge S regressors for {len(g)} stretch edges; sums equal the study's per-stretch columns")
edge_ids = S["edge_id"].astype(np.uint64)


def edge_raw(path):
    """Raw features per stretch edge row from an edge_context parquet."""
    t = c.sql(f"select edge_id, {', '.join(RAW)} from '{path}'").fetchnumpy()
    order = np.argsort(t["edge_id"])
    ids = t["edge_id"][order]
    j = np.searchsorted(ids, edge_ids)
    assert (j < len(ids)).all() and (ids[np.minimum(j, len(ids) - 1)] == edge_ids).all(), "a stretch edge has no context"
    return np.column_stack([t[r][order][j] for r in RAW])


WINDOWS = [0, 75, 150, 300]
edge_feat = {m: edge_raw(f"{CTX}/edge_context_w{m}.parquet") for m in WINDOWS}

# ---------------------------------------------------------------------------------------------
# Feature agreement on bus stretches: the study's per-stretch features against this code's.
study_raw = np.column_stack([R.u["o_poi_150"], R.u["n_sig"] / (R.u["length_m"] / 1000), R.u["r_turn_lanes"],
                             R.u["base_s"] / R.u["length_m"], R.u["r_inter_500"]]).astype(float)
sc = pq.read_table(f"{CTX}/stretch_context.parquet").to_pandas().set_index("stretch_id").loc[np.arange(NU)]
rs_raw = sc[RAW].to_numpy()
# fit-context's own stretch features (from shape_edges.csv), on the stretches it fitted.
fr = pq.read_table(f"{CTX}/cells/rows_all.parquet").to_pandas().drop_duplicates(["shape_id", "stretch"])
stt = pq.read_table(f"{K}/eval-bus/stretches.parquet", columns=["stretch_id", "shape_id", "stretch"]).to_pandas()
fr = fr.merge(stt, on=["shape_id", "stretch"])
print("\n== feature agreement on bus stretches (raw values; r on the model's transforms)")
print(f"{'feature':<12} {'source':<26} {'n':>6} {'exact':>7} {'|d|<1%':>7} {'med|d|':>9} {'p99|d|':>9} {'r(T)':>7}")
for src, other, ids in (("edge-context stretches", rs_raw, np.arange(NU)),
                        ("fit-context rows", fr[RAW].to_numpy(), fr["stretch_id"].to_numpy())):
    a_all = transform(study_raw[ids])
    b_all = transform(other)
    for j, f in enumerate(FEATS):
        a, b = study_raw[ids, j], other[:, j]
        d = np.abs(a - b)
        rel = d / np.maximum(np.abs(a), 1e-9)
        r = np.corrcoef(a_all[:, j], b_all[:, j])[0, 1]
        print(f"{f:<12} {src:<26} {len(ids):>6} {np.mean(d < 1e-9):>7.3f} {np.mean((rel < 0.01) | (d < 1e-9)):>7.3f} "
              f"{np.median(d):>9.4g} {np.percentile(d, 99):>9.4g} {r:>7.4f}")
# Where intersections differ: the stretch midpoint and the counting radius are the same, so a
# difference is a node with a different arm count or position.
print("stretch length: edge-context sum of spans vs stretches.parquet: max |d| "
      f"{np.abs(sc['length_m'].to_numpy() - R.u['length_m'].to_numpy()).max():.3g} m")

# ---------------------------------------------------------------------------------------------
# Models.


def cell_coefs(wls):
    """Per cell row, S's coefficient vector (the group predict() uses), NaN where none."""
    out = np.full((R.n, 8), np.nan)
    have = np.zeros(R.n, bool)
    for lev in range(3):
        gk = [(R.cls * 3 + R.dt) * 24 + R.hr, R.cls * 3 + R.dt, R.cls][lev]
        todo = ~have
        for gv in np.unique(gk[todo]):
            if gv in wls.coef[lev]:
                m = todo & (gk == gv)
                out[m] = wls.coef[lev][gv]
                have[m] = True
    return out


def gn(Z, a, cst, y, w, iters=100):
    """ExpLin.fit's Gauss-Newton for mu = cst + a * exp(Z b) (cst = 0: ExpLin exactly)."""
    b = np.zeros(Z.shape[1])
    for _ in range(iters):
        s = a * np.exp(Z @ b)
        J = Z * s[:, None]
        A = (J * w[:, None]).T @ J + 1e-6 * np.eye(len(b)) * (w * s * s).sum() / len(b)
        step = np.linalg.solve(A, (J * w[:, None]).T @ (y - cst - s))
        b = b + np.clip(step, -1, 1)
        if np.abs(step).max() < 1e-6:
            return b
    raise RuntimeError("no convergence")


class Fit:
    """A context fit: standardisation, coefficients, clamp range (log factor)."""

    def __init__(self, mu, sd, b, lo, hi):
        self.mu, self.sd, self.b, self.lo, self.hi = np.asarray(mu), np.asarray(sd), np.asarray(b), lo, hi

    def log_factor(self, T, clamp=True):
        eta = self.b[0] + ((T - self.mu) / self.sd) @ self.b[1:]
        return np.clip(eta, self.lo, self.hi) if clamp else eta

    @classmethod
    def from_json(cls, d):
        return cls(d["mean"], d["sd"], [d["intercept"]] + d["beta"], d["min_log_factor"], d["max_log_factor"])


def fit_on(T, tr, a, cst):
    """The study's standardisation (passage-weighted, + 1e-9) and GN fit on training rows."""
    ww = R.w[tr]
    mu = np.average(T[tr], axis=0, weights=ww)
    sd = np.sqrt(np.average((T[tr] - mu) ** 2, axis=0, weights=ww)) + 1e-9
    Z = np.column_stack([np.ones(tr.sum()), (T[tr] - mu) / sd])
    b = gn(Z, a[tr], cst[tr], R.y[tr], ww)
    eta = Z @ b
    return Fit(mu, sd, b, eta.min(), eta.max())


class PairFit:
    """The per-edge form fitted as it is applied ("consistent fit"): a cell's prediction is
    sum over its stretch's edges of S_e * f_e (whole form; S_e the edge's share of S, scaled so
    the shares add up to the floored S) or S - running + sum_e running_e * f_e (running form),
    f_e = exp(b . [1, z_e]), fitted by Gauss-Newton on squared error in seconds, weighted by
    passages, on the training cells. z_e is standardised with the training pairs' moments,
    weighted by passages times the edge's share of S."""

    def __init__(self, T_e, C, Sp, S_raw, form, tr):
        ptr = np.searchsorted(sid, np.arange(NU + 1))
        cnt = (ptr[1:] - ptr[:-1])[R.uid]
        self.cell = np.repeat(np.arange(R.n), cnt)
        starts = ptr[R.uid]
        self.edge = np.arange(len(self.cell)) - np.repeat(np.cumsum(cnt) - cnt, cnt) + np.repeat(starts, cnt)
        ce, ed = self.cell, self.edge
        if form == "whole":
            stop = np.einsum("ij,ij->i", C[:, 4:], stop_cols)
            S_pair = np.einsum("ij,ij->i", C[ce, :4], X_e[ed]) + stop[ce] * w_e[ed] / lw[sid[ed]]
            self.S_pair = S_pair * (Sp / S_raw)[ce]
            self.fixed = np.zeros(R.n)
        else:
            self.S_pair = C[ce, 0] * X_e[ed, 0]
            self.fixed = S_raw - C[:, 0] * R.XS[:, 0]
        self.T_e = T_e
        trp = tr[ce]
        share = self.S_pair / np.bincount(ce, self.S_pair, R.n)[ce]
        ww = (R.w[ce] * share)[trp]
        self.mu = np.average(T_e[ed[trp]], axis=0, weights=ww)
        self.sd = np.sqrt(np.average((T_e[ed[trp]] - self.mu) ** 2, axis=0, weights=ww)) + 1e-9
        self.Z = np.column_stack([np.ones(len(ed)), (T_e[ed] - self.mu) / self.sd])
        b = np.zeros(6)
        cells = np.nonzero(tr)[0]
        y, w = R.y[cells], R.w[cells]
        for _ in range(100):
            s = self.S_pair * np.exp(self.Z @ b)
            pred = self.fixed + np.bincount(ce, s, R.n)
            J = np.column_stack([np.bincount(ce, s * self.Z[:, k], R.n) for k in range(6)])[cells]
            A = (J * w[:, None]).T @ J + 1e-6 * np.eye(6) * (w * (pred[cells] - self.fixed[cells]) ** 2).sum() / 6
            step = np.linalg.solve(A, (J * w[:, None]).T @ (y - pred[cells]))
            b = b + np.clip(step, -1, 1)
            if np.abs(step).max() < 1e-6:
                break
        else:
            raise RuntimeError("no convergence")
        self.b = b
        eta = self.Z[trp] @ b
        self.lo, self.hi = eta.min(), eta.max()

    def predict(self):
        eta = np.clip(self.Z @ self.b, self.lo, self.hi)
        return self.fixed + np.bincount(self.cell, self.S_pair * np.exp(eta), R.n)

    def fit(self):
        return Fit(self.mu, self.sd, self.b, self.lo, self.hi)


T_study = transform(study_raw)[R.uid]  # per cell
T_rs = transform(rs_raw)[R.uid]
assert np.allclose(np.column_stack([EXP[f](R) for f in FEATS]), T_study)
stop_cols = R.XS[:, 4:]  # per cell: the stretch's bus stops
preds = {}
clamp_bus = {}
rust_fits = {f: json.load(open(f"{CTX}/cells/fit_fold{f}.json")) for f in range(5)}
rust_all = json.load(open(f"{CTX}/cells/fit_all.json"))
CF = [0, 75, 150]
names = (["S", "X5", "X5_rs"] + [f"E5_w{m}" for m in WINDOWS] + ["E5_dens", "E5_rust"] + [f"E5_w{m}_cf" for m in CF]
         + ["E5_w0_cf_rust", "E5_w150_cf_rust", "R5", "R5_w0", "R5_w150", "R5_rust", "R5_w0_cf", "R5_w150_cf", "R5_w0_cf_rust", "R5_w150_cf_rust"])
pair_fits = {}
for k in names:
    preds[k] = np.full(R.n, np.nan)
lw = np.bincount(sid, w_e, NU)
fold_fits = {}
for f in range(5):
    tr, te = R.train(f), R.test_fold == f
    wls = WLS().fit([(R, tr)])
    Sp = wls.predict(R)
    C = cell_coefs(wls)
    S_raw = np.einsum("ij,ij->i", C, R.XS)
    assert np.allclose(np.maximum(S_raw, R.cap), Sp, equal_nan=True)
    preds["S"][te] = Sp[te]
    # Whole form, stretch level, study features: must equal ExpLin.
    fw = fit_on(T_study, tr, Sp, np.zeros(R.n))
    ex = ExpLin(FEATS).fit([(R, tr)], [Sp])
    assert np.allclose(fw.b, ex.b, atol=1e-8), (fw.b, ex.b)
    fold_fits[f] = fw
    preds["X5"][te] = (Sp * np.exp(fw.log_factor(T_study, clamp=False)))[te]
    fr_rs = fit_on(T_rs, tr, Sp, np.zeros(R.n))
    preds["X5_rs"][te] = (Sp * np.exp(fr_rs.log_factor(T_rs, clamp=False)))[te]
    # Running form, stretch level.
    run = C[:, 0] * R.XS[:, 0]
    fr_run = fit_on(T_study, tr, run, S_raw - run)
    preds["R5"][te] = (S_raw - run + run * np.exp(fr_run.log_factor(T_study, clamp=False)))[te]

    def per_edge(fe, form="whole"):
        """Stretch predictions from per-edge factors fe (per stretch-edge row)."""
        Xt = np.column_stack([np.bincount(sid, X_e[:, j] * fe, NU) for j in range(4)])[R.uid]
        fbar = (np.bincount(sid, w_e * fe, NU) / lw)[R.uid]
        if form == "whole":
            St = np.einsum("ij,ij->i", C[:, :4], Xt) + np.einsum("ij,ij->i", C[:, 4:], stop_cols) * fbar
            return Sp * St / S_raw
        return S_raw - run + C[:, 0] * Xt[:, 0]

    for m in WINDOWS:
        Te = transform(edge_feat[m])
        fe = np.exp(fw.log_factor(Te))
        preds[f"E5_w{m}"][te] = per_edge(fe)[te]
        lf = fw.log_factor(Te, clamp=False)
        clamp_bus[(f, m)] = (np.mean(lf < fw.lo), np.mean(lf > fw.hi))
    dens = edge_feat[150].copy()
    dens[:, 2:4] = edge_feat[0][:, 2:4]
    preds["E5_dens"][te] = per_edge(np.exp(fw.log_factor(transform(dens))))[te]
    rf = Fit.from_json(rust_fits[f]["whole"])
    preds["E5_rust"][te] = per_edge(np.exp(rf.log_factor(transform(edge_feat[150]))))[te]
    preds["R5_w150"][te] = per_edge(np.exp(fr_run.log_factor(transform(edge_feat[150]))), "running")[te]
    for m in (0, 150):
        rj = json.load(open(f"{CTX}/cells/fit_fold{f}_e{m}.json"))
        assert rj["whole"]["window_m"] == m and rj["running"]["window_m"] == m
        Te = transform(edge_feat[m])
        preds[f"E5_w{m}_cf_rust"][te] = per_edge(np.exp(Fit.from_json(rj["whole"]).log_factor(Te)))[te]
        preds[f"R5_w{m}_cf_rust"][te] = per_edge(np.exp(Fit.from_json(rj["running"]).log_factor(Te)), "running")[te]
    rr = Fit.from_json(rust_fits[f]["running"])
    preds["R5_rust"][te] = per_edge(np.exp(rr.log_factor(transform(edge_feat[150]))), "running")[te]
    for m in CF:
        pf = PairFit(transform(edge_feat[m]), C, Sp, S_raw, "whole", tr)
        preds[f"E5_w{m}_cf"][te] = pf.predict()[te]
        pair_fits[(f, m)] = pf.b
    pr = PairFit(transform(edge_feat[150]), C, Sp, S_raw, "running", tr)
    preds["R5_w150_cf"][te] = pr.predict()[te]
    pair_fits[(f, "run150")] = pr.b
    pr0 = PairFit(transform(edge_feat[0]), C, Sp, S_raw, "running", tr)
    preds["R5_w0_cf"][te] = pr0.predict()[te]
    pair_fits[(f, "run0")] = pr0.b
    preds["R5_w0"][te] = per_edge(np.exp(fr_run.log_factor(transform(edge_feat[0]))), "running")[te]
    print(f"fold {f}: consistent fit w150 b = {np.round(pair_fits[(f, 150)], 4).tolist()}; running {np.round(pr.b, 4).tolist()}")
    print(f"fold {f}: consistent fit w0 b = {np.round(pair_fits[(f, 0)], 4).tolist()}; running {np.round(pr0.b, 4).tolist()}")
    print(f"fold {f}: X5 b = {np.round(fw.b, 4).tolist()}  Rust fold fit b = "
          f"{np.round([rust_fits[f]['whole']['intercept']] + rust_fits[f]['whole']['beta'], 4).tolist()}")

print("\n== clamp on bus-stretch edges (share of edge rows below / above the fold's training range)")
for m in WINDOWS:
    lo = np.mean([clamp_bus[(f, m)][0] for f in range(5)])
    hi = np.mean([clamp_bus[(f, m)][1] for f in range(5)])
    print(f"  window {m:>3} m: low {lo:.4f}  high {hi:.4f}")

# ---------------------------------------------------------------------------------------------
# Coefficients on all routes: the study's form refitted here vs fit-context on the same cells.
Sp_all = WLS().fit([(R, R.train())]).predict(R)
fa = fit_on(T_study, R.train(), Sp_all, np.zeros(R.n))
fa_rs = fit_on(T_rs, R.train(), Sp_all, np.zeros(R.n))
print("\n== all-route coefficients (intercept, then per sd of poi_150, sig_pkm, turn_lanes, base_pace, inter_500)")
print(f"  study features, study S (ladder.py's Ex5 form) {np.round(fa.b, 4).tolist()}")
print(f"  this code's stretch features, study S         {np.round(fa_rs.b, 4).tolist()}")
print(f"  fit-context on the study's cells               {np.round([rust_all['whole']['intercept']] + rust_all['whole']['beta'], 4).tolist()}")
# Solver check: the study's GN on fit-context's own rows gives fit-context's coefficients.
rows = pq.read_table(f"{CTX}/cells/rows_all.parquet").to_pandas()
Tr = transform(rows[RAW].to_numpy())
ww = rows["passages"].to_numpy()
mu = np.average(Tr, axis=0, weights=ww)
sd = np.sqrt(np.average((Tr - mu) ** 2, axis=0, weights=ww)) + 1e-9
Z = np.column_stack([np.ones(len(rows)), (Tr - mu) / sd])
bp = gn(Z, rows["prior_s"].to_numpy(), np.zeros(len(rows)), rows["seconds"].to_numpy(), ww)
br = gn(Z, rows["running_s"].to_numpy(), rows["fixed_s"].to_numpy(), rows["seconds"].to_numpy(), ww)
rb = np.array([rust_all["whole"]["intercept"]] + rust_all["whole"]["beta"])
rrb = np.array([rust_all["running"]["intercept"]] + rust_all["running"]["beta"])
print(f"  solver check on fit-context's rows: max |d| whole {np.abs(bp - rb).max():.2e}, running {np.abs(br - rrb).max():.2e}; "
      f"mean {np.abs(mu - rust_all['whole']['mean']).max():.2e}, sd {np.abs(sd - rust_all['whole']['sd']).max():.2e}")

# The same for the per-edge (consistent) fits, on fit-context's own rows and parts.
for m in (0, 150):
    rj = json.load(open(f"{CTX}/cells/fit_all_e{m}.json"))
    rows = pq.read_table(f"{CTX}/cells/rows_all_e{m}.parquet").to_pandas()
    parts = pq.read_table(f"{CTX}/cells/parts_all_e{m}.parquet").to_pandas()
    pr = parts["row"].to_numpy().astype(np.int64)
    Tp = transform(parts[RAW].to_numpy())
    for form, col, fixed in (("whole", "whole_s", np.zeros(len(rows))), ("running", "running_s", rows["fixed_s"].to_numpy())):
        a_p = parts[col].to_numpy()
        tot = np.bincount(pr, a_p, len(rows))
        wp = rows["passages"].to_numpy()[pr] * a_p / tot[pr]
        mu = (wp[:, None] * Tp).sum(0) / wp.sum()
        sd = np.sqrt((wp[:, None] * (Tp - mu) ** 2).sum(0) / wp.sum()) + 1e-9
        Z = np.column_stack([np.ones(len(pr)), (Tp - mu) / sd])
        b = np.zeros(6)
        y, w = rows["seconds"].to_numpy(), rows["passages"].to_numpy()
        for _ in range(100):
            sp = a_p * np.exp(Z @ b)
            pred = fixed + np.bincount(pr, sp, len(rows))
            J = np.column_stack([np.bincount(pr, sp * Z[:, k], len(rows)) for k in range(6)])
            A = (J * w[:, None]).T @ J + 1e-6 * np.eye(6) * (w * (pred - fixed) ** 2).sum() / 6
            step = np.linalg.solve(A, (J * w[:, None]).T @ (y - pred))
            b = b + np.clip(step, -1, 1)
            if np.abs(step).max() < 1e-6:
                break
        rb = np.array([rj[form]["intercept"]] + rj[form]["beta"])
        print(f"  per-edge solver check (window {m}, {form}): max |d| {np.abs(b - rb).max():.2e}; "
              f"mean {np.abs(mu - rj[form]['mean']).max():.2e}; b = {np.round(b, 4).tolist()}")

# ---------------------------------------------------------------------------------------------
# Y2 rows.
y2 = y2_rows()
key = (R.uid * 3 + R.dt) * 24 + R.hr
o = np.argsort(key)
rk = (y2["stretch_id"].to_numpy() * 3 + y2["day_type"].to_numpy()) * 24 + y2["hour"].to_numpy()
j = o[np.searchsorted(key[o], rk)]
assert (key[j] == rk).all()
assert (R.test_fold[j] == y2["fold"].to_numpy()).all()
P = {"S_y2": y2["pred_S"].to_numpy()}
lex = pq.read_table(f"{PROP}/pred/L_Ex5.parquet").to_pandas()
lk = (lex["stretch_id"].to_numpy() * 3 + lex["day_type"].to_numpy()) * 24 + lex["hour"].to_numpy()
lo_ = np.argsort(lk)
P["L_Ex5"] = lex["pred_s"].to_numpy()[lo_[np.searchsorted(lk[lo_], rk)]]
for k in names:
    P[k] = preds[k][j]
    assert np.isfinite(P[k]).all(), k
    path = f"{CTX}/pred/{k}.parquet"
    pq.write_table(pa.table({"fold": y2["fold"].to_numpy(), "stretch_id": y2["stretch_id"].to_numpy(),
                             "day_type": y2["day_type"].to_numpy(), "hour": y2["hour"].to_numpy(),
                             "pred_s": P[k].astype(float)}), path)
    r = subprocess.run([sys.executable, "score.py", path, "--name", k], cwd=BUS, capture_output=True, text=True)
    open(f"{CTX}/score_{k}.txt", "w").write(r.stdout + r.stderr)
    if r.returncode:
        raise RuntimeError(r.stderr)
t, w, v = y2["target_s"].to_numpy(), y2["n"].to_numpy().astype(float), y2["var_s2"].to_numpy()
cl = {"route": y2["route_id"].to_numpy(), "stretch": y2["stretch_id"].to_numpy()}
order = ["S_y2", "S", "L_Ex5"] + names[1:]
P = {k: P[k] for k in order}
print(f"\n== Y2 rows: {len(t)} cells, {int(w.sum())} passages; deltas against S (pp, 95% paired bootstrap)")
compare(P, t, w, cl, "S", v=v, B=200)
print("\n== deltas against X5 (stretch-level five-feature fit)")
compare(P, t, w, cl, "X5", v=v, B=200)
print("\nby road class (med / mape / bias / xrmse)")
breakdown({k: P[k] for k in ("S", "L_Ex5", "X5", "E5_w150", "E5_w0_cf", "R5_w150", "R5_w0_cf")}, t, w,
          np.array([CLASSES.index(x) for x in y2["road_class"]]), CLASSES, "class", v=v)
