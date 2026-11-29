# Cross-route comparison of bus times on shared roads

Do different routes give the same `unflagged_s` on the same road segment once dwell is out?
A pattern that has no scheduled stop on a segment is the most car-like observer we have;
comparing it with a pattern that stops there, at the same date and hour, measures the
bus-stop effect directly instead of through the regression in `src/separated_fit.rs`.

Data: `valinor-traffic passages --units road` output (`passages-road/`, KCM, 75 days), the
static GTFS, and (replication) Metro Transit's `passages-road/` with its five weekly feeds.
Outputs go to `$CROSS_ROUTE` (default `/mnt/maps/cardinal/gtfsrt-traffic/kcm/cross-route`);
each analysis script also writes its printout there as `<script>[_<cell>].txt`.
Every script runs in seconds and under 5 GB.

## Running

```sh
UV="uv run --with duckdb --with numpy --with pyarrow"
K=/mnt/maps/cardinal/gtfsrt-traffic/kcm; O=$K/cross-route; mkdir -p $O/tmp
$UV python prep.py $K/passages-road $K/static/current $O   # passages, shapes, shape segments
$UV python turns.py $K/static/current $O                   # turn angles in and out of each segment
$UV python stops.py $K/static/current $O                   # stop IDs and timepoints per shape segment
$UV python pairs.py $O                                     # pair sums, cell = date and hour
$UV python pairs.py $O --cell dq                           # date and quarter hour
$UV python pairs.py $O --cell dhs                          # date, hour, and vehicle series
$UV python pairs.py $O --plant 7                           # planted +10 s on stopping patterns
$UV python stop_effect.py                                  # points 1 and 2 (also --cell dq / dhs)
$UV python plant_check.py                                  # fails unless the plant is recovered
$UV python pooling.py                                      # point 3
$UV python correction.py                                   # points 2 (vs the fit) and 4
$UV python rust_check.py                                   # Rust's corrections (write-separated) on the same segments
$UV python flag_scale.py                                   # out-of-sample test of stop-effects --flag-share-slope
```

Metro Transit replication (stop-zone dwell instead of `STOPPED_AT`):

```sh
M=/mnt/maps/cardinal/gtfsrt-traffic/metro-transit; O2=$O/metro-transit; mkdir -p $O2/tmp
$UV python merge_feeds.py $O2/static static-2026-10-18=$M/static-2026-10-18 static-2026-10-25=$M/static-2026-10-25 \
  static-2026-11-01=$M/static-2026-11-01 static-2026-11-08=$M/static-2026-11-08 static-2026-11-15=$M/static
$UV python prep.py $M/passages-road $O2/static $O2 America/Chicago
$UV python turns.py $O2/static $O2 && $UV python stops.py $O2/static $O2 && $UV python pairs.py $O2
CROSS_ROUTE=$O2 $UV python stop_effect.py && CROSS_ROUTE=$O2 $UV python pooling.py
```

Commands use `$UV` unquoted, so run them from bash or sh.

## Method

- **Unit**: a shape's pass over a road segment (`shape_segments.parquet`). Stops on it come
  from `link_shape_stops.parquet` (by class, Rust's classification) and, by stop ID, from
  `stop_times.txt` (`stops.py`; the counts agree on 96% of shape segments).
- **Pairs** (`pairs.py`): two shape segments of *different routes* on one segment, matched in
  time cells (date and hour by default). Per cell, the difference of means is weighted by
  w = nA nB / (nA + nB); per pair and period the sums are kept. The holiday is left out.
- **Fairness filters**: `ctx` = both shapes come from the same segment and go on to the same
  one (no turn differs at either end); `ctx+adj` = also the same number of stops on the links
  just outside the segment. Turn angles (`turns.py`) characterize pairs that diverge.
- **Estimates** are ratios of sums (passage-weighted) and, as a check against a few heavy
  corridors carrying everything, the mean of per-segment estimates with equal weight per
  segment ("segments equal"). Intervals: 95% Poisson bootstrap over segments, 1000 draws.
- **Noise** (`pooling.py`): per pair and period, the long-run difference D and its sampling
  variance V (each shape segment's pooled within-cell variance); the persistent between-route
  disagreement is sqrt(sum w (D^2 - V) / sum w T^2). The noise floor is the same on split
  halves of one shape segment's runs, which must come out ~0.
- **Planted check** (`plant_check.py`): +10 s on every passage of a stopping shape segment on a
  random half of segments; the mixed-pair S - N must move by exactly +10 s there (all three
  time measures and both halves of the flagged split) and by 0 elsewhere.

## Caveats

- Mixed segments (one route stops, another of a different route doesn't) are few: about 250
  segments pass `ctx`, most with one stop. Downtown corridors (3rd Ave) carry most passages,
  so passage-weighted and segments-equal estimates differ; read the segments-equal ones for a
  network-wide correction.
- "Same stop count by class" isn't "same stops": downtown blocks have several bays. Use the
  stop-ID match for same-stop comparisons.
- Selecting a stopper's passages by whether they had a flagged report conditions on a
  sampling outcome; read that split qualitatively.
- A non-stopping bus is still a bus (acceleration, lane, top speed); nothing here measures the
  bus-car gap itself.
