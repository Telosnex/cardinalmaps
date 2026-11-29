# Road pooling: per-route evidence against evidence keyed to the road

Should the arterial estimator pool every route on a road (`passages --units road`) instead of
keeping each shape's own stretches, and with what combination rule? Everything here is a
held-out bus time; no routing or traffic provider is called.

Inputs (all read-only):

- the cross-route analysis' flattened road-keyed tables (`eval/cross_route/prep.py`,
  `turns.py`, `stops.py`): `kcm/cross-route/` and `kcm/cross-route/metro-transit/`
  (`passages.parquet`, `shape_segs.parquet`, `turns.parquet`, `seg_stops.parquet`,
  `shapes.parquet`), themselves from `kcm/passages-road` and `metro-transit/passages-road`;
- `passages-road/` (segments, links, `segment_links`, `link_edges`, `shape_segments`);
- for Q3 and Q4, today's outputs: `kcm/ratios-rhd/edge_ratios.parquet`,
  `kcm/stops-v2/edge_stop_effects.parquet`, `kcm/passages-rhd/` (stretches and their edges) and
  the bus harness' Y1 rows `kcm/eval-bus/y1_rows.parquet`.

Outputs go to `/mnt/maps/cardinal/gtfsrt-traffic/kcm/road-pooling/` (King County Metro) and its
`metro-transit/` subfolder, each with a `shape-units/` subfolder for the per-shape units; every
script writes its printout next to its data as `<script>.txt`.

## Running

Python through `uv`, from this directory, one script at a time (peak about 6 GB).

```sh
UV="uv run --with duckdb --with numpy --with pyarrow --with scipy"
K=/mnt/maps/cardinal/gtfsrt-traffic/kcm; M=/mnt/maps/cardinal/gtfsrt-traffic/metro-transit; O=$K/road-pooling
mkdir -p $O/tmp $O/shape-units/tmp $O/metro-transit/tmp $O/metro-transit/shape-units/tmp
$UV python prep.py $K/cross-route $K/passages-road $O --trolley                             # seconds
$UV python prep.py $K/cross-route $K/passages-road $O/shape-units --trolley --shape-units
$UV python prep.py $K/cross-route/metro-transit $M/passages-road $O/metro-transit
$UV python prep.py $K/cross-route/metro-transit $M/passages-road $O/metro-transit/shape-units --shape-units
for d in $O $O/shape-units $O/metro-transit $O/metro-transit/shape-units; do
  ROAD_POOLING=$d $UV python -W ignore q1.py             # KCM ~10 min, Metro Transit ~1 min
done
ROAD_POOLING=$O $UV python -W ignore plant.py            # 1 min, fails on a mismatch
ROAD_POOLING=$O/metro-transit $UV python -W ignore plant.py   # fails on eb (see Results)
$UV python -W ignore q2.py $O $O/shape-units
$UV python -W ignore q2.py $O/metro-transit $O/metro-transit/shape-units
$UV python -W ignore q3.py $O $K/ratios-rhd/edge_ratios.parquet $K/stops-v2/edge_stop_effects.parquet $K/passages-road
$UV python -W ignore q4.py $O/shape-units $K/passages-road $K/passages-rhd $K/eval-bus $K/ratios-rhd/edge_ratios.parquet
```

Commands use `$UV` unquoted, so run them from bash or sh.

| script | what it does | what it prints |
| --- | --- | --- |
| `prep.py` | units (a route's pattern on a segment, or with `--shape-units` one shape's pass) with their stop, turn, terminal, trolleybus facts; compact passages | unit and passage counts; fails if the unit join loses or duplicates passages |
| `rp.py` | shared code: the training model (cell sums, route-term regression, variance components) and every predictor; the bus harness' metrics (`eval/bus/common.py`) | (imported) |
| `q1.py` | leave-one-week-out; target = a unit's held-out mean `unflagged_s` per (day type, hour) cell, >= 3 passages; predictors own / pool / corr / corrp / eb / off / ebo (+ inner-CV variants) and, with the route held out on the segment, today / pool / corr | per fold the fitted terms and variance components; coverage by own-passage band; metric tables with paired week and segment bootstrap deltas, overall, on shared cells, per band, no-own-history cells, route held out (all and car-like units); by class and period |
| `plant.py` | one route x 1.15 on half its shared segments | the change in bias per predictor; fails unless `eb`/`ebo` keep the route's level and `pool` doesn't |
| `q2.py` | all data | usable (segment, day type, hour) cells by hour from the best shape / pattern / pooled at 30 and 10 passages; how far pooling moves a route's estimate; the car level L_g against today's rule and the raw pool, by class and period |
| `q3.py` | all data, KCM | L_g against today's per-edge car time (edge_ratios bus pace less tonight's per-stop pace), decomposed into unit/measurement and term changes; by class, period, segment-cell facts; the top segments |
| `q4.py` | the bus harness' Y1 rows, and q1's shape-unit rows | stretch predictions from segment paces attributed to links (own shape; and pooled over overlapping segments) against `pred_base`, by branch-link share and alignment; the reverse (stretch paces onto road units); per edge, link-attributed pace against edge_ratios |

## Design

- **Unit** (`prep.py`): the route's own evidence on a segment is its pattern unit, (segment,
  route, segment before, segment after, stops by class): shapes of one route that run the
  segment the same way. For Metro Transit this joins one pattern's shapes across the weekly feed
  versions (whose shape IDs carry the feed); for KCM 24,504 shape passes become 17,897 units.
  `--shape-units` keeps one shape per unit, today's per-shape evidence.
- **Target**: the unit's mean `unflagged_s` over the held-out week's passages in a (day type,
  hour) cell with >= 3 passages, so thin training cells are scored too; variance from random
  split halves, `xrmse` as in the harness. Folds are calendar weeks with >= 3 non-holiday days
  (KCM 11, Metro Transit 4); the holiday 2026-11-11 is in neither side. Intervals: 95% paired
  Poisson bootstrap over weeks and over segments, 200 draws. With 4 folds, read Metro
  Transit's segment intervals.
- **Route terms** (`corr`): per fold, a within-(segment, day type, hour) weighted regression of
  unit-cell means on the unit's stops by class, turn-out > 45 deg, turn-in > 45 deg, and (KCM)
  trolleybus share x the cell mean; weights min(n, 30). `corrp` adds shape start / end on the
  segment, timepoints, stops on the adjacent links, RapidRide.
- **Variance components**: s2 = n x the day-split variance of a unit-cell mean over its mean
  squared (day-clustered per-passage variance); tau2 = mean over cells with >= 10 passages on
  both sides of (own - corr_xself)^2 less both sampling variances, over own^2. `eb` uses
  k = s2 / tau2 in precision weights (prior variance tau2 + s2 / n_others).
- **Offsets** (`off`, `ebo`): a unit's ratio of its own time to the other units' corrected
  prediction over all its training cells (rho), shrunk toward 1 by its passage count; `ebo`
  blends the unit's own cell with `corr_xself x rho`.
- Car-like units: no scheduled stop on the segment, turn < 20 deg in and out, not a shape end,
  trolleybus share < 0.2.

## Caveats

- The `today_xroute` stop seconds are `write-separated`'s fixed StopSeconds::MEASURED, which the
  cross-route study measured on all 75 days (a few global constants; everything else is fit
  inside the training weeks).
- Metro Transit's `unflagged_s` comes from stop-zone dwell, not `STOPPED_AT`; its fitted
  near-side and both-sides stop terms are negative (-6.8 s, -8.8 s), so dwell removal there
  takes out time that non-stopping buses also spend; the car level adds it back.
- Removing turn terms makes the car level a straight-through time; turning costs belong to the
  router's turn penalties.

## Results (2026-11-29 run)

- KCM: on cells where a route has its own history (99.96% of held-out passages have >= 10
  training passages in the cell), pooling raw or corrected is worse than the route's own mean
  (xrmse +3.3 points; +6 on shared cells), and the shrinkage rules `eb` / `ebo` tie it
  (-0.03 to -0.16 points, intervals across 0). The persistent between-unit spread on a segment
  is large (tau ~ 0.23 of the cell time, k = s2 / tau2 ~ 5 passages), so a route's own cell
  dominates after a handful of passages.
- Metro Transit: with pattern units (feed versions merged) `ebo` gains 0.65 points on the
  harness rows (1.2 on shared cells), 4.1 on shared cells with 3 to 9 passages and 1.9 with 10 to 29; with today's per-shape units the
  gains are 1.6 (harness rows) and about 4 (all rows with history), 9.5 on 3 to 9 passages.
  Most of Metro Transit's gain is joining one pattern's shapes across feeds.
- A route with no history on a segment (and the car case): other routes predict it with xrmse
  19 to 26%, against 9 to 14% for its own history; fitted route terms gain 0.4 to 0.7 points
  over today's fixed per-stop rule (0 to 0.5 on car-like units).
- `plant.py`: `ebo` keeps a planted +15% for the route (moves <= 0.3 points) on both agencies;
  `eb` keeps it on KCM (-0.7) but not on Metro Transit (-4.5 of 15 points: per-cell shrinkage
  with k ~ 15 and 10 to 30 passages per cell), so Metro Transit's plant check fails on `eb` by
  design of the check.
- Q4: where a stretch and a road unit coincide, nothing is lost. Where they don't, either
  direction of attribution loses (segment paces onto stretches +13 xrmse points, stretch paces
  onto units +9): time within a unit isn't uniform. Branch links (< 200 m, in 2+ segments)
  come out 6% faster than today's per-edge pace, and stretches with > 25% of their length on
  them are under-predicted by 4.7%.
