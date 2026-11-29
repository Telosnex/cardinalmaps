"""Turn angles where each shape enters and leaves each of its segments, from GTFS shapes.

The segment extents in `shape_segs.parquet` are meters along the shape's matched edges; GTFS
`shapes.txt` is the drawn polyline (KCM's `shape_dist_traveled` is in feet). Distances are
re-measured along the polyline (haversine) and rescaled so the polyline's length equals the
shape's last `end_m`, which keeps the drift between the two under a few tens of meters.
The heading change at a point is the bearing over the 40 m after it minus the bearing over
the 40 m before it, in degrees, in (-180, 180] (positive = right turn).

Writes `turns.parquet`: shape_id, shape_segment, turn_in, turn_out (NaN at a shape's ends).

Usage: turns.py <static GTFS dir> <out dir>
"""
import sys

import duckdb
import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

GTFS, OUT = sys.argv[1:3]
c = duckdb.connect()
pts = c.sql(f"""select shape_id::varchar shape_id, shape_pt_lat lat, shape_pt_lon lon
    from read_csv('{GTFS}/shapes.txt') order by shape_id, shape_pt_sequence""").fetchnumpy()
segs = c.sql(f"select shape_id, shape_segment, start_m, end_m from '{OUT}/shape_segs.parquet' order by shape_id, shape_segment").fetchnumpy()

R = 6371008.8
W = 40.0


def bearing_at(cum, lat, lon, d0, d1):
    a_lat, a_lon = np.interp(d0, cum, lat), np.interp(d0, cum, lon)
    b_lat, b_lon = np.interp(d1, cum, lat), np.interp(d1, cum, lon)
    y = np.sin(np.radians(b_lon - a_lon)) * np.cos(np.radians(b_lat))
    x = np.cos(np.radians(a_lat)) * np.sin(np.radians(b_lat)) - np.sin(np.radians(a_lat)) * np.cos(
        np.radians(b_lat)) * np.cos(np.radians(b_lon - a_lon))
    return np.degrees(np.arctan2(y, x))


def turn(cum, lat, lon, d):
    out = np.full(len(d), np.nan)
    ok = (d - W >= 0) & (d + W <= cum[-1])
    b0 = bearing_at(cum, lat, lon, d[ok] - W, d[ok])
    b1 = bearing_at(cum, lat, lon, d[ok], d[ok] + W)
    out[ok] = (b1 - b0 + 180) % 360 - 180
    return out


ids = pts["shape_id"]
bounds = np.flatnonzero(np.r_[True, ids[1:] != ids[:-1], True])
geo = {}
for i, j in zip(bounds[:-1], bounds[1:]):
    lat, lon = pts["lat"][i:j], pts["lon"][i:j]
    p1, p2 = np.radians(lat[:-1]), np.radians(lat[1:])
    dl = np.radians(lon[1:] - lon[:-1])
    h = np.sin((p2 - p1) / 2) ** 2 + np.cos(p1) * np.cos(p2) * np.sin(dl / 2) ** 2
    cum = np.r_[0, np.cumsum(2 * R * np.arcsin(np.sqrt(h)))]
    keep = np.r_[True, np.diff(cum) > 0]
    geo[ids[i]] = (cum[keep], lat[keep], lon[keep])

sid = segs["shape_id"]
tin = np.full(len(sid), np.nan)
tout = np.full(len(sid), np.nan)
scale_err = []
sb = np.flatnonzero(np.r_[True, sid[1:] != sid[:-1], True])
for i, j in zip(sb[:-1], sb[1:]):
    g = geo.get(sid[i])
    if g is None:
        continue
    cum, lat, lon = g
    end = segs["end_m"][i:j].max()
    scale_err.append(cum[-1] / end - 1)
    cum = cum * end / cum[-1]
    tin[i:j] = turn(cum, lat, lon, segs["start_m"][i:j])
    tout[i:j] = turn(cum, lat, lon, segs["end_m"][i:j])
pq.write_table(pa.table({"shape_id": sid, "shape_segment": segs["shape_segment"],
                         "turn_in": tin, "turn_out": tout}), f"{OUT}/turns.parquet")
se = np.array(scale_err)
print("shapes %d, polyline/matched length - 1: median %.4f, p5 %.4f, p95 %.4f" % (
    len(se), np.median(se), np.percentile(se, 5), np.percentile(se, 95)))
print("|turn_out| > 45 deg: %.3f of shape segments" % np.nanmean(np.abs(tout) > 45))
