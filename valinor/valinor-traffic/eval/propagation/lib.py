"""Shared pieces of the propagation experiments: loading prep.py's tables, Y2's fold rules, S
refitted exactly as eval/bus/y2.py does it, and writing / scoring predictions.

Y2's rules, restated (eval/bus/README.md): in fold f, training rows are the cells of stretches
whose route is not in fold f, without bus lane; test rows are the Y2 rows of fold f. Nested
tuning inside fold f uses the other folds g != f as inner folds: inner training = stretches of
routes in neither f nor g (no bus lane), inner validation = stretches of fold g whose every
edge is covered, among routes outside f, only by routes in g (the outer rule, one level down),
so validation has the same single-route domain shift as the test.
"""
import os
import subprocess
import sys

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

KCM = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
EVAL = os.environ.get("EVAL_BUS", f"{KCM}/eval-bus")
PROP = os.environ.get("PROP", f"{KCM}/propagation")
BUS = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "bus")
sys.path.insert(0, BUS)
from common import CLASSES, PERIODS, breakdown, compare, period, score  # noqa: E402,F401

N_FOLDS = 5
MIN_ROWS = 50
S_COLS = ["base_s", "sig_minor", "sig_major", "n_ss", "n_mid", "n_near", "n_far", "n_other"]
BUS_S_COLS = ["n_mid", "n_near", "n_far", "n_other"]


class Data:
    """Cells (one row per stretch, day type, hour with >= 10 passages) joined to stretch facts."""

    def __init__(self):
        st = pq.read_table(f"{PROP}/stretch.parquet").to_pandas()
        st["sig_minor"] = st["n_sig"] - st["sig_major"]
        self.st = st
        ce = pq.read_table(f"{PROP}/cells.parquet").to_pandas()
        self.sid = ce["stretch_id"].to_numpy().astype(np.int64)
        self.dt = ce["day_type"].to_numpy().astype(np.int64)
        self.hr = ce["hour"].to_numpy().astype(np.int64)
        self.w = ce["n"].to_numpy().astype(float)
        self.y = ce["y"].to_numpy().astype(float)
        self.v = ce["v"].to_numpy().astype(float)
        self.cls = st["class_code"].to_numpy()[self.sid]
        self.lane = st["bus_lane"].to_numpy()[self.sid]
        self.L = st["length_m"].to_numpy()[self.sid]
        self.base = st["base_s"].to_numpy()[self.sid]
        self.fold = st["fold"].to_numpy()[self.sid]
        self.test_fold = st["test_fold"].to_numpy()[self.sid]
        self.X = st[S_COLS].to_numpy().astype(float)[self.sid]
        self.cap = self.L * 3.6 / 130
        self.cell = self.dt * 24 + self.hr
        self.n = len(self.w)
        # Edges per stretch, for the inner fold rule.
        se = pq.read_table(f"{PROP}/stretch_graph_edges.parquet", columns=["stretch_id", "edge_id"]).to_pandas()
        self.e_s = se["stretch_id"].to_numpy().astype(np.int64)
        self.e_uni, self.e_inv = np.unique(se["edge_id"].to_numpy(), return_inverse=True)
        self.NS = len(st)

    def train_mask(self, f, g=None):
        """Training rows of outer fold f (and of inner fold g when given)."""
        m = (self.fold != f) & ~self.lane
        if g is not None:
            m &= self.fold != g
        return m

    def test_mask(self, f):
        return self.test_fold == f

    def inner_val_stretches(self, f, g):
        """Stretches of fold g that are test stretches when only routes outside f exist."""
        st_fold = self.st["fold"].to_numpy()
        alive = st_fold[self.e_s] != f
        cov = np.zeros((len(self.e_uni), N_FOLDS), bool)
        cov[self.e_inv[alive], st_fold[self.e_s[alive]]] = True
        held = np.where(cov.sum(1) == 1, cov.argmax(1), -1)
        ok = np.ones(self.NS, bool)
        np.logical_and.at(ok, self.e_s, held[self.e_inv] == st_fold[self.e_s])
        return ok & (st_fold == g)

    def inner_val_mask(self, f, g):
        return self.inner_val_stretches(f, g)[self.sid]


def lsq(F, yy, ww):
    sw = np.sqrt(ww)
    keep = F.any(0)
    coef = np.zeros(F.shape[1])
    if keep.any():
        coef[keep], *_ = np.linalg.lstsq(F[:, keep] * sw[:, None], yy * sw, rcond=None)
    return coef


def fit_S(D, tr, targets, X=None, return_parts=False):
    """y2.py's S: per (class, day type, hour) WLS of time on S_COLS, falling back to (class, day
    type) and class below MIN_ROWS training rows, floored at 130 km/h. Predictions for `targets`
    (NaN elsewhere). With return_parts, also the bus-stop part (seconds) of each prediction."""
    X = D.X if X is None else X
    out = np.full(D.n, np.nan)
    bus = np.full(D.n, np.nan)
    bi = [S_COLS.index(c) for c in BUS_S_COLS]
    for lev in range(3):
        gk = [(D.cls * 3 + D.dt) * 24 + D.hr, D.cls * 3 + D.dt, D.cls][lev]
        todo = targets & np.isnan(out)
        for gv in np.unique(gk[todo]):
            m_tr = tr & (gk == gv)
            if m_tr.sum() < MIN_ROWS:
                continue
            m = todo & (gk == gv)
            coef = lsq(X[m_tr], D.y[m_tr], D.w[m_tr])
            out[m] = np.maximum(X[m] @ coef, D.cap[m])
            bus[m] = X[m][:, bi] @ coef[bi]
    return (out, bus) if return_parts else out


def y2_rows():
    return pq.read_table(f"{EVAL}/y2_rows.parquet").to_pandas()


def row_index(D, rows):
    """Index into D's cells of each Y2 row."""
    key = (D.sid * 3 + D.dt) * 24 + D.hr
    o = np.argsort(key)
    rk = (rows["stretch_id"].to_numpy() * 3 + rows["day_type"].to_numpy()) * 24 + rows["hour"].to_numpy()
    j = o[np.searchsorted(key[o], rk)]
    assert (key[j] == rk).all()
    return j


def write_pred(rows, pred, name):
    """Writes a Y2 prediction file to $PROP/pred/<name>.parquet and returns its path."""
    os.makedirs(f"{PROP}/pred", exist_ok=True)
    path = f"{PROP}/pred/{name}.parquet"
    pq.write_table(pa.table({"fold": rows["fold"].to_numpy(), "stretch_id": rows["stretch_id"].to_numpy(),
                             "day_type": rows["day_type"].to_numpy(), "hour": rows["hour"].to_numpy(),
                             "pred_s": np.asarray(pred, float)}), path)
    return path


def run_score(path, name, out_txt):
    """Runs eval/bus/score.py on a prediction file, saving its printout."""
    r = subprocess.run([sys.executable, "score.py", path, "--name", name], cwd=BUS, capture_output=True, text=True)
    with open(out_txt, "w") as f:
        f.write(r.stdout + r.stderr)
    if r.returncode:
        raise RuntimeError(r.stderr)
    return r.stdout


def extra_breakdowns(rows, preds, st, out=None):
    """By distance to the nearest trained stretch (as y2.py), and by how bus-corridor-like the
    test stretch is: routes covering it, scheduled trips, class."""
    w, t, v = rows["n"].to_numpy().astype(float), rows["target_s"].to_numpy(), rows["var_s2"].to_numpy()
    d = rows["dist_trained_m"].to_numpy()
    print("\nby distance to the nearest trained stretch", file=out)
    breakdown(preds, t, w, np.digitize(d, [50, 250, 1000]), ["<50 m", "50-250 m", "250 m-1 km", ">1 km"], "distance", v=v, out=out)
    s = rows["stretch_id"].to_numpy()
    nr = st["b_routes"].to_numpy()[s]
    print("\nby routes covering the test stretch (mean over its edges)", file=out)
    breakdown(preds, t, w, np.digitize(nr, [1.01, 2.01]), ["1 route", "1-2", ">2"], "routes", v=v, out=out)
    tp = st["b_trips"].to_numpy()[s]
    print("\nby scheduled trips on the test stretch (trips.txt rows of its shapes, summed over shapes)", file=out)
    breakdown(preds, t, w, np.digitize(tp, [50, 150, 400]), ["<50", "50-150", "150-400", ">=400"], "trips", v=v, out=out)
    cl = st["class_code"].to_numpy()[s]
    low = (cl >= 4) & (nr <= 1.01) & (tp < 150)
    print("\nleast like bus corridors: Tertiary or lower, 1 route, < 150 trips", file=out)
    breakdown(preds, t, w, low.astype(int), ["other", "least corridor-like"], "corridor", v=v, out=out)
