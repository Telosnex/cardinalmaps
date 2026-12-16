#!/usr/bin/env -S uv run --script
# /// script
# dependencies = ["shapely>=2"]
# ///
"""Check the App Store Connect coverage file against a routing release.json."""

import argparse
import json
from pathlib import Path

from shapely import box, is_valid_reason, prepare
from shapely.geometry import shape

COVERAGE = (
    Path(__file__).resolve().parents[1] / "docs/ios-native/routing-coverage.geojson"
)


def check_geometry(data):
    if not isinstance(data, dict) or data.get("type") != "MultiPolygon":
        raise ValueError("Expected one GeoJSON MultiPolygon")
    polygons = data.get("coordinates")
    if not isinstance(polygons, list) or not 1 <= len(polygons) <= 20:
        raise ValueError("Expected 1–20 polygons")
    for number, polygon in enumerate(polygons, 1):
        if not isinstance(polygon, list) or len(polygon) != 1:
            raise ValueError(
                f"Polygon {number} must have one exterior ring and no holes"
            )
        ring = polygon[0]
        # Check the raw positions before Shapely closes open rings automatically.
        if (
            not isinstance(ring, list)
            or not 4 <= len(ring) <= 20
            or ring[0] != ring[-1]
        ):
            raise ValueError(f"Polygon {number} needs a closed ring of 4–20 positions")
        for point in ring:
            if (
                not isinstance(point, list)
                or len(point) != 2
                or any(type(n) not in (int, float) for n in point)
                or not -180 <= point[0] <= 180
                or not -90 <= point[1] <= 90
            ):
                raise ValueError(
                    f"Invalid [longitude, latitude] in polygon {number}, {point}"
                )
        if any(abs(a[0] - b[0]) > 180 for a, b in zip(ring, ring[1:])):
            raise ValueError(f"Split polygon {number} at the antimeridian")
    coverage = shape(data)
    if not coverage.is_valid:
        raise ValueError(is_valid_reason(coverage))
    if not all(p.exterior.is_ccw for p in coverage.geoms):
        raise ValueError("Exterior rings must run counterclockwise")
    return coverage


def check_release(coverage, release):
    if not isinstance(release, dict) or release.get("kind") != "routing":
        raise ValueError("Expected a routing release.json")
    cells = release.get("index_cells")
    if not isinstance(cells, list) or not cells:
        raise ValueError("Expected a routing release.json with populated index_cells")
    prepare(coverage)
    missing = []
    for cell in cells:
        # See level0_cell in publish/src/cardinal_publish/routing.py.
        if type(cell) is not int or not 0 <= cell < 90 * 45:
            raise ValueError(f"Invalid Valhalla level 0 cell {cell}")
        row, col = divmod(cell, 90)
        west, south = -180 + 4 * col, -90 + 4 * row
        if not coverage.covers(box(west, south, west + 4, south + 4)):
            missing.append(cell)
    if missing:
        raise ValueError(
            f"{len(missing)} cells outside coverage, starting with {missing[:10]}"
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("release", type=Path, help="Path to the routing release.json")
    parser.add_argument("--coverage", type=Path, default=COVERAGE)
    args = parser.parse_args()
    try:
        geometry = check_geometry(json.loads(args.coverage.read_text()))
        metadata = json.loads(args.release.read_text())
        check_release(geometry, metadata)
    except (OSError, ValueError) as error:
        parser.error(str(error))
    print(
        f"{len(geometry.geoms)} valid polygons cover all {len(metadata['index_cells'])} cells."
    )
