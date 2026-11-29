"""Common features and cells for a region (kcm or mt), computed the same way in both cities, for
the cross-city experiments (xcity.py) and the portable ladder (ladder.py).

Differences from prep.py (which stays the source of G_* and Y2's KCM features), so that every
feature means the same thing in both cities:
- S's regressors from the graph dump and stretches.parquet on both sides: base time = shape
  length per edge / tile default speed (identical to bus_edge_speeds_rhd.csv on KCM, checked);
  stops = stretches.parquet's stop columns (KCM's y2.py takes them from stops.csv; they differ
  on 180 of 25,774 stretches); "signal crossing a major road" = signal at the edge end where
  the most important other road arm at that node (not the way back, not the shape's next edge)
  is Secondary or bigger (y2.py takes the class from trace_attributes' intersecting edges);
- dropped: r_dist_cbd_km (Seattle's CBD has no counterpart by construction), b_routes, b_trips;
- local metres use each region's own latitude.
Units: KCM's units are its stretches (so Y2's stretch ids stay). Metro Transit's stretches are
per version-qualified shape, so its units pool stretches with the same edge sequence and the
same GTFS route (routes are what folds hold out). Metro Transit's light rail (route_type 0) is
left out. 2026-11-11 is left out in both.

Writes $PROP/<region>/: cells.parquet (unit, day_type, hour, n, y, v), units.parquet (unit,
route_id, fold, test_fold, class_code, bus_lane, length_m, S regressors, r_*, b_*, o_* if
osm_context ran, mx, my), unit_edges.parquet.

Usage: prep_region.py kcm|mt
"""
import glob
import hashlib
import os
import sys
from collections import defaultdict

import duckdb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
from scipy.spatial import cKDTree

from lib import PROP

REGION = sys.argv[1]
CLASSES = ["Motorway", "Trunk", "Primary", "Secondary", "Tertiary", "Unclassified", "Residential", "ServiceOther"]
N_FOLDS = 5
if REGION == "kcm":
    K = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
    CFG = dict(lat0=47.6, graph=f"{PROP}/graph", stretches=f"{K}/eval-bus/stretches.parquet",
               stretch_edges=f"{K}/passages-rhd/stretch_edges.parquet", shape_edges=f"{K}/shape-match-rhd/shape_edges.csv",
               passages=f"{K}/eval-bus/passages.parquet")
else:
    M = "/mnt/maps/cardinal/gtfsrt-traffic/metro-transit"
    CFG = dict(lat0=45.0, graph=f"{PROP}/mt/graph", stretches=f"{M}/passages/stretches.parquet",
               stretch_edges=f"{M}/passages/stretch_edges.parquet", shape_edges=f"{M}/shape-match/shape_edges.csv",
               passages=f"{M}/passages/passages/*.parquet")
OUT = f"{PROP}/{REGION}"
os.makedirs(OUT, exist_ok=True)
LAT0 = CFG["lat0"]
c = duckdb.connect()
c.sql(f"set memory_limit='8GB'; set threads=10; set temp_directory='{OUT}/tmp'")

# --- Stretches, routes.
c.sql(f"create table st0 as select * from '{CFG['stretches']}'")
if REGION == "kcm":
    c.sql("""create table sr as select distinct t.shape_id, route_id, r.route_type from read_csv_auto('/mnt/maps/cardinal/gtfsrt-traffic/kcm/static/current/trips.txt', all_varchar=true) t
             join read_csv_auto('/mnt/maps/cardinal/gtfsrt-traffic/kcm/static/current/routes.txt', all_varchar=true) r using (route_id)""")
else:
    parts = []
    for d in sorted(glob.glob(f"{M}/static-2026-*")):
        if d.endswith("-dl"):
            continue
        v = os.path.basename(d)
        parts.append(f"""select distinct t.shape_id || '@{v}' shape_id, route_id, r.route_type
            from read_csv_auto('{d}/trips.txt', all_varchar=true) t join read_csv_auto('{d}/routes.txt', all_varchar=true) r using (route_id)""")
    c.sql("create table sr as " + " union all ".join(parts))
assert c.sql("select count(*) from (select shape_id from sr group by 1 having count(distinct route_id) > 1)").fetchall()[0][0] == 0
c.sql(f"create table se_s as select * from '{CFG['stretch_edges']}'")
# Unit = (edge sequence, route); KCM: one unit per stretch.
c.sql("""create table seqs as select stretch_id, string_agg(edge_id::varchar, ',' order by position) seq
         from se_s group by 1""")
c.sql("""create table st as select s.*, r.route_id, r.route_type, q.seq,
    case s.road_class when 'Motorway' then 0 when 'Trunk' then 1 when 'Primary' then 2 when 'Secondary' then 3
      when 'Tertiary' then 4 when 'Unclassified' then 5 when 'Residential' then 6 else 7 end cls
  from st0 s join sr r using (shape_id) join seqs q using (stretch_id) where r.route_type <> '0' or %s""" % ("true" if REGION == "kcm" else "false"))
if REGION == "kcm":
    c.sql("create table um as select stretch_id, stretch_id unit from st")
else:
    c.sql("""create table um as select stretch_id, (dense_rank() over (order by route_id, seq) - 1)::int unit from st""")
NU = int(c.sql("select max(unit) + 1 from um").fetchall()[0][0])
print(f"{REGION}: {c.sql('select count(*) from st').fetchall()[0][0]} stretches -> {NU} units")
# Representative stretch per unit (the one with most passages) for shape-dependent facts.
c.sql(f"create table pcount as select stretch_id, count(*) n from '{CFG['passages']}' group by 1")
c.sql("""create table rep as select unit, arg_max(stretch_id, coalesce(n, 0)) stretch_id from um left join pcount using (stretch_id) group by 1""")

# --- Cells.
if REGION == "kcm":
    c.sql(f"""create table cells0 as select um.unit, case when dow = 6 then 1 when dow = 7 then 2 else 0 end::int day_type, "hour"::int "hour",
        count(*) n, sum(unflagged_s) su, sum(unflagged_s * unflagged_s) su2
      from '{CFG['passages']}' p join um using (stretch_id) where "day" <> 65 group by all""")
else:
    c.sql("set TimeZone='America/Chicago'")
    c.sql(f"""create table cells0 as select um.unit, case when local_weekday = 6 then 1 when local_weekday = 7 then 2 else 0 end::int day_type,
        local_hour::int "hour", count(*) n, sum(unflagged_s) su, sum(unflagged_s * unflagged_s) su2
      from '{CFG['passages']}' p join um using (stretch_id)
      where cast(to_timestamp((enter_ts + exit_ts) // 2) as date) <> date '2026-11-11' group by all""")
c.sql(f"""copy (select unit, day_type, "hour", n, su / n y,
    case when n > 1 then greatest(su2 - su * su / n, 0) / (n - 1) / n else 0 end v
  from cells0 where n >= 10 order by 1, 2, 3) to '{OUT}/cells.parquet' (format parquet)""")

# --- Graph.
G = CFG["graph"]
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
lat = np.zeros(NC); lon = np.zeros(NC)
lat[canon] = nd["lat"].to_numpy(); lon[canon] = nd["lon"].to_numpy()
cx = lon * 111320.0 * np.cos(np.radians(LAT0)); cy = lat * 110574.0
nsig = np.zeros(NC, bool); nsig[canon[nd["signal"].to_numpy() == 1]] = True
E = pq.read_table(f"{G}/edges.parquet").to_pandas()
E["s"] = canon[E["start_node"].map(node_index).to_numpy()]
en = E["end_node"].map(node_index)
E["e"] = np.where(en.isna(), -1, canon[en.fillna(0).astype(int).to_numpy()])
car = (E["fwd_auto"] == 1) | (E["rev_auto"] == 1)
road = E["road_use"].isin(["Some(Road)", "Some(Ramp)", "Some(TurnChannel)", "Some(LivingStreet)", "Some(CulDeSac)"]) & car
access = E["road_use"].isin(["Some(Driveway)", "Some(ParkingAisle)", "Some(ServiceRoad)", "Some(DriveThru)", "Some(Alley)"]) & car
arms_road = np.bincount(E["s"][road], minlength=NC)
arms_access = np.bincount(E["s"][access], minlength=NC)
min_cls = np.full(NC, 9)
np.minimum.at(min_cls, E["s"][road].to_numpy(), E["class"][road].to_numpy())
gi = {int(k): i for i, k in enumerate(E["edge_id"].to_numpy())}
heading = E["heading"].to_numpy().astype(float)
opp_idx = E["opp_edge"].map(gi).fillna(-1).astype(int).to_numpy()
arr_heading = np.where(opp_idx >= 0, (heading[np.maximum(opp_idx, 0)] + 180) % 360, np.nan)
arr_heading[heading < 0] = np.nan
# Road arms leaving each node, for the crossing class: CSR node -> edge indices.
ri = np.nonzero(road.to_numpy())[0]
o = np.argsort(E["s"].to_numpy()[ri], kind="stable")
arm_e = ri[o]
arm_ptr = np.searchsorted(E["s"].to_numpy()[arm_e], np.arange(NC + 1))
ecls = E["class"].to_numpy()


def turn(a, b):
    return np.abs((b - a + 540) % 360 - 180)


# --- Per-edge rows of each unit's representative stretch, with the shape's sequence.
S = c.sql("""select r.unit, x.position, x.seq, x.edge_id, x.length_m, s.shape_id, s.first_seq, s.last_seq
  from rep r join se_s x using (stretch_id) join st s using (stretch_id) order by 1, 2""").fetchnumpy()
S = {k: np.asarray(v) for k, v in S.items()}
S["g"] = np.array([gi.get(int(e), -1) for e in S["edge_id"]])
assert (S["g"] >= 0).all(), "a stretch edge is missing from the graph dump"
g = S["g"]; w = S["length_m"].astype(float); sid = S["unit"].astype(np.int64)
se = c.sql(f"select shape_id::varchar shape_id, seq, edge_id, shape_start_m, shape_end_m, signal_at_end, stop_sign_at_end from read_csv_auto('{CFG['shape_edges']}', types={{'shape_id': 'VARCHAR'}})").fetchnumpy()
seq_key = {(s, int(q)): i for i, (s, q) in enumerate(zip(se["shape_id"], se["seq"]))}
row = np.array([seq_key[(s, int(q))] for s, q in zip(S["shape_id"], S["seq"])])
shape_len = np.asarray(se["shape_end_m"])[row] - np.asarray(se["shape_start_m"])[row]
sig_end = np.asarray(se["signal_at_end"])[row].astype(bool)
ss_end = np.asarray(se["stop_sign_at_end"])[row].astype(bool)
last = np.r_[sid[1:] != sid[:-1], True]
first = np.r_[True, sid[1:] != sid[:-1]]
nxt = np.full(len(g), -1)
for i in range(len(g)):
    k = seq_key.get((S["shape_id"][i], int(S["seq"][i]) + 1))
    if k is not None:
        nxt[i] = gi.get(int(se["edge_id"][k]), -1)
# Crossing class at each edge end: the most important road arm other than the way back and the shape's next edge.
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
km = np.bincount(sid, w, NU) / 1000
U = {}
U["base_s"] = np.bincount(sid, base_e, NU)
U["n_sig"] = np.bincount(sid, sig_end.astype(float), NU)
U["sig_major"] = np.bincount(sid, (sig_end & (cross <= 3)).astype(float), NU)
U["n_ss"] = np.bincount(sid, ss_end.astype(float), NU)
col = lambda name: E[name].to_numpy().astype(float)[g]


def wmean(x):
    ok = np.isfinite(x)
    with np.errstate(invalid="ignore", divide="ignore"):
        return np.bincount(sid[ok], w[ok] * x[ok], NU) / np.bincount(sid[ok], w[ok], NU)


lim = col("speed_limit"); lim = np.where((lim > 0) & (lim < 200), lim, np.nan)
one_way = (opp_idx[g] < 0) | (E["fwd_auto"].to_numpy()[np.maximum(opp_idx[g], 0)] == 0)
Lst = np.bincount(sid, w, NU)
U["r_speed"] = Lst * 3.6 / np.bincount(sid, w * 3.6 / spd, NU)
U["r_limit"] = wmean(lim)
U["r_limit_share"] = wmean(np.isfinite(lim).astype(float))
U["r_limit_gap"] = U["r_limit"] - U["r_speed"]
U["r_tagged"] = wmean(col("speed_tagged"))
U["r_lanes"] = wmean(col("lanes"))
U["r_density"] = wmean(col("density"))
U["r_oneway"] = wmean(one_way.astype(float))
U["r_link"] = wmean(col("is_link"))
U["r_turn_lanes"] = wmean(col("turn_lanes"))
U["r_bridge"] = wmean(np.maximum(col("bridge"), col("tunnel")))
U["r_grade"] = wmean(col("grade"))
U["r_curv"] = wmean(col("curvature"))
U["r_roundabout"] = wmean(col("roundabout"))
inner = ~last & (endn >= 0)
ar, aa = arms_road[np.maximum(endn, 0)], arms_access[np.maximum(endn, 0)]
U["r_inter_pkm"] = np.bincount(sid[inner], (ar[inner] >= 3).astype(float), NU) / km
U["r_access_pkm"] = np.bincount(sid[inner], aa[inner].astype(float), NU) / km
U["r_sig_node_pkm"] = np.bincount(sid[inner], nsig[np.maximum(endn, 0)][inner].astype(float), NU) / km
own = ecls[g]
mc = min_cls[np.maximum(endn, 0)]
U["r_meets_bigger_pkm"] = np.bincount(sid[inner], (mc[inner] < own[inner]).astype(float), NU) / km
startn = E["s"].to_numpy()[g]
mx = np.bincount(sid, w * (cx[startn] + cx[np.maximum(endn, 0)]) / 2, NU) / Lst
my = np.bincount(sid, w * (cy[startn] + cy[np.maximum(endn, 0)]) / 2, NU) / Lst
mid = np.column_stack([mx, my])
for name, nodes in (("inter", np.nonzero(arms_road >= 3)[0]), ("sig", np.nonzero(nsig)[0]), ("access", np.nonzero(arms_access > 0)[0])):
    tree = cKDTree(np.column_stack([cx[nodes], cy[nodes]]))
    for r in (500, 1500):
        U[f"r_{name}_{r}"] = tree.query_ball_point(mid, r, return_length=True).astype(float)
rm = road.to_numpy()
em = np.column_stack([(cx[E["s"]] + cx[np.maximum(E["e"], 0)]) / 2, (cy[E["s"]] + cy[np.maximum(E["e"], 0)]) / 2])[rm]
ecl = ecls[rm]; elen = E["length_m"].to_numpy()[rm].astype(float)
tree = cKDTree(em)
res_share = np.zeros(NU); major_km = np.zeros(NU)
for i, hits in enumerate(tree.query_ball_point(mid, 500)):
    h = np.asarray(hits, int)
    tot = elen[h].sum()
    res_share[i] = elen[h][ecl[h] >= 5].sum() / tot if tot > 0 else np.nan
    major_km[i] = elen[h][ecl[h] <= 3].sum() / 2000
U["r_res_share_500"] = res_share
U["r_major_km_500"] = major_km
# Bus turns.
dep = heading[g]; arr = arr_heading[g]
tin = np.where(~last, turn(arr, np.r_[dep[1:], np.nan]), np.nan)
U["b_inner_turns"] = np.bincount(sid[np.nan_to_num(tin) > 45], minlength=NU).astype(float)
t_start = np.full(NU, np.nan); t_end = np.full(NU, np.nan)
for i in np.nonzero(first)[0]:
    k = seq_key.get((S["shape_id"][i], int(S["first_seq"][i]) - 1))
    if k is not None and int(se["edge_id"][k]) in gi:
        t_start[sid[i]] = turn(arr_heading[gi[int(se["edge_id"][k])]], dep[i])
for i in np.nonzero(last)[0]:
    if nxt[i] >= 0:
        t_end[sid[i]] = turn(arr[i], heading[nxt[i]])
U["b_turn_start"] = t_start
U["b_turn_end"] = t_end

# --- Unit table, folds.
ut = c.sql("""select r.unit, s.route_id, s.cls class_code, s.bus_lane, s.length_m, s.stops_mid_block n_mid, s.stops_near_side n_near,
    s.stops_far_side n_far, s.stops_both + s.stops_other n_other
  from rep r join st s using (stretch_id) order by 1""").to_df()
assert (ut["unit"].to_numpy() == np.arange(NU)).all()
route = ut["route_id"].to_numpy()
route_ids = sorted(set(route), key=lambda r: hashlib.md5(r.encode()).hexdigest())
fold_of = {r: i % N_FOLDS for i, r in enumerate(route_ids)}
fold = np.array([fold_of[r] for r in route])
ue = c.sql("select distinct um.unit, x.edge_id from um join se_s x using (stretch_id)").fetchnumpy()
e_u, e_id = np.asarray(ue["unit"]).astype(np.int64), np.asarray(ue["edge_id"])
e_uni, e_inv = np.unique(e_id, return_inverse=True)
cov = np.zeros((len(e_uni), N_FOLDS), bool)
cov[e_inv, fold[e_u]] = True
held = np.where(cov.sum(1) == 1, cov.argmax(1), -1)
ok = np.ones(NU, bool)
np.logical_and.at(ok, e_u, held[e_inv] == fold[e_u])
out = {"unit": np.arange(NU), "route_id": route, "fold": fold, "test_fold": np.where(ok, fold, -1),
       "class_code": ut["class_code"].to_numpy().astype(int), "bus_lane": ut["bus_lane"].to_numpy().astype(bool),
       "length_m": ut["length_m"].to_numpy().astype(float), "mx": mx, "my": my,
       "n_mid": ut["n_mid"].to_numpy().astype(float), "n_near": ut["n_near"].to_numpy().astype(float),
       "n_far": ut["n_far"].to_numpy().astype(float), "n_other": ut["n_other"].to_numpy().astype(float)}
out.update(U)
if os.path.exists(f"{OUT}/osm_context.parquet"):
    oc = pq.read_table(f"{OUT}/osm_context.parquet").to_pandas()
    assert (oc["unit"].to_numpy() == np.arange(NU)).all()
    for k in oc.columns:
        if k.startswith("o_"):
            out[k] = oc[k].to_numpy()
pq.write_table(pa.table(out), f"{OUT}/units.parquet")
pq.write_table(pa.table({"unit": sid, "position": S["position"], "edge_id": S["edge_id"], "g": g, "s": startn, "e": endn,
                         "length_m": w}), f"{OUT}/unit_edges.parquet")
pq.write_table(pa.table({"x": cx, "y": cy}), f"{OUT}/nodes_xy.parquet")
cl = pq.read_table(f"{OUT}/cells.parquet").to_pandas()
print(f"{len(cl)} cells >= 10 passages on {cl['unit'].nunique()} units; {len(route_ids)} routes; test units {ok.sum()}; "
      f"test cells {np.isin(cl['unit'], np.nonzero(ok)[0]).sum()}")
print("by class: units with cells / test units with cells")
has = np.zeros(NU, bool); has[cl["unit"].unique()] = True
for k in range(8):
    m = out["class_code"] == k
    print(f"  {CLASSES[k]:<13} {(m & has).sum():>6} {(m & has & ok).sum():>6}")
