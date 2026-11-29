"""Land-use context from the OSM extract, for every stretch (and computable for every edge):
points of interest (nodes or way centroids tagged shop, amenity, office, or tourism) and
building centroids, counted within 150 / 400 m of the stretch's midpoint and of points every
50 m along it (the mean over points is kept, so long stretches are described along their length),
and whether its ways carry parking tags (parking:lane:*, parking:both / left / right / *).

Tooling: pyosmium (uv --with osmium) over washington-261109.osm.pbf, within the box the graph
dump uses; way centroids from node locations (flex_mem index).

Writes $PROP/osm_points.parquet (x, y local metres, kind 0 POI / 1 building),
$PROP/osm_way_parking.parquet (way_id, parking) and adds o_* columns to $PROP/osm_context.parquet
(stretch_id, o_poi_150, o_poi_400, o_bld_150, o_bld_400, o_parking).

Usage: osm_context.py [mt]
  With `mt`: Minnesota's extract and box, Metro Transit's units (prep_region.py), written to
  $PROP/mt/osm_context.parquet keyed by unit; KCM's file is keyed by stretch_id (= its unit).
"""
import sys
import numpy as np
import osmium
import pyarrow as pa
import pyarrow.parquet as pq
from scipy.spatial import cKDTree

from lib import PROP

MT = len(sys.argv) > 1 and sys.argv[1] == "mt"
if MT:
    PBF = "/mnt/maps/cardinal/gtfsrt-traffic/routing-mn/input/minnesota-261127.osm.pbf"
    LAT0 = 45.0
    BOX = (44.3, -94.4, 45.7, -92.3)
    D = f"{PROP}/mt"
else:
    PBF = "/mnt/maps/cardinal/gtfsrt-traffic/routing-wa/input-v2/washington-261109.osm.pbf"
    LAT0 = 47.6
    BOX = (46.6, -123.3, 48.6, -120.6)
    D = PROP
POI_KEYS = ("shop", "amenity", "office", "tourism")


class H(osmium.SimpleHandler):
    def __init__(self):
        super().__init__()
        self.px, self.py, self.kind = [], [], []
        self.parking = {}

    def add(self, lat, lon, k):
        if BOX[0] <= lat <= BOX[2] and BOX[1] <= lon <= BOX[3]:
            self.py.append(lat); self.px.append(lon); self.kind.append(k)

    def node(self, n):
        if any(k in n.tags for k in POI_KEYS) and n.location.valid():
            self.add(n.location.lat, n.location.lon, 0)

    def way(self, w):
        t = w.tags
        if "highway" in t:
            p = any(k.startswith("parking:") for k, _ in ((tg.k, tg.v) for tg in t))
            if p:
                vals = [tg.v for tg in t if tg.k.startswith("parking:") and tg.k.count(":") <= 2]
                self.parking[w.id] = 1 if any(v not in ("no", "none", "no_parking", "no_stopping", "separate") for v in vals) else 0
            return
        poi = any(k in t for k in POI_KEYS)
        bld = "building" in t
        if not (poi or bld):
            return
        try:
            lats = [n.location.lat for n in w.nodes if n.location.valid()]
            lons = [n.location.lon for n in w.nodes if n.location.valid()]
        except osmium.InvalidLocationError:
            return
        if not lats:
            return
        la, lo = float(np.mean(lats)), float(np.mean(lons))
        if poi:
            self.add(la, lo, 0)
        if bld:
            self.add(la, lo, 1)


h = H()
h.apply_file(PBF, locations=True, idx="flex_mem")
px = np.array(h.px) * 111320.0 * np.cos(np.radians(LAT0))
py = np.array(h.py) * 110574.0
kind = np.array(h.kind, np.int8)
print(f"{(kind == 0).sum()} POIs, {(kind == 1).sum()} buildings, {len(h.parking)} highway ways with parking tags ({sum(h.parking.values())} allowing parking)")
pq.write_table(pa.table({"x": px, "y": py, "kind": kind}), f"{D}/osm_points.parquet")
pq.write_table(pa.table({"way_id": np.fromiter(h.parking.keys(), np.int64), "parking": np.fromiter(h.parking.values(), np.int8)}),
               f"{D}/osm_way_parking.parquet")

# Sample points every 50 m along each stretch, from its graph nodes (straight between nodes).
nodes = pq.read_table(f"{D}/nodes_xy.parquet" if MT else f"{PROP}/nodes.parquet", columns=["x", "y"]).to_pandas()
NX, NY = nodes["x"].to_numpy(), nodes["y"].to_numpy()
if MT:
    sge = pq.read_table(f"{D}/unit_edges.parquet").to_pandas().rename(columns={"unit": "stretch_id"})
    ge = pq.read_table(f"{D}/graph/edges.parquet", columns=["way_id"]).to_pandas()
    st = pq.read_table(f"{D}/units.parquet", columns=["unit"]).to_pandas()
else:
    sge = pq.read_table(f"{PROP}/stretch_graph_edges.parquet").to_pandas()
    ge = pq.read_table(f"{PROP}/graph_edges.parquet", columns=["way_id"]).to_pandas()
    st = pq.read_table(f"{PROP}/stretch.parquet", columns=["stretch_id"]).to_pandas()
NS = len(st)
s_id, sx, sy = [], [], []
for s, a, b in zip(sge["stretch_id"].to_numpy(), sge["s"].to_numpy(), sge["e"].to_numpy()):
    if b < 0:
        continue
    d = np.hypot(NX[b] - NX[a], NY[b] - NY[a])
    k = max(1, int(d // 50))
    f = (np.arange(k) + 0.5) / k
    s_id.append(np.full(k, s)); sx.append(NX[a] + f * (NX[b] - NX[a])); sy.append(NY[a] + f * (NY[b] - NY[a]))
s_id, P = np.concatenate(s_id), np.column_stack([np.concatenate(sx), np.concatenate(sy)])
out = {"unit" if MT else "stretch_id": np.arange(NS)}
for kd, nm in ((0, "poi"), (1, "bld")):
    tree = cKDTree(np.column_stack([px[kind == kd], py[kind == kd]]))
    for r in (150, 400):
        cnt = tree.query_ball_point(P, r, return_length=True).astype(float)
        out[f"o_{nm}_{r}"] = np.bincount(s_id, cnt, NS) / np.maximum(np.bincount(s_id, minlength=NS), 1)
way = ge["way_id"].to_numpy()[sge["g"].to_numpy()]
park = np.array([h.parking.get(int(x), -1) for x in way], float)
L = sge["length_m"].to_numpy()
sid = sge["stretch_id"].to_numpy()
tagged = park >= 0
out["o_parking_tagged"] = np.bincount(sid, L * tagged, NS) / np.maximum(np.bincount(sid, L, NS), 1e-9)
out["o_parking"] = np.bincount(sid, L * (park == 1), NS) / np.maximum(np.bincount(sid, L, NS), 1e-9)
pq.write_table(pa.table(out), f"{D}/osm_context.parquet")
for k, v in out.items():
    if k not in ("stretch_id", "unit"):
        print(f"  {k:<18} median {np.median(v):8.2f}  p90 {np.percentile(v, 90):8.2f}")
