"""Pairs of stretches near each other on the road network, with the relation between them.

For every stretch with cells (source A), a Dijkstra over the undirected car road network
(canonical nodes, levels merged; road and access edges with car access, weight = length) from
all of A's nodes, limited to MAX_M; every other stretch B with cells and a different route fold
(the only pairs a fold can use: B trains whenever A is held out) whose nodes are reached gives
a pair with d_net = the shortest distance between any node of A and any node of B (0 when they
touch). Relation of B to A:
- `opposite`: B covers the opposite direction of >= 30% of A's edges (same road, other side);
- `same_down` / `same_up`: same street (they share a way id, or the same non-empty dominant
  name) and direction within 45 degrees, B ahead of / behind A along A's bearing;
- `same_opp`: same street, opposite direction (> 135 degrees), but not `opposite` (offset);
- `parallel`: another street, direction within 30 degrees either way (or reversed), and
  B's midpoint 40-600 m to the side of A's line;
- `crossing`: another street at 60-120 degrees;
- `other`: anything else.
A stretch's bearing is from its first node to its last. Straight-line distance between
midpoints is kept too.

Writes $PROP/pairs.parquet: a, b, d_net, d_line, rel (code into RELS), along (signed metres of
B's midpoint along A's bearing), side (metres across).

Usage: relations.py [MAX_M=2500]
"""
import os
import sys
import multiprocessing as mp

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq
from scipy.sparse import coo_matrix
from scipy.sparse.csgraph import dijkstra

from lib import PROP

RELS = ["opposite", "same_down", "same_up", "same_opp", "parallel", "crossing", "other"]
MAX_M = float(sys.argv[1]) if len(sys.argv) > 1 else 2500.0

nodes = pq.read_table(f"{PROP}/nodes.parquet", columns=["x", "y"]).to_pandas()
NX, NY = nodes["x"].to_numpy(), nodes["y"].to_numpy()
NC = len(NX)
ge = pq.read_table(f"{PROP}/graph_edges.parquet").to_pandas()
use = (ge["road"] | ge["access"]) & (ge["e"] >= 0)
gs, gd, gl = ge["s"][use].to_numpy(), ge["e"][use].to_numpy(), ge["length_m"][use].to_numpy().astype(float)
A = coo_matrix((np.r_[np.maximum(gl, 0.5), np.maximum(gl, 0.5)], (np.r_[gs, gd], np.r_[gd, gs])), shape=(NC, NC)).tocsr()

st = pq.read_table(f"{PROP}/stretch.parquet", columns=["stretch_id", "fold"]).to_pandas()
fold = st["fold"].to_numpy()
cells = pq.read_table(f"{PROP}/cells.parquet", columns=["stretch_id"]).column(0).to_numpy()
has = np.zeros(len(st), bool)
has[np.unique(cells)] = True
sge = pq.read_table(f"{PROP}/stretch_graph_edges.parquet").to_pandas()
sge = sge[has[sge["stretch_id"].to_numpy()]]
sid = sge["stretch_id"].to_numpy()
# Nodes of each stretch (start of every edge, end of the last), as CSR stretch -> nodes.
node_s = np.r_[sid, sid]
node_n = np.r_[sge["s"].to_numpy(), sge["e"].to_numpy()]
ok = node_n >= 0
pairs_sn = np.unique(np.column_stack([node_s[ok], node_n[ok]]), axis=0)
o = np.argsort(pairs_sn[:, 0], kind="stable")
pairs_sn = pairs_sn[o]
S_ptr = np.searchsorted(pairs_sn[:, 0], np.arange(len(st) + 1))
S_nodes = pairs_sn[:, 1]
# Node -> stretches.
o2 = np.argsort(pairs_sn[:, 1], kind="stable")
N_ptr = np.searchsorted(pairs_sn[o2, 1], np.arange(NC + 1))
N_str = pairs_sn[o2, 0]
# Per-stretch geometry and identity.
first = sge.groupby("stretch_id").first()
lastr = sge.groupby("stretch_id").last()
ids = first.index.to_numpy()
x0 = np.full(len(st), np.nan); y0 = x0.copy(); x1 = x0.copy(); y1 = x0.copy()
x0[ids] = NX[first["s"].to_numpy()]; y0[ids] = NY[first["s"].to_numpy()]
le = np.maximum(lastr["e"].to_numpy(), 0)
x1[ids] = NX[le]; y1[ids] = NY[le]
mx, my = (x0 + x1) / 2, (y0 + y1) / 2
bear = np.degrees(np.arctan2(x1 - x0, y1 - y0))
# Ways, dominant names, edges and opposite edges per stretch.
ge_idx = sge["g"].to_numpy()
way = ge["way_id"].to_numpy()[ge_idx]
name = ge["name"].to_numpy()[ge_idx]
edge = ge["edge_id"].to_numpy()[ge_idx]
opp = ge["opp_edge"].to_numpy()[ge_idx]
L = sge["length_m"].to_numpy()
ways, edges_of, opps_of, dom_name = {}, {}, {}, {}
for s_, grp in sge.assign(way=way, name=name, edge=edge, opp=opp).groupby("stretch_id"):
    ways[s_] = set(grp["way"])
    edges_of[s_] = set(grp["edge"])
    opps_of[s_] = set(grp["opp"])
    nm = grp.groupby("name")["length_m"].sum()
    nm = nm[nm.index != ""]
    dom_name[s_] = nm.idxmax() if len(nm) else ""


def angle(a, b):
    return np.abs((b - a + 540) % 360 - 180)


def one(a):
    src = S_nodes[S_ptr[a]:S_ptr[a + 1]]
    d = dijkstra(A, directed=False, indices=src, min_only=True, limit=MAX_M)
    reached = np.nonzero(np.isfinite(d))[0]
    bs = np.concatenate([N_str[N_ptr[n]:N_ptr[n + 1]] for n in reached]) if len(reached) else np.zeros(0, int)
    dd = np.concatenate([np.full(N_ptr[n + 1] - N_ptr[n], d[n]) for n in reached]) if len(reached) else np.zeros(0)
    keep = (bs != a) & (fold[bs] != fold[a])
    bs, dd = bs[keep], dd[keep]
    if not len(bs):
        return None
    best = {}
    for b, x in zip(bs, dd):
        if x < best.get(b, np.inf):
            best[b] = x
    B = np.fromiter(best.keys(), int)
    Dn = np.fromiter(best.values(), float)
    ux, uy = np.sin(np.radians(bear[a])), np.cos(np.radians(bear[a]))
    vx, vy = mx[B] - mx[a], my[B] - my[a]
    along = vx * ux + vy * uy
    side = np.abs(-vx * uy + vy * ux)
    ang = angle(bear[a], bear[B])
    rel = np.full(len(B), 6, np.int8)
    na = len(edges_of[a])
    for i, b in enumerate(B):
        same = bool(ways[a] & ways[b]) or (dom_name[a] != "" and dom_name[a] == dom_name[b])
        if len(opps_of[a] & edges_of[b]) >= 0.3 * na:
            rel[i] = 0
        elif same and ang[i] <= 45:
            rel[i] = 1 if along[i] >= 0 else 2
        elif same and ang[i] >= 135:
            rel[i] = 3
        elif not same and (ang[i] <= 30 or ang[i] >= 150) and 40 <= side[i] <= 600:
            rel[i] = 4
        elif not same and 60 <= ang[i] <= 120:
            rel[i] = 5
    return (np.full(len(B), a), B, Dn, np.hypot(vx, vy), rel, along, side)


if __name__ == "__main__":
    src = np.nonzero(has)[0]
    out = []
    with mp.get_context("fork").Pool(10) as p:
        for k, r in enumerate(p.imap(one, src, chunksize=64)):
            if r is not None:
                out.append(r)
            if k % 2000 == 0:
                print(k, flush=True)
    cols = ["a", "b", "d_net", "d_line", "rel", "along", "side"]
    T = {c: np.concatenate([r[i] for r in out]) for i, c in enumerate(cols)}
    T["a"] = T["a"].astype(np.int32); T["b"] = T["b"].astype(np.int32)
    T["d_net"] = T["d_net"].astype(np.float32); T["d_line"] = T["d_line"].astype(np.float32)
    T["along"] = T["along"].astype(np.float32); T["side"] = T["side"].astype(np.float32)
    pq.write_table(pa.table(T), f"{PROP}/pairs.parquet")
    n = len(T["a"])
    print(f"{n} pairs from {len(out)} stretches; by relation:")
    for i, r in enumerate(RELS):
        m = T["rel"] == i
        print(f"  {r:<10} {m.sum():>10} pairs, median d_net {np.median(T['d_net'][m]) if m.any() else np.nan:7.0f} m")
