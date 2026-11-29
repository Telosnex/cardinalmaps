"""Points of interest from an OSM extract, for `valinor-traffic edge-context --pois`.

The same objects eval/propagation/osm_context.py counted as POIs for the context prior:
- nodes with a `shop`, `amenity`, `office`, or `tourism` tag and a valid location;
- ways with one of those tags and no `highway` tag, at the mean of their nodes' locations
  (every node reference counts, so a closed way's first node counts twice, as there);
relations (multipolygons) are not counted. Buildings and parking tags, which osm_context.py also
read, are not written: the context prior doesn't use them.

Writes a Parquet file with one row per point: `lon`, `lat` (WGS84 degrees, float64).
With `--bbox min_lat min_lon max_lat max_lon`, only points inside it are kept
(osm_context.py kept the graph dump's box); by default, every point in the extract.

Usage (pyosmium; about 5 minutes for Washington):
  uv run --with osmium --with pyarrow --with numpy python osm_pois.py IN.osm.pbf OUT.parquet [--bbox ...]
"""
import argparse

import numpy as np
import osmium
import pyarrow as pa
import pyarrow.parquet as pq

POI_KEYS = ("shop", "amenity", "office", "tourism")


class Pois(osmium.SimpleHandler):
    def __init__(self, bbox):
        super().__init__()
        self.bbox = bbox
        self.lat, self.lon = [], []
        self.nodes = self.ways = self.outside = 0

    def add(self, lat, lon):
        b = self.bbox
        if b is not None and not (b[0] <= lat <= b[2] and b[1] <= lon <= b[3]):
            self.outside += 1
            return
        self.lat.append(lat)
        self.lon.append(lon)

    def node(self, n):
        if any(k in n.tags for k in POI_KEYS) and n.location.valid():
            self.nodes += 1
            self.add(n.location.lat, n.location.lon)

    def way(self, w):
        t = w.tags
        if "highway" in t or not any(k in t for k in POI_KEYS):
            return
        try:
            lats = [n.location.lat for n in w.nodes if n.location.valid()]
            lons = [n.location.lon for n in w.nodes if n.location.valid()]
        except osmium.InvalidLocationError:
            return
        if not lats:
            return
        self.ways += 1
        self.add(float(np.mean(lats)), float(np.mean(lons)))


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("pbf")
    ap.add_argument("out")
    ap.add_argument("--bbox", type=float, nargs=4, metavar=("MIN_LAT", "MIN_LON", "MAX_LAT", "MAX_LON"))
    a = ap.parse_args()
    h = Pois(a.bbox)
    h.apply_file(a.pbf, locations=True, idx="flex_mem")
    # zstd: the Rust Parquet reader is built without snappy, pyarrow's default.
    pq.write_table(pa.table({"lon": np.array(h.lon, np.float64), "lat": np.array(h.lat, np.float64)}), a.out,
                   compression="zstd")
    print(f"{h.nodes} POI nodes, {h.ways} POI ways; {len(h.lat)} points written to {a.out}"
          + (f" ({h.outside} outside the box)" if a.bbox else ""))


if __name__ == "__main__":
    main()
