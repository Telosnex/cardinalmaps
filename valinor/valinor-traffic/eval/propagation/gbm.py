"""Static model: gradient-boosted trees (LightGBM) on the residual to S, with road facts kept
separable from bus facts.

Model: pred = S x exp(f_road(road facts, time) + f_bus(bus facts, time)), where S is y2.py's
prior refitted on the fold's training rows (init score log S), and LightGBM's interaction
constraints keep the two groups from sharing a tree, so the log-additive split is exact. The
car prior is then S_road x exp(f_road), with S_road = S without its bus-stop seconds, and
f_bus dropped; `--groups` picks which groups exist at all.

Objective: L2 on seconds with a log link (custom; Fisher scoring), weights n, which is what
xrmse measures; or `--objective gamma`.
Tuning: nested by route (lib.py): for each outer fold, the number of rounds (and the leaf
setting from GRID) is chosen on the 4 inner folds by pooled inner xrmse, then the model is
refitted on all the outer fold's training rows with S refitted there.

Writes $PROP/pred/<name>.parquet (Y2 rows), $PROP/pred/<name>_cells.parquet (every cell's
in-fold prediction, for propagation: fold, stretch_id, day_type, hour, pred_s, road_s) and
$PROP/<name>.txt (tuning, importances, score.py's printout and the extra breakdowns).

Usage: gbm.py --name NAME [--groups road,bus,corridor,xy,osm]
  (osm: osm_context.py's land use, road side) [--objective l2log|gamma]
"""
import argparse
import os
import sys

import lightgbm as lgb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from lib import PROP, Data, extra_breakdowns, fit_S, row_index, run_score, write_pred, y2_rows
from common import Tee, score

ap = argparse.ArgumentParser()
ap.add_argument("--name", required=True)
ap.add_argument("--groups", default="road,bus")
ap.add_argument("--objective", default="l2log")
ap.add_argument("--max-rounds", type=int, default=1500)
ap.add_argument("--threads", type=int, default=10)
ap.add_argument("--class-gate", action="store_true",
                help="per class group (Motorway+Trunk, the rest), keep S where the inner folds say the correction loses")
args = ap.parse_args()
sys.stdout = Tee(f"{PROP}/{args.name}.txt")
groups = args.groups.split(",")

D = Data()
st = D.st
km = st["length_m"].to_numpy() / 1000
feat = {}
ROAD = ["class_code", "length_m", "base_pace", "r_speed", "r_limit", "r_limit_gap", "r_tagged", "r_lanes", "r_density",
        "r_oneway", "r_link", "r_turn_lanes", "r_bridge", "r_curv", "r_roundabout", "r_inter_pkm", "r_access_pkm",
        "sig_pkm", "sig_major_pkm", "ss_pkm", "r_meets_bigger_pkm", "r_dist_cbd_km", "r_inter_500", "r_inter_1500",
        "r_sig_500", "r_sig_1500", "r_access_500", "r_access_1500", "r_res_share_500", "r_major_km_500"]
BUSF = ["stops_pkm", "mid_pkm", "near_pkm", "far_pkm", "other_pkm", "b_turn_start", "b_turn_end", "b_inner_turns"]
CORR = ["b_routes", "b_trips"]
XY = ["mx", "my"]
OSM = ["o_poi_150", "o_poi_400", "o_bld_150", "o_bld_400", "o_parking_tagged", "o_parking"]
st = st.assign(base_pace=st["base_s"] / st["length_m"], sig_pkm=st["n_sig"] / km, sig_major_pkm=st["sig_major"] / km,
               ss_pkm=st["n_ss"] / km, mid_pkm=st["n_mid"] / km, near_pkm=st["n_near"] / km, far_pkm=st["n_far"] / km,
               other_pkm=st["n_other"] / km, stops_pkm=(st["n_mid"] + st["n_near"] + st["n_far"] + st["n_other"]) / km)
if "osm" in groups:
    st = st.merge(pq.read_table(f"{PROP}/osm_context.parquet").to_pandas(), on="stretch_id", how="left", validate="one_to_one")
cols, grp = [], []
for g, names in (("road", ROAD), ("bus", BUSF), ("corridor", CORR), ("xy", XY), ("osm", OSM)):
    if g in groups:
        cols += names
        grp += [g] * len(names)
TIME = ["day_type", "hour"]
Xs = st[cols].to_numpy().astype(float)
X = np.column_stack([Xs[D.sid], D.dt, D.hr]).astype(np.float32)
names = cols + TIME
# Interaction constraints: road-side (road, corridor, xy) and bus-side groups, each with time.
ti = [len(cols), len(cols) + 1]
road_side = [i for i, g in enumerate(grp) if g in ("road", "corridor", "xy", "osm")]
bus_side = [i for i, g in enumerate(grp) if g == "bus"]
constraints = [c + ti for c in (road_side, bus_side) if c]
print(f"features: {names}\ninteraction groups: {[[names[i] for i in c] for c in constraints]}")

GRID = [dict(num_leaves=7, min_data_in_leaf=8000), dict(num_leaves=15, min_data_in_leaf=3000), dict(num_leaves=63, min_data_in_leaf=1000)]
BASE = dict(learning_rate=0.05, feature_fraction=0.8, bagging_fraction=0.8, bagging_freq=1, lambda_l2=10.0,
            max_bin=63, verbose=-1, num_threads=args.threads, seed=1, interaction_constraints=constraints,
            categorical_feature=[names.index("class_code")] if "class_code" in names else [])


def l2log(preds, data):
    """L2 on seconds with a log link: loss w (exp(F) - y)^2 / 2, Fisher hessian w mu^2; weights
    are pre-divided by the mean squared target so the scale is ~1."""
    y, w = data.get_label(), data.get_weight()
    mu = np.exp(preds)  # LightGBM passes raw scores including the init score
    return w * (mu - y) * mu, w * mu * mu


def fit(tr, init_tr, params, rounds, valid=None):
    """Returns the booster and, if valid = (mask, init), the pooled xrmse per round (every 25)."""
    w = D.w[tr] / np.average(D.y[tr] ** 2, weights=D.w[tr])
    p = {**BASE, **params}
    if args.objective == "gamma":
        p["objective"] = "gamma"
        w = D.w[tr]
    else:
        p["objective"] = l2log
    ds = lgb.Dataset(X[tr], D.y[tr], weight=w, init_score=init_tr, free_raw_data=False, params={"max_bin": 63})
    bst = lgb.train(p, ds, num_boost_round=rounds)
    return bst


def tree_groups(bst):
    """Per tree, whether it splits on a bus fact."""
    bus = set(bus_side)
    out = []
    info = bst.dump_model()["tree_info"]
    bst.num_leaves_cache = [t["num_leaves"] for t in info]
    for t in info:
        feats = set()
        stack = [t["tree_structure"]]
        while stack:
            n = stack.pop()
            if "split_feature" in n:
                feats.add(n["split_feature"])
                stack += [n["left_child"], n["right_child"]]
        out.append(bool(feats & bus))
    return np.array(out)


def leaf_values(bst, t):
    return np.array([bst.get_leaf_output(t, i) for i in range(bst.num_leaves_cache[t])])


def predict(bst, m, init, k=None):
    return np.exp(init + bst.predict(X[m], num_iteration=k, raw_score=True))


def xr(pred, m):
    return score(pred, D.y[m], D.w[m], D.v[m])[4]


cgroup = np.where(D.cls <= 1, 0, 1)
rows = y2_rows()
j = row_index(D, rows)
pred_rows = np.full(len(rows), np.nan)
road_rows = np.full(len(rows), np.nan)
cells_out = []
STEPS = list(range(25, args.max_rounds + 1, 25))
imp_total = np.zeros(len(names))
for f in range(5):
    # --- Inner tuning.
    curves = {gi: np.zeros(len(STEPS)) for gi in range(len(GRID))}
    sq = {gi: np.zeros(len(STEPS)) for gi in range(len(GRID))}
    # Per class group: squared-error sums per (grid, round count), and S's.
    GROUPS = 2
    sqg = {gi: np.zeros((GROUPS, len(STEPS))) for gi in range(len(GRID))}
    s0g = np.zeros(GROUPS)
    tot = 0.0
    for g in range(5):
        if g == f:
            continue
        tri = D.train_mask(f, g)
        val = D.inner_val_mask(f, g)
        S_i = fit_S(D, tri, tri | val)
        val &= np.isfinite(S_i)
        tri &= np.isfinite(S_i)
        for gi, params in enumerate(GRID):
            bst = fit(tri, np.log(S_i[tri]), params, args.max_rounds)
            raw = np.log(S_i[val])
            # Squared error sums per round count, pooled over inner folds (as xrmse pools).
            for si, k in enumerate(STEPS):
                pv = np.exp(raw + bst.predict(X[val], num_iteration=k, raw_score=True))
                e2 = D.w[val] * ((pv - D.y[val]) ** 2 - D.v[val])
                sq[gi][si] += e2.sum()
                sqg[gi][:, si] += np.bincount(cgroup[val], e2, GROUPS)
        t2 = (D.w[val] * D.y[val] ** 2).sum()
        tot += t2
        s0 = (D.w[val] * ((S_i[val] - D.y[val]) ** 2 - D.v[val])).sum()
        s0g += np.bincount(cgroup[val], D.w[val] * ((S_i[val] - D.y[val]) ** 2 - D.v[val]), GROUPS)
        curves.setdefault("S", 0.0)
        curves["S"] += s0
    best = None
    for gi in range(len(GRID)):
        xrm = np.sqrt(np.maximum(sq[gi], 0) / tot)
        k = int(np.argmin(xrm))
        print(f"fold {f} inner: grid {GRID[gi]} best rounds {STEPS[k]} inner xrmse {xrm[k]:.4f} (S {np.sqrt(curves['S'] / tot):.4f};"
              f" at 100 {xrm[STEPS.index(100)]:.4f}, 500 {xrm[STEPS.index(500)] if 500 in STEPS else np.nan:.4f})", flush=True)
        if best is None or xrm[k] < best[0]:
            best = (xrm[k], gi, STEPS[k])
    _, gi, k = best
    gate = np.ones(2, bool)
    if args.class_gate:
        gate = sqg[gi][:, STEPS.index(k)] < s0g
        print(f"fold {f} gate (Motorway+Trunk, rest): inner squared error model / S {np.round(sqg[gi][:, STEPS.index(k)] / s0g, 3).tolist()} -> correction {'on' if gate[0] else 'off'}, {'on' if gate[1] else 'off'}")
    # --- Outer fit.
    tr = D.train_mask(f)
    te = D.test_mask(f)
    S_f, S_bus = fit_S(D, tr, np.ones(D.n, bool), return_parts=True)
    ok = np.isfinite(S_f)
    tr &= ok
    bst = fit(tr, np.log(S_f[tr]), GRID[gi], k)
    imp_total += bst.feature_importance("gain")
    allm = ok
    pr = predict(bst, allm, np.log(S_f[allm]))
    # Road-only part: the road-side trees only (trees splitting on a bus fact dropped; trees
    # splitting only on time count as road), on S without its bus-stop seconds.
    bus_trees = tree_groups(bst)
    leaves = bst.predict(X[allm], pred_leaf=True)
    f_bus = np.zeros(allm.sum())
    for t in np.nonzero(bus_trees)[0]:
        f_bus += leaf_values(bst, t)[leaves[:, t]]
    road = np.maximum(S_f[allm] - S_bus[allm], D.cap[allm]) * pr / S_f[allm] * np.exp(-f_bus)
    off = ~gate[cgroup[allm]]
    pr = np.where(off, S_f[allm], pr)
    road = np.where(off, np.maximum(S_f[allm] - S_bus[allm], D.cap[allm]), road)
    full = np.full(D.n, np.nan); full[allm] = pr
    rd = np.full(D.n, np.nan); rd[allm] = road
    m = rows["fold"].to_numpy() == f
    pred_rows[m] = full[j[m]]
    road_rows[m] = rd[j[m]]
    cm = allm & ((D.fold != f) | te)
    cells_out.append(dict(fold=np.full(cm.sum(), f), stretch_id=D.sid[cm], day_type=D.dt[cm], hour=D.hr[cm],
                          pred_s=full[cm], road_s=rd[cm]))
    print(f"fold {f}: grid {GRID[gi]}, {k} rounds; test xrmse S {xr(rows['pred_S'].to_numpy()[m], j[m]) if False else score(rows['pred_S'].to_numpy()[m], rows['target_s'].to_numpy()[m], rows['n'].to_numpy()[m].astype(float), rows['var_s2'].to_numpy()[m])[4]:.4f}"
          f" model {score(pred_rows[m], rows['target_s'].to_numpy()[m], rows['n'].to_numpy()[m].astype(float), rows['var_s2'].to_numpy()[m])[4]:.4f}", flush=True)

os.makedirs(f"{PROP}/pred", exist_ok=True)
C = {k: np.concatenate([c[k] for c in cells_out]) for k in cells_out[0]}
pq.write_table(pa.table(C), f"{PROP}/pred/{args.name}_cells.parquet")
print("\nfeature importance (gain share, summed over folds):")
for i in np.argsort(-imp_total):
    print(f"  {names[i]:<22} {imp_total[i] / imp_total.sum():6.1%}")
path = write_pred(rows, pred_rows, args.name)
out = run_score(path, args.name, f"{PROP}/{args.name}_score.txt")
print("\n" + out)
preds = {"S": rows["pred_S"].to_numpy(), args.name: pred_rows}
extra_breakdowns(rows, preds, st)
if "bus" in groups:
    w, t = rows["n"].to_numpy().astype(float), rows["target_s"].to_numpy()
    print(f"\nroad-only part (bus trees and S's stop seconds dropped) over full prediction, passage-weighted: {np.sum(w * road_rows) / np.sum(w * pred_rows):.3f}")
pq.write_table(pa.table({"fold": rows["fold"].to_numpy(), "stretch_id": rows["stretch_id"].to_numpy(),
                         "day_type": rows["day_type"].to_numpy(), "hour": rows["hour"].to_numpy(), "road_s": road_rows}),
               f"{PROP}/pred/{args.name}_road.parquet")
