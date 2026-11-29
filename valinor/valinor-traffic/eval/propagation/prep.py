"""Builds the inputs of the propagation experiments: Y2's cells and folds (recomputed exactly as
eval/bus/y2.py does, and checked against y2_rows.parquet), and static facts per stretch, split
into road facts (exist for every edge in the graph) and bus facts (exist only where buses run).

Inputs: eval-bus/{passages,stretches}.parquet, passages-rhd/stretch_edges.parquet, the bus edge
and shape files y2.py reads, GTFS trips.txt, and the graph dump in $PROP/graph (graph_dump/).

Writes to $PROP (default /mnt/maps/cardinal/gtfsrt-traffic/kcm/propagation):
- cells.parquet: stretch_id, day_type, hour, n, y (mean unflagged_s), v (var of the mean), with
  >= 10 non-holiday passages, for stretches y2.py keeps (every edge has a default speed);
- stretch.parquet: one row per stretch: route, fold (its route's), test_fold (-1 unless it is a
  Y2 test stretch), S's regressors, road facts (r_*), bus facts (b_*), midpoint x/y (m, local
  plane), its canonical graph nodes (as a list) and edge ids;
- nodes.parquet: canonical graph nodes (levels merged through transitions) with coordinates and
  arm counts, for relations.py.

Usage: prep.py
"""
import hashlib
import os
import sys
from collections import defaultdict

import duckdb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
from scipy.spatial import cKDTree

KCM = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
EVAL = os.environ.get("EVAL_BUS", f"{KCM}/eval-bus")
PROP = os.environ.get("PROP", f"{KCM}/propagation")
GTFS = f"{KCM}/static/current"
HOLIDAY = 65
N_FOLDS = 5
LAT0 = 47.6

c = duckdb.connect()
c.sql(f"set memory_limit='8GB'; set threads=10; set temp_directory='{PROP}/tmp'")

# --- As y2.py: stretches, S's regressors, cells.
c.sql(f"create table st as select * from '{EVAL}/stretches.parquet'")
c.sql(f"create table se_s as select * from '{KCM}/passages-rhd/stretch_edges.parquet'")
c.sql(f"create table trips as select shape_id, route_id, count(*) n_trips from read_csv_auto('{GTFS}/trips.txt', all_varchar=true) group by all")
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
c.sql(f"""create table cells as select stretch_id,
    case when dow = 6 then 1 when dow = 7 then 2 else 0 end::int day_type, "hour"::int "hour",
    count(*) n, sum(unflagged_s) su, sum(unflagged_s * unflagged_s) su2
  from '{EVAL}/passages.parquet' where "day" <> {HOLIDAY} group by all""")
c.sql(f"""copy (select k.stretch_id, k.day_type, k."hour", k.n, k.su / k.n y,
    case when k.n > 1 then greatest(k.su2 - k.su * k.su / k.n, 0) / (k.n - 1) / k.n else 0 end v
  from cells k join feat2 f using (stretch_id)
  where k.n >= 10 and f.missing = 0 order by 1, 2, 3) to '{PROP}/cells.parquet' (format parquet)""")

# --- Folds, as y2.py.
NS = int(c.sql("select max(stretch_id) + 1 from st").fetchall()[0][0])
shape_route = dict(c.sql("select shape_id, route_id from trips").fetchall())
shape_trips = dict(c.sql("select shape_id, n_trips from trips").fetchall())
st_shape = np.array([r[0] for r in c.sql("select shape_id from st order by stretch_id").fetchall()])
st_route = np.array([shape_route[s] for s in st_shape])
route_ids = sorted(set(st_route), key=lambda r: hashlib.md5(r.encode()).hexdigest())
fold_of_route = {r: i % N_FOLDS for i, r in enumerate(route_ids)}
st_fold = np.array([fold_of_route[r] for r in st_route])
edges = c.sql("select stretch_id, edge_id from se_s").fetchnumpy()
e_s, e_id = np.asarray(edges["stretch_id"]).astype(np.int64), np.asarray(edges["edge_id"]).astype(np.uint64)
e_uni, e_inv = np.unique(e_id, return_inverse=True)
cov = np.zeros((len(e_uni), N_FOLDS), bool)
cov[e_inv, st_fold[e_s]] = True
held_fold = np.where(cov.sum(1) == 1, cov.argmax(1), -1)
all_held = np.ones(NS, bool)
np.logical_and.at(all_held, e_s, held_fold[e_inv] == st_fold[e_s])
test_fold = np.where(all_held, st_fold, -1)
# Bus facts per edge: routes and scheduled trips (trips.txt rows of the shapes) covering it.
edge_routes = defaultdict(set)
edge_shapes = defaultdict(set)
for i, s in zip(e_inv, e_s):
    edge_routes[i].add(st_route[s])
    edge_shapes[i].add(st_shape[s])
e_nroutes = np.array([len(edge_routes[i]) for i in range(len(e_uni))], float)
e_trips = np.array([sum(shape_trips[s] for s in edge_shapes[i]) for i in range(len(e_uni))], float)

# --- Graph: canonical nodes (levels merged through transitions), arms per node.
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
print(f"{len(nd)} graph nodes, {NC} canonical", flush=True)
lat = np.zeros(NC); lon = np.zeros(NC)
lat[canon] = nd["lat"].to_numpy(); lon[canon] = nd["lon"].to_numpy()
cx = lon * 111320.0 * np.cos(np.radians(LAT0)); cy = lat * 110574.0
nsig = np.zeros(NC, bool); nsig[canon[nd["signal"].to_numpy() == 1]] = True

E = pq.read_table(f"{G}/edges.parquet").to_pandas()
E["s"] = canon[E["start_node"].map(node_index).to_numpy()]
E["e"] = canon[E["end_node"].map(node_index).fillna(-1).astype(int).to_numpy()]
E.loc[E["end_node"].map(node_index).isna(), "e"] = -1
car = (E["fwd_auto"] == 1) | (E["rev_auto"] == 1)
road = E["road_use"].isin(["Some(Road)", "Some(Ramp)", "Some(TurnChannel)", "Some(LivingStreet)", "Some(CulDeSac)"]) & car
access = E["road_use"].isin(["Some(Driveway)", "Some(ParkingAisle)", "Some(ServiceRoad)", "Some(DriveThru)", "Some(Alley)"]) & car
# Arms at a node: directed edges leaving it (each street through a node leaves it both ways).
arms_road = np.bincount(E["s"][road], minlength=NC)
arms_access = np.bincount(E["s"][access], minlength=NC)
# Most important (lowest) class among road arms leaving the node.
min_cls = np.full(NC, 9)
np.minimum.at(min_cls, E["s"][road].to_numpy(), E["class"][road].to_numpy())
# Second most important class: the crossing road, roughly (the stretch's own road is one arm).
print(f"{len(E)} graph edges, {road.sum()} road, {access.sum()} access", flush=True)
pq.write_table(pa.table({"node": np.arange(NC), "x": cx, "y": cy, "arms_road": arms_road, "arms_access": arms_access,
                         "signal": nsig, "min_cls": min_cls}), f"{PROP}/nodes.parquet")
pq.write_table(pa.table({"edge_id": E["edge_id"].to_numpy(), "s": E["s"].to_numpy(), "e": E["e"].to_numpy(),
                         "length_m": E["length_m"].to_numpy(), "class": E["class"].to_numpy(), "road": road.to_numpy(),
                         "access": access.to_numpy(), "fwd_auto": E["fwd_auto"].to_numpy(), "way_id": E["way_id"].to_numpy(),
                         "opp_edge": E["opp_edge"].to_numpy(), "name": E["name"].fillna("").to_numpy(),
                         "heading": E["heading"].to_numpy()}), f"{PROP}/graph_edges.parquet")

# --- Road facts per stretch, from its edges (length-weighted means; counts per km).
gi = {int(k): i for i, k in enumerate(E["edge_id"].to_numpy())}
heading = E["heading"].to_numpy().astype(float)
opp_idx = E["opp_edge"].map(gi).fillna(-1).astype(int).to_numpy()
arr_heading = np.where(opp_idx >= 0, (heading[np.maximum(opp_idx, 0)] + 180) % 360, np.nan)
arr_heading[heading < 0] = np.nan


def turn(a, b):
    return np.abs((b - a + 540) % 360 - 180)


S = c.sql("""select x.stretch_id, x.position, x.seq, x.edge_id, x.length_m, s.shape_id, s.first_seq, s.last_seq
  from se_s x join st s using (stretch_id) order by 1, 2""").fetchnumpy()
S = {k: np.asarray(v) for k, v in S.items()}
S["g"] = np.array([gi.get(int(e), -1) for e in S["edge_id"]])
assert (S["g"] >= 0).all(), "a stretch edge is missing from the graph dump"
g = S["g"]
w = S["length_m"].astype(float)
sid = S["stretch_id"].astype(np.int64)
col = lambda name: E[name].to_numpy().astype(float)[g]
spd = col("speed"); lim = col("speed_limit"); lim = np.where((lim > 0) & (lim < 200), lim, np.nan)
one_way = (opp_idx[g] < 0) | (E["fwd_auto"].to_numpy()[np.maximum(opp_idx[g], 0)] == 0)


def wmean(x, ww=w):
    ok = np.isfinite(x)
    num = np.bincount(sid[ok], ww[ok] * x[ok], NS)
    den = np.bincount(sid[ok], ww[ok], NS)
    with np.errstate(invalid="ignore", divide="ignore"):
        return num / den


Lst = np.bincount(sid, w, NS)
F = {}
F["r_speed"] = Lst * 3.6 / np.bincount(sid, w * 3.6 / spd, NS)  # harmonic mean default speed
F["r_limit"] = wmean(lim)
F["r_limit_share"] = wmean(np.isfinite(lim).astype(float))
F["r_limit_gap"] = F["r_limit"] - F["r_speed"]
F["r_tagged"] = wmean(col("speed_tagged"))
F["r_lanes"] = wmean(col("lanes"))
F["r_density"] = wmean(col("density"))
F["r_oneway"] = wmean(one_way.astype(float))
F["r_link"] = wmean(col("is_link"))
F["r_turn_lanes"] = wmean(col("turn_lanes"))
F["r_bridge"] = wmean(np.maximum(col("bridge"), col("tunnel")))
F["r_grade"] = wmean(col("grade"))
F["r_curv"] = wmean(col("curvature"))
F["r_roundabout"] = wmean(col("roundabout"))
# Interior nodes: the end of every edge but the last of the stretch.
last = np.r_[sid[1:] != sid[:-1], True]
endn = E["e"].to_numpy()[g]
inner = ~last & (endn >= 0)
ar, aa = arms_road[np.maximum(endn, 0)], arms_access[np.maximum(endn, 0)]
km = Lst / 1000
F["r_inter_pkm"] = np.bincount(sid[inner], (ar[inner] >= 3).astype(float), NS) / km  # >= 3 road arms leave the node
F["r_access_pkm"] = np.bincount(sid[inner], aa[inner].astype(float), NS) / km
F["r_sig_node_pkm"] = np.bincount(sid[inner], nsig[np.maximum(endn, 0)][inner].astype(float), NS) / km
# Class of the most important road met at an interior intersection, other than its own class.
own = E["class"].to_numpy()[g]
mc = min_cls[np.maximum(endn, 0)]
F["r_meets_bigger_pkm"] = np.bincount(sid[inner], (mc[inner] < own[inner]).astype(float), NS) / km
# Stretch midpoint and context.
sx = cx[np.maximum(endn, 0)]; sy = cy[np.maximum(endn, 0)]
startn = E["s"].to_numpy()[g]
mx = np.bincount(sid, w * (cx[startn] + cx[np.maximum(endn, 0)]) / 2, NS) / Lst
my = np.bincount(sid, w * (cy[startn] + cy[np.maximum(endn, 0)]) / 2, NS) / Lst
CBD = (-122.3321 * 111320.0 * np.cos(np.radians(LAT0)), 47.6062 * 110574.0)
F["r_dist_cbd_km"] = np.hypot(mx - CBD[0], my - CBD[1]) / 1000
inter_nodes = np.nonzero(arms_road >= 3)[0]
sig_nodes = np.nonzero(nsig)[0]
acc_nodes = np.nonzero(arms_access > 0)[0]
mid = np.column_stack([mx, my])
for name, nodes in (("inter", inter_nodes), ("sig", sig_nodes), ("access", acc_nodes)):
    tree = cKDTree(np.column_stack([cx[nodes], cy[nodes]]))
    for r in (500, 1500):
        F[f"r_{name}_{r}"] = np.array([len(x) for x in tree.query_ball_point(mid, r)], float)
# Share of road length within 500 m that is residential or smaller (from edge midpoints).
em = np.column_stack([(cx[E["s"]] + cx[np.maximum(E["e"], 0)]) / 2, (cy[E["s"]] + cy[np.maximum(E["e"], 0)]) / 2])[road.to_numpy()]
ecl = E["class"].to_numpy()[road.to_numpy()]; elen = E["length_m"].to_numpy()[road.to_numpy()].astype(float)
tree = cKDTree(em)
res_share = np.zeros(NS); major_km = np.zeros(NS)
for i, hits in enumerate(tree.query_ball_point(mid, 500)):
    h = np.asarray(hits, int)
    tot = elen[h].sum()
    res_share[i] = elen[h][ecl[h] >= 5].sum() / tot if tot > 0 else np.nan
    major_km[i] = elen[h][ecl[h] <= 3].sum() / 2000  # both directions
F["r_res_share_500"] = res_share
F["r_major_km_500"] = major_km

# --- Bus facts per stretch.
# Turns of the bus: inside the stretch (between its edges) and at its ends (with the shape's
# previous / next edge), from the graph's headings.
se_seq = c.sql("select shape_id, seq, edge_id from se").fetchnumpy()
seq_key = {(s, int(q)): int(e) for s, q, e in zip(se_seq["shape_id"], se_seq["seq"], se_seq["edge_id"])}
dep = heading[g]; arr = arr_heading[g]
tin = np.where(~last, turn(arr, np.r_[dep[1:], np.nan]), np.nan)
F["b_inner_turns"] = np.bincount(sid[np.nan_to_num(tin) > 45], minlength=NS).astype(float)
first = np.r_[True, sid[1:] != sid[:-1]]
t_start = np.full(NS, np.nan); t_end = np.full(NS, np.nan)
for i in np.nonzero(first)[0]:
    s_ = sid[i]
    pe = seq_key.get((S["shape_id"][i], int(S["first_seq"][i]) - 1))
    if pe is not None and pe in gi:
        t_start[s_] = turn(arr_heading[gi[pe]], dep[i])
for i in np.nonzero(last)[0]:
    s_ = sid[i]
    ne = seq_key.get((S["shape_id"][i], int(S["last_seq"][i]) + 1))
    if ne is not None and ne in gi:
        t_end[s_] = turn(arr[i], heading[gi[ne]])
F["b_turn_start"] = t_start
F["b_turn_end"] = t_end
ei = np.searchsorted(e_uni, S["edge_id"].astype(np.uint64))
F["b_routes"] = wmean(e_nroutes[ei])
F["b_trips"] = wmean(e_trips[ei])

# --- Assemble with S's regressors, and check that Y2's rows are reproduced.
f2 = c.sql("select * from feat2 order by stretch_id").fetchnumpy()
f2 = {k: np.asarray(v) for k, v in f2.items()}
st = c.sql("select stretch_id, class_code, bus_lane, length_m from st order by stretch_id").fetchnumpy()
keep_ids = f2["stretch_id"].astype(int)
out = {"stretch_id": np.arange(NS), "route_id": st_route, "shape_id": st_shape, "fold": st_fold, "test_fold": test_fold,
       "class_code": np.asarray(st["class_code"]).astype(int), "bus_lane": np.asarray(st["bus_lane"]).astype(bool),
       "length_m": np.asarray(st["length_m"]).astype(float), "mx": mx, "my": my}
for k in ("base_s", "missing", "n_sig", "sig_major", "n_ss", "n_mid", "n_near", "n_far", "n_other"):
    a = np.full(NS, np.nan); a[keep_ids] = f2[k]; out[k] = a
out.update(F)
pq.write_table(pa.table(out), f"{PROP}/stretch.parquet")
# Nodes and edges of each stretch, for relations.py.
pq.write_table(pa.table({"stretch_id": sid, "position": S["position"], "edge_id": S["edge_id"], "g": g,
                         "s": startn, "e": endn, "length_m": w}), f"{PROP}/stretch_graph_edges.parquet")

y2 = pq.read_table(f"{EVAL}/y2_rows.parquet", columns=["fold", "stretch_id"]).to_pandas()
chk = (test_fold[y2["stretch_id"].to_numpy()] == y2["fold"].to_numpy()).mean()
print(f"Y2 rows whose stretch is a test stretch of the row's fold: {chk:.4%}")
assert chk == 1.0
print("feature summary (median over stretches with cells):")
cl = pq.read_table(f"{PROP}/cells.parquet", columns=["stretch_id"]).column(0).to_numpy()
has = np.zeros(NS, bool); has[np.unique(cl)] = True
for k, v in out.items():
    if k.startswith(("r_", "b_")):
        vv = np.asarray(v, float)[has]
        print(f"  {k:<22} median {np.nanmedian(vv):9.3f}  p10 {np.nanpercentile(vv, 10):9.3f}  p90 {np.nanpercentile(vv, 90):9.3f}  missing {np.isnan(vv).mean():.1%}")
