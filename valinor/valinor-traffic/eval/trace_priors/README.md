# Trace priors experiment

Tests the nightly job's method proposed in
[traffic-priors-from-traces.md](../../../docs/traffic-priors-from-traces.md)
before anything is built, with bus passages standing in for user driving.
The scripts keep their working names for the design's terms:
the "shape" is the design's weekly curve, "shrinkage" is its borrowing from larger areas,
and a "unit" is a cell and road class.
No routing or traffic provider is called, and nothing here is used by the pipeline.

A session is one bus trip (`trip_id`, `start_date`): its passages of road segments are what a phone
would have seen on one drive. `prep.py` aggregates each session the way the design's phone would,
into rows keyed by cell (one of the 4 x 4 districts of the 0.25° tile), road class,
default-speed bin, and hour of week, with metres, running seconds, and default seconds.
Running seconds are the pipeline's car-like bus time: `unflagged_s` less what each scheduled stop
costs a bus beyond dwell (`common.STOP_S`).
Paces faster than the default speed are clamped to it on each session row
(not each passage: one bus passage's time is a sample, see `prep.py`).
Bus-lane segments are left out of every analysis; motorways come from the car-speed model's output.

The model, its estimator, and every choice the design leaves open are in `model.py`'s docstring.
In short: a regional shape per class group from a rank-1 fit of the pooled ratios, normalised
to 0 (free flow) and 1 (each period's worst hour); level and three depths per unit solved jointly as
a penalised least squares whose penalties are the design's shrinkage
`(n observed + k parent) / (n + k)`, with `n` in kilometres for the level and in
kilometres times shape squared for a depth; and an optional hour tier.
Periods: weekday before 13:00 (AM), weekday from 13:00 (PM), and Saturday and Sunday.

## Running

Python through `uv`, from this directory, offline.
Data paths are in `common.py` (`CITIES`; override the root with `$TRACE_PRIORS_DATA`),
and every output goes to `$TRACE_PRIORS_OUT` (default `/mnt/maps/cardinal/gtfsrt-traffic/kcm/trace-priors`),
under `kcm/` (and `mt/` for Minneapolis's rows).
Each script also writes its printout there as `<script>.txt`.

```sh
UV="uv run --offline --with duckdb --with numpy --with pandas --with pyarrow"
$UV python prep.py kcm          # 10 s: King County session rows
$UV python prep.py mt           # 5 s: Metro Transit (Minneapolis) session rows
$UV python plant.py             # 1 min: planted-parameter checks (asserts)
$UV python noise.py             # 1 min: how noisy one session row is
$UV python learn.py tile 60     # 1 min: question 1-2 draws, tiles
$UV python learn.py cell 20     # 2 min: the same for districts (question 3)
$UV python learn.py tile 60 0.5 # 1 min: tiles with session noise scaled down (sensitivity)
$UV python report.py tile       # learning curves and constants; also `cell`, `tile_a0.5`
$UV python district.py          # 10 s: question 3 with all the data
$UV python district.py unsignalled  # the same on segments without a signal
$UV python classes.py           # 30 s: question 4
$UV python shape.py             # 2 min: question 5, both cities
```

Commands use `$UV` unquoted, so run them from bash or sh (zsh doesn't split it).

| script | what it does | writes |
| --- | --- | --- |
| `common.py` | paths, keys (tile, cell, hour of week, periods), class groups, loading rows, `cube` | (imported) |
| `model.py` | the shape fit, the shrinkage fit, predictions, the hour tier, the per-hour baseline | (imported) |
| `prep.py <city>` | passages to per-session phone rows; segment positions and default speeds; sanity checks | `<city>/segments.parquet`, `<city>/session_rows.parquet`, `<city>/prep.txt` |
| `plant.py` | plants a known shape, levels, and depths in the real rows' coverage and checks the estimator recovers them | `plant.txt` |
| `noise.py` | variance of one session row around its hour mean, by row length, three ways (with and without the clamp, and from crossing time, which has no dwell-attribution sampling) | `noise.txt` |
| `learn.py <tile\|cell> [draws] [alpha]` | draws N sessions (random, or PM-only) per area and fold, fits every combination of constants, scores against held-out weeks | `learn_<tag>.npz`, `learn_<tag>.txt` |
| `report.py <tag>` | constants picked out of fold, learning curves by sessions and by km against the prior and the per-hour bins, parameter convergence | `report_<tag>.txt` |
| `district.py` | district against tile with all the data, shrinkage constant, and by district kilometres | `district.txt` |
| `classes.py` | correlation of level and depth deviations between arterial classes, and between arterials and motorways, within tiles and districts | `classes.txt` |
| `shape.py` | lack of fit of the shared shape against each unit's own 168-hour profile, period variants, and the shape swapped between cities | `shape.txt`, `shape_profiles.csv` |
| `score_rust.py <even file> <odd file>` | scores the built job's priors files (`valinor-trace-priors`, run on one parity of weeks each) on the other weeks, as `learn.py` and `district.py` score; see that crate's README | `../trace-priors-rust/score_rust.txt` |

## Design notes

- Held out by week and by session at once in `learn.py`: training sessions come from the even (or
  odd) calendar weeks and the truth from the others. `district.py`, `classes.py`, and `shape.py`
  split by week parity too.
- Every error is a relative RMS over hours of week with the held-out truth's own sampling variance
  subtracted (from random halves of its sessions in `learn.py` and `district.py`; from the
  disagreement of the two halves' own profiles in `shape.py`), so 0 is a perfect predictor.
  Units (an area and a class) are weighted equally, and hours of week equally.
- A tile's parent is the region without the tile; a district's is its tile without the district.
  The shape always comes from the other tiles. Nothing a unit is scored on is in its parent.
- Veterans Day (2026-11-11) is left out everywhere.
- Metro Transit has no per-edge default speeds: its segments take King County's class median default
  speed, so its levels are relative to a class constant and its clamp is only approximate.
  It is used for the shape questions only.
- The rows carry a `signalled` flag the phone wouldn't send (whether the segment has a traffic
  signal), for checks on running pace without signal delay; the clamp is on the phone's key.
