"""Y2: route holdout, the yardstick for spatial transfer. How well is bus time predicted on roads
no bus in the training set drove?

Folds. Routes (GTFS route_id, via trips.txt shape_id) are dealt into 5 folds in the order of
md5(route_id). In fold f, an edge (`stretch_edges.edge_id`) is held out when every shape whose
stretches cover it belongs to a route of fold f; a stretch is a test stretch when its own shape
is in fold f and all its edges are held out. Training uses only stretches of shapes outside fold
f (a passage belongs to its shape's stretch, so this drops every passage on held-out shapes).

Rows. Stretch-cells (stretch, day type, hour) over all non-holiday days, with >= 10 passages;
the target is the mean `unflagged_s` per passage (as Y1), with var_s2 = within-cell variance /
n. Training rows: same, no bus lane (prior_cv.py's rule). Test rows include bus-lane stretches
(reported apart). Stretches with an edge lacking a default speed are dropped (prior_cv.py).

Baselines (prior_cv.py's, refitted per fold on training rows only):
- F: class factor per (class, day type, hour): time = default time / f, f = sum(n default) /
  sum(n time) (default time from bus_edge_speeds_rhd.csv x matched edge length);
- S: prior_cv.py's S_cross, per (class, day type, hour) WLS (weights n) of time on
  [default time, signals not crossing a major road, signals crossing a major road
  (cross_class <= 3), stop signs, bus stops mid-block / near-side / far-side / other]; floored
  at 130 km/h. Where a (class, day type, hour) has < 50 training rows (prior_cv.py leaves those
  out), both fall back to the (class, day type) fit, then the class fit; `fallback` counts.
- NB500 / NB1K: F x the passage-weighted mean residual (time / F prediction) of training
  stretch-cells in the same (day type, hour) whose stretch comes within 500 m / 1 km of the
  test stretch (minimum distance between points sampled every 25 m along each stretch); F alone
  when there is none. S_NB500 / S_NB1K: the same on S (residuals time / in-sample S), an extra
  beyond the brief, to see whether neighbours add anything to the better prior.
Distances are straight-line (shapes.txt geometry), not network.

Writes y2.txt, y2_rows.parquet (the scoring contract, see README), y2_folds.parquet (route ->
fold), y2_edges.parquet (edge -> routes covering it, fold holding it out or -1).

Usage: y2.py [--B 200]
"""
import argparse
import csv
import hashlib
import sys
from collections import defaultdict

import duckdb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
from scipy.spatial import cKDTree

from common import CLASSES, EVAL, HOLIDAY, PERIODS, Tee, breakdown, compare, period

KCM = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
GTFS = f"{KCM}/static/current"
N_FOLDS = 5
MIN_ROWS = 50
MIN_PASSAGES = 10

ap = argparse.ArgumentParser()
ap.add_argument("--B", type=int, default=200)
args = ap.parse_args()
sys.stdout = Tee(f"{EVAL}/y2.txt")
c = duckdb.connect()
c.sql("set memory_limit='3GB'; set threads=16")

# --- Stretches, routes, and features (prior_cv.py's feat / feat2).
c.sql(f"create table st as select * from '{EVAL}/stretches.parquet'")
c.sql(f"create table se_s as select * from '{KCM}/passages-rhd/stretch_edges.parquet'")
c.sql(f"create table trips as select distinct shape_id, route_id from read_csv_auto('{GTFS}/trips.txt', all_varchar=true)")
c.sql(f"create table routes as select route_id, route_short_name from read_csv_auto('{GTFS}/routes.txt', all_varchar=true)")
assert c.sql("select count(*) from (select shape_id from trips group by 1 having count(*) > 1)").fetchall()[0][0] == 0
c.sql(f"create table se as select shape_id::varchar shape_id, seq, edge_id, shape_start_m, shape_end_m, signal_at_end, stop_sign_at_end from read_csv_auto('{KCM}/shape-match-rhd/shape_edges.csv', types={{'shape_id': 'VARCHAR'}})")
c.sql(f"create table sp as select * from read_csv_auto('{KCM}/control-delays-rhd/bus_edge_speeds_rhd.csv')")
c.sql(f"create table stops as select shape_id, shape_m::double shape_m, class from read_csv_auto('{KCM}/travel-times-rhd/stops.csv', types={{'shape_id': 'VARCHAR', 'shape_m': 'VARCHAR'}}) where class <> 'class'")
c.sql("""create table feat as
  select s.stretch_id,
    sum((se.shape_end_m - se.shape_start_m) * 3.6 / sp.speed_kph) base_s,
    count(*) filter (where sp.speed_kph is null) missing,
    sum(se.signal_at_end::int) n_sig, sum(se.stop_sign_at_end::int) n_ss,
    coalesce(sum(se.signal_at_end::int) filter (where sp.cross_class <= 3), 0) sig_major,
    min(se.shape_start_m) a, max(se.shape_end_m) b
  from st s join se on se.shape_id = s.shape_id and se.seq between s.first_seq and s.last_seq
  left join sp on sp.edge_id = se.edge_id
  group by all""")
c.sql("""create table feat2 as select f.*,
    count(x.shape_m) filter (where x.class = 'mid_block') n_mid,
    count(x.shape_m) filter (where x.class = 'near_side') n_near,
    count(x.shape_m) filter (where x.class = 'far_side') n_far,
    count(x.shape_m) filter (where x.class in ('other', 'both')) n_other
  from feat f join st s using (stretch_id)
  left join stops x on x.shape_id = s.shape_id and x.shape_m >= f.a and x.shape_m < f.b
  group by all""")
chk = c.sql("""select count(*), count(*) filter (where f.n_sig <> s.signals), count(*) filter (where f.missing > 0),
    count(*) filter (where f.n_mid <> s.stops_mid_block or f.n_near <> s.stops_near_side or f.n_far <> s.stops_far_side)
  from feat2 f join st s using (stretch_id)""").fetchall()[0]
print(f"stretches {chk[0]}: signal count differs from stretches.parquet on {chk[1]}, stop counts differ on {chk[3]},"
      f" an edge without a default speed on {chk[2]} (dropped)")

# --- Cells: (stretch, day type, hour) over non-holiday passages.
c.sql(f"""create table cells as select stretch_id,
    case when dow = 6 then 1 when dow = 7 then 2 else 0 end::int day_type, "hour"::int "hour",
    count(*) n, sum(unflagged_s) su, sum(unflagged_s * unflagged_s) su2
  from '{EVAL}/passages.parquet' where "day" <> {HOLIDAY} group by all""")
rows = c.sql("""select k.stretch_id, k.day_type, k."hour", k.n, k.su / k.n y,
    case when k.n > 1 then greatest(k.su2 - k.su * k.su / k.n, 0) / (k.n - 1) / k.n else 0 end v,
    s.class_code, s.bus_lane, s.length_m, f.base_s, f.n_sig, f.sig_major, f.n_ss, f.n_mid, f.n_near, f.n_far, f.n_other
  from cells k join st s using (stretch_id) join feat2 f using (stretch_id)
  where k.n >= 10 and f.missing = 0 order by 1, 2, 3""").fetchnumpy()
R = {k: np.asarray(v) for k, v in rows.items()}
sid = R["stretch_id"].astype(np.int64)
NS = int(c.sql("select max(stretch_id) + 1 from st").fetchall()[0][0])
cls = R["class_code"].astype(np.int64)
dt, hr = R["day_type"].astype(np.int64), R["hour"].astype(np.int64)
w, y, v = R["n"].astype(float), R["y"].astype(float), R["v"].astype(float)
lane = R["bus_lane"].astype(bool)
L, base = R["length_m"].astype(float), R["base_s"].astype(float)
X = np.column_stack([base, R["n_sig"] - R["sig_major"], R["sig_major"], R["n_ss"], R["n_mid"], R["n_near"], R["n_far"], R["n_other"]]).astype(float)
cap = L * 3.6 / 130
print(f"{len(w)} stretch-cells with >= {MIN_PASSAGES} passages, {len(np.unique(sid))} stretches")

# --- Folds.
shape_route = dict(c.sql("select shape_id, route_id from trips").fetchall())
short = dict(c.sql("select route_id, route_short_name from routes").fetchall())
st_shape = np.array([r[0] for r in c.sql("select shape_id from st order by stretch_id").fetchall()])
st_route = np.array([shape_route[s] for s in st_shape])
route_ids = sorted(set(st_route), key=lambda r: hashlib.md5(r.encode()).hexdigest())
fold_of_route = {r: i % N_FOLDS for i, r in enumerate(route_ids)}
st_fold = np.array([fold_of_route[r] for r in st_route])
edges = c.sql("select stretch_id, edge_id from se_s").fetchnumpy()
e_s, e_id = np.asarray(edges["stretch_id"]).astype(np.int64), np.asarray(edges["edge_id"]).astype(np.uint64)
e_uni, e_inv = np.unique(e_id, return_inverse=True)
# Folds covering each edge: an edge is held out in fold f iff every covering route is in f.
cov = np.zeros((len(e_uni), N_FOLDS), bool)
cov[e_inv, st_fold[e_s]] = True
n_cov_folds = cov.sum(1)
held_fold = np.where(n_cov_folds == 1, cov.argmax(1), -1)
edge_routes = defaultdict(set)
for i, s in zip(e_inv, e_s):
    edge_routes[i].add(st_route[s])
# A stretch is a test stretch of its own fold iff all its edges are held out in that fold.
all_held = np.ones(NS, bool)
np.logical_and.at(all_held, e_s, held_fold[e_inv] == st_fold[e_s])
test_fold = np.where(all_held, st_fold, -1)
pq.write_table(pa.table({"route_id": route_ids, "route_short_name": [short.get(r, "") for r in route_ids],
                         "fold": [fold_of_route[r] for r in route_ids]}), f"{EVAL}/y2_folds.parquet")
pq.write_table(pa.table({"edge_id": e_uni, "n_routes": [len(edge_routes[i]) for i in range(len(e_uni))],
                         "heldout_fold": held_fold}), f"{EVAL}/y2_edges.parquet")

# --- Geometry: points every 25 m along each stretch, in local meters.
need = set(st_shape)
pts = defaultdict(list)
with open(f"{GTFS}/shapes.txt", newline="") as f:
    for r in csv.DictReader(f):
        if r["shape_id"] in need:
            pts[r["shape_id"]].append((int(r["shape_pt_sequence"]), float(r["shape_pt_lat"]), float(r["shape_pt_lon"])))
lat0 = 47.6
geo = {}
for s_id, p in pts.items():
    p.sort()
    lat = np.array([x[1] for x in p]); lon = np.array([x[2] for x in p])
    la, lo = np.radians(lat), np.radians(lon)
    d = 2 * 6371008.8 * np.arcsin(np.sqrt(np.sin(np.diff(la) / 2) ** 2 + np.cos(la[:-1]) * np.cos(la[1:]) * np.sin(np.diff(lo) / 2) ** 2))
    geo[s_id] = (np.concatenate([[0], np.cumsum(d)]), lat * 110574.0, lon * 111320.0 * np.cos(np.radians(lat0)))
ext = c.sql("select stretch_id, start_m, end_m from st order by stretch_id").fetchnumpy()
P_s, P_xy = [], []
for i in range(NS):
    cum, yy, xx = geo[st_shape[i]]
    a, b = float(ext["start_m"][i]), float(ext["end_m"][i])
    m = np.linspace(a, b, max(2, int(np.ceil((b - a) / 25)) + 1))
    P_s.append(np.full(len(m), i))
    P_xy.append(np.column_stack([np.interp(m, cum, xx), np.interp(m, cum, yy)]))
P_s = np.concatenate(P_s); P_xy = np.concatenate(P_xy)


# --- Fits.
def lsq(F, yy, ww):
    sw = np.sqrt(ww)
    keep = F.any(0)
    coef = np.zeros(F.shape[1])
    if keep.any():
        coef[keep], *_ = np.linalg.lstsq(F[:, keep] * sw[:, None], yy * sw, rcond=None)
    return coef


def fit_predict(tr, te):
    """F and S for rows `te` (and F for `tr`, in sample, for the neighbour residuals), from the
    finest of (class, day type, hour) / (class, day type) / class with >= MIN_ROWS rows."""
    out = {k: np.full(len(w), np.nan) for k in ("F", "S")}
    level = np.full(len(w), -1)
    targets = tr | te
    for lev in range(3):
        if lev == 0:
            gk = (cls * 3 + dt) * 24 + hr
        elif lev == 1:
            gk = cls * 3 + dt
        else:
            gk = cls
        todo = targets & np.isnan(out["F"])
        for g in np.unique(gk[todo]):
            m_tr = tr & (gk == g)
            if m_tr.sum() < MIN_ROWS:
                continue
            m = todo & (gk == g)
            f = (w[m_tr] * base[m_tr]).sum() / (w[m_tr] * y[m_tr]).sum()
            out["F"][m] = base[m] / f
            coef = lsq(X[m_tr], y[m_tr], w[m_tr])
            out["S"][m] = np.maximum(X[m] @ coef, cap[m])
            level[m] = lev
    return out, level


B = args.B
all_rows = []
stats = []
for fo in range(N_FOLDS):
    tr = (st_fold[sid] != fo) & ~lane
    te = test_fold[sid] == fo
    pr, level = fit_predict(tr, te)
    # Neighbours of each test stretch among training stretches (that have training rows).
    train_st = np.unique(sid[tr])
    test_st = np.unique(sid[te])
    tp = np.isin(P_s, train_st)
    tree = cKDTree(P_xy[tp])
    txy, tps = P_xy[tp], P_s[tp]
    near = {}
    dmin = {}
    for s_ in test_st:
        q = P_xy[P_s == s_]
        dd, _ = tree.query(q, k=1)
        dmin[s_] = dd.min()
        hits = tree.query_ball_point(q, r=1000.0)
        qi = np.repeat(np.arange(len(q)), [len(h) for h in hits])
        hl = np.concatenate([np.asarray(h, np.int64) for h in hits]) if len(qi) else np.zeros(0, np.int64)
        dist = np.hypot(*(txy[hl] - q[qi]).T) if len(qi) else np.zeros(0)
        best = np.full(NS, np.inf)
        np.minimum.at(best, tps[hl], dist)
        J = np.nonzero(np.isfinite(best))[0]
        near[s_] = (J, best[J])
    # Residuals of training stretch-cells: time / in-sample F prediction, by (stretch, cell).
    tr_ok = tr & np.isfinite(pr["F"])
    cellidx = np.full(NS * 72, -1)
    cellidx[(sid * 72 + dt * 24 + hr)[tr_ok]] = np.nonzero(tr_ok)[0]
    te_idx = np.nonzero(te & np.isfinite(pr["F"]))[0]
    nb = {(b, r): np.full(len(w), np.nan) for b in ("F", "S") for r in (500, 1000)}
    have = {500: 0, 1000: 0}
    for i in te_idx:
        J, D = near[sid[i]]
        k = cellidx[J * 72 + dt[i] * 24 + hr[i]]
        for R_ in (500, 1000):
            kk = k[(k >= 0) & (D <= R_)]
            den = w[kk].sum()
            have[R_] += den > 0
            for b in ("F", "S"):
                r = (w[kk] * y[kk] / pr[b][kk]).sum() / den if den > 0 else 1.0
                nb[(b, R_)][i] = pr[b][i] * r
    sel = te_idx
    all_rows.append(dict(
        fold=np.full(len(sel), fo), stretch_id=sid[sel], route_id=st_route[sid[sel]], day_type=dt[sel], hour=hr[sel],
        n=w[sel].astype(np.int64), target_s=y[sel], var_s2=v[sel], road_class=np.array(CLASSES)[cls[sel]],
        bus_lane=lane[sel], length_m=L[sel], dist_trained_m=np.array([dmin[s_] for s_ in sid[sel]]),
        fit_level=level[sel], pred_F=pr["F"][sel], pred_S=pr["S"][sel], pred_NB500=nb[("F", 500)][sel], pred_NB1K=nb[("F", 1000)][sel],
        pred_S_NB500=nb[("S", 500)][sel], pred_S_NB1K=nb[("S", 1000)][sel]))
    stats.append((fo, len(test_st), te.sum(), len(sel), have[500], have[1000]))
    print(f"fold {fo}: {len(test_st)} test stretches, {len(sel)} test rows ({have[500]} / {have[1000]} with a neighbour within 500 m / 1 km)", flush=True)

Rr = {k: np.concatenate([r[k] for r in all_rows]) for k in all_rows[0]}
pq.write_table(pa.table(Rr), f"{EVAL}/y2_rows.parquet")

# --- Fold statistics.
print("\n== Fold statistics")
nst_all = c.sql("select count(*), sum(length_m) / 1000 from st").fetchall()[0]
pas = c.sql(f"""select stretch_id, count(*) n from '{EVAL}/passages.parquet' where "day" <> {HOLIDAY} group by 1""").fetchnumpy()
pas_n = np.zeros(NS); pas_n[np.asarray(pas["stretch_id"]).astype(int)] = np.asarray(pas["n"])
st_cls = np.asarray(c.sql("select class_code from st order by stretch_id").fetchnumpy()["class_code"]).astype(int)
st_len = np.asarray(ext["end_m"]) - np.asarray(ext["start_m"])
st_lane = np.asarray(c.sql("select bus_lane from st order by stretch_id").fetchnumpy()["bus_lane"]).astype(bool)
routes_per_fold = np.bincount(list(fold_of_route.values()), minlength=N_FOLDS)
print(f"routes per fold {routes_per_fold.tolist()}; edges covered by 1 route: {np.mean([len(edge_routes[i]) == 1 for i in range(len(e_uni))]):.1%},"
      f" held out in some fold: {(held_fold >= 0).mean():.1%}")
ts = test_fold >= 0
print(f"testable stretches {ts.sum()} of {NS} ({ts.mean():.1%}), {st_len[ts].sum() / 1000:.0f} of {st_len.sum() / 1000:.0f} km,"
      f" {int(pas_n[ts].sum())} of {int(pas_n.sum())} passages ({pas_n[ts].sum() / pas_n.sum():.1%}); bus lane {st_lane[ts].sum()}")
print(f"{'class':<14}{'stretches':>10}{'testable':>9}{'km':>8}{'test km':>8}{'passages':>11}{'test pass.':>11}{'test rows':>10}")
for k in range(8):
    m = st_cls == k
    print(f"{CLASSES[k]:<14}{m.sum():>10}{(m & ts).sum():>9}{st_len[m].sum() / 1000:>8.0f}{st_len[m & ts].sum() / 1000:>8.0f}"
          f"{int(pas_n[m].sum()):>11}{int(pas_n[m & ts].sum()):>11}{(Rr['road_class'] == CLASSES[k]).sum():>10}")
for fo, nst, _, nrow, h5, h1 in stats:
    m = test_fold == fo
    print(f"fold {fo}: routes {routes_per_fold[fo]}, test stretches {nst}, {st_len[m].sum() / 1000:.0f} km, test rows {nrow}, with neighbours 500 m {h5 / max(nrow, 1):.0%}, 1 km {h1 / max(nrow, 1):.0%}")
d = Rr["dist_trained_m"]
first = np.unique(Rr["stretch_id"], return_index=True)[1]
dd = d[first]
print("straight-line distance from a test stretch (with rows) to the nearest trained stretch: "
      + ", ".join(f"p{q} {np.percentile(dd, q):.0f} m" for q in (10, 25, 50, 75, 90))
      + f"; within 50 m {np.mean(dd <= 50):.0%}, 500 m {np.mean(dd <= 500):.0%}, 1 km {np.mean(dd <= 1000):.0%}")
print(f"fit level of test rows (0 class x day type x hour, 1 class x day type, 2 class): {np.bincount(Rr['fit_level'], minlength=3).tolist()}")

# --- Scores.
preds = {k[5:]: Rr[k] for k in Rr if k.startswith("pred_")}
ww, tt, vv = Rr["n"].astype(float), Rr["target_s"], Rr["var_s2"]
clusters = {"route": Rr["route_id"], "stretch": Rr["stretch_id"]}
print(f"\n== Scores, all test rows ({len(ww)} stretch-cells, {int(ww.sum())} passages)")
compare(preds, tt, ww, clusters, "F", v=vv, B=B)
nl = ~Rr["bus_lane"]
print("\n== without bus-lane stretches")
compare({k: p[nl] for k, p in preds.items()}, tt[nl], ww[nl], {k: x[nl] for k, x in clusters.items()}, "F", v=vv[nl], B=B)
clsi = np.array([CLASSES.index(x) for x in Rr["road_class"]])
print("\nby road class (med / mape / bias / xrmse, %)")
breakdown(preds, tt, ww, clsi, CLASSES, "class", v=vv)
print("\nby period")
breakdown(preds, tt, ww, period(np.where(Rr["day_type"] == 1, 6, np.where(Rr["day_type"] == 2, 7, 1)), Rr["hour"]), PERIODS, "period", v=vv)
print("\nbus lane")
breakdown(preds, tt, ww, Rr["bus_lane"].astype(int), ["no bus lane", "bus lane"], "lane", v=vv)
print("\nby distance to the nearest trained stretch")
dband = np.digitize(d, [50, 250, 1000])
breakdown(preds, tt, ww, dband, ["<50 m", "50-250 m", "250 m-1 km", ">1 km"], "distance", v=vv)
