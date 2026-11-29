"""Y2 with the separated prior's bus-stop terms fixed at the cross-route measurement instead of
fitted: does the constrained decomposition predict held-out bus time as well as the free one?

Rebuilds `y2.py`'s rows and features (with `both` stops counted apart from `other`) and refits S
per route fold exactly as `y2.py` does (per (class, day type, hour) WLS with weights n, falling
back to (class, day type) and class under 50 training rows, floored at 130 km/h), then:
- `S_repro`: the free fit again; it must match `y2_rows.parquet`'s `pred_S` (checked);
- `S_fixed`: the stops' seconds (`StopSeconds::MEASURED`: mid-block 2.34, far-side 3.74,
  near-side 0, both 1.95, other 4.96 per stop) come off the target, the rest is fitted on
  default time, signals (minor / major crossing), and stop signs, and the stops' seconds are
  added back to the prediction (the targets are bus times).

Writes `y2_pred_S_repro.parquet` and `y2_pred_S_fixed.parquet` (score.py's contract) to the
output directory, and the fitted coefficients of both, pooled over the folds' training rows of
fold 0's complement, as `y2_fixed_stops_coefs.csv`. Score with
`score.py <file> --name S_fixed`.

Usage: y2_fixed_stops.py <out dir>
"""
import argparse
import hashlib

import duckdb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

from common import CLASSES, EVAL, HOLIDAY

KCM = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
GTFS = f"{KCM}/static/current"
N_FOLDS = 5
MIN_ROWS = 50
VALUES = {"n_mid": 2.34, "n_near": 0.0, "n_far": 3.74, "n_both": 1.95, "n_oth": 4.96}

ap = argparse.ArgumentParser()
ap.add_argument("out")
a = ap.parse_args()
c = duckdb.connect()
c.sql("set memory_limit='4GB'; set threads=10")
c.sql(f"create table st as select * from '{EVAL}/stretches.parquet'")
c.sql(f"create table trips as select distinct shape_id, route_id from read_csv_auto('{GTFS}/trips.txt', all_varchar=true)")
c.sql(f"create table se as select shape_id::varchar shape_id, seq, edge_id, shape_start_m, shape_end_m, signal_at_end, stop_sign_at_end from read_csv_auto('{KCM}/shape-match-rhd/shape_edges.csv', types={{'shape_id': 'VARCHAR'}})")
c.sql(f"create table sp as select * from read_csv_auto('{KCM}/control-delays-rhd/bus_edge_speeds_rhd.csv')")
c.sql(f"create table stops as select shape_id, shape_m::double shape_m, class from read_csv_auto('{KCM}/travel-times-rhd/stops.csv', types={{'shape_id': 'VARCHAR', 'shape_m': 'VARCHAR'}}) where class <> 'class'")
# y2.py's feat / feat2, with `both` apart.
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
    count(x.shape_m) filter (where x.class = 'both') n_both,
    count(x.shape_m) filter (where x.class = 'other') n_oth
  from feat f join st s using (stretch_id)
  left join stops x on x.shape_id = s.shape_id and x.shape_m >= f.a and x.shape_m < f.b
  group by all""")
c.sql(f"""create table cells as select stretch_id,
    case when dow = 6 then 1 when dow = 7 then 2 else 0 end::int day_type, "hour"::int "hour",
    count(*) n, sum(unflagged_s) su
  from '{EVAL}/passages.parquet' where "day" <> {HOLIDAY} group by all""")
R = c.sql("""select k.stretch_id, k.day_type, k."hour", k.n, k.su / k.n y,
    s.class_code, s.bus_lane, s.length_m, f.base_s, f.n_sig, f.sig_major, f.n_ss, f.n_mid, f.n_near, f.n_far, f.n_both, f.n_oth
  from cells k join st s using (stretch_id) join feat2 f using (stretch_id)
  where k.n >= 10 and f.missing = 0 order by 1, 2, 3""").fetchnumpy()
R = {k: np.asarray(v) for k, v in R.items()}
sid = R["stretch_id"].astype(np.int64)
cls = R["class_code"].astype(np.int64)
dt, hr = R["day_type"].astype(np.int64), R["hour"].astype(np.int64)
w, y = R["n"].astype(float), R["y"].astype(float)
lane = R["bus_lane"].astype(bool)
cap = R["length_m"].astype(float) * 3.6 / 130
ctl = np.column_stack([R["base_s"], R["n_sig"] - R["sig_major"], R["sig_major"], R["n_ss"]]).astype(float)
n_other = (R["n_both"] + R["n_oth"]).astype(float)
X_free = np.column_stack([ctl, R["n_mid"], R["n_near"], R["n_far"], n_other]).astype(float)
fixed_s = sum(v * R[k].astype(float) for k, v in VALUES.items())

# Folds as y2.py deals them: routes in md5 order, round robin.
shape_route = dict(c.sql("select shape_id, route_id from trips").fetchall())
st_shape = np.array([r[0] for r in c.sql("select shape_id from st order by stretch_id").fetchall()])
st_route = np.array([shape_route[s] for s in st_shape])
route_ids = sorted(set(st_route), key=lambda r: hashlib.md5(r.encode()).hexdigest())
fold_of_route = {r: i % N_FOLDS for i, r in enumerate(route_ids)}
st_fold = np.array([fold_of_route[r] for r in st_route])
folds = pq.read_table(f"{EVAL}/y2_folds.parquet").to_pydict()
assert all(fold_of_route[r] == f for r, f in zip(folds["route_id"], folds["fold"])), "fold assignment differs from y2.py's"

rows = pq.read_table(f"{EVAL}/y2_rows.parquet")
Y = {k: rows.column(k).to_numpy() for k in ["fold", "stretch_id", "day_type", "hour", "pred_S"]}
key = lambda s, d, h: (s.astype(np.int64) * 3 + d.astype(np.int64)) * 24 + h.astype(np.int64)
rk = key(sid, dt, hr)
order = np.argsort(rk)
j = order[np.searchsorted(rk[order], key(Y["stretch_id"], Y["day_type"], Y["hour"]))]
assert (rk[j] == key(Y["stretch_id"], Y["day_type"], Y["hour"])).all(), "a y2 row is missing here"


def lsq(F, yy, ww):
    sw = np.sqrt(ww)
    keep = F.any(0)
    coef = np.zeros(F.shape[1])
    if keep.any():
        coef[keep], *_ = np.linalg.lstsq(F[:, keep] * sw[:, None], yy * sw, rcond=None)
    return coef


def predict(tr, te_idx, X, target, offset):
    """y2.py's fit_predict for S on rows te_idx: finest group with >= MIN_ROWS training rows."""
    pred = np.full(len(te_idx), np.nan)
    coefs = {}
    for lev in range(3):
        gk = (cls * 3 + dt) * 24 + hr if lev == 0 else (cls * 3 + dt if lev == 1 else cls)
        todo = np.isnan(pred)
        for g in np.unique(gk[te_idx][todo]):
            m_tr = tr & (gk == g)
            if m_tr.sum() < MIN_ROWS:
                continue
            coef = lsq(X[m_tr], target[m_tr], w[m_tr])
            coefs[(lev, g)] = coef
            m = todo & (gk[te_idx] == g)
            idx = te_idx[m]
            pred[m] = np.maximum(X[idx] @ coef + offset[idx], cap[idx])
    return pred, coefs


zero = np.zeros(len(w))
pr_free = np.full(len(j), np.nan)
pr_fixed = np.full(len(j), np.nan)
for fo in range(N_FOLDS):
    tr = (st_fold[sid] != fo) & ~lane
    sel = np.nonzero(Y["fold"] == fo)[0]
    te_idx = j[sel]
    pr_free[sel], _ = predict(tr, te_idx, X_free, y, zero)
    pr_fixed[sel], _ = predict(tr, te_idx, ctl, y - fixed_s, fixed_s)
diff = np.abs(pr_free - Y["pred_S"])
print(f"S_repro against y2_rows pred_S: max |diff| {np.nanmax(diff):.3g} s, rows {len(diff)}, non-finite {np.isnan(pr_free).sum()}")
assert np.nanmax(diff) < 1e-6, "the free refit does not reproduce y2.py's S"
for name, p in [("S_repro", pr_free), ("S_fixed", pr_fixed)]:
    pq.write_table(pa.table({"fold": Y["fold"], "stretch_id": Y["stretch_id"], "day_type": Y["day_type"],
                             "hour": Y["hour"], "pred_s": p}), f"{a.out}/y2_pred_{name}.parquet")

# Coefficients on all training rows (no bus lane, every route), weekday hours 3, 8, 17 and the
# class over all bins: free against fixed.
tr = ~lane
lines = ["road_class,day_type,hour,fit,time_factor,sig_minor_s,sig_major_s,stopsign_s,stop_mid,stop_near,stop_far,stop_other"]
for k_, name in enumerate(CLASSES):
    for d_, h_ in [(0, 3), (0, 8), (0, 17), (None, None)]:
        m = tr & (cls == k_) if d_ is None else tr & (cls == k_) & (dt == d_) & (hr == h_)
        if m.sum() < MIN_ROWS:
            continue
        cf = lsq(X_free[m], y[m], w[m])
        cx = lsq(ctl[m], (y - fixed_s)[m], w[m])
        dd, hh = ("all", "all") if d_ is None else ("weekday", str(h_))
        lines.append(",".join([name, dd, hh, "free"] + [f"{v:.3f}" for v in cf]))
        lines.append(",".join([name, dd, hh, "fixed"] + [f"{v:.3f}" for v in cx] + [str(VALUES[k]) for k in ("n_mid", "n_near", "n_far", "n_oth")]))
with open(f"{a.out}/y2_fixed_stops_coefs.csv", "w") as f:
    f.write("\n".join(lines) + "\n")
print("\n".join(lines))
