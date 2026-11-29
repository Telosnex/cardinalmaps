# Bus-only evaluation harness

A yardstick for the GTFS-RT traffic model that uses nothing but King County Metro's own bus
positions: no routing or traffic provider is called. Every number here is a held-out bus
time, and every comparison is read against the noise floor that the targets carry.

The data is the output of `valinor-traffic passages` (`passages-rhd/`): one row per bus run
and stretch (>= 200 m of a shape) it covers whole, 75 days (2026-09-09 to 2026-11-22).
The target everywhere is the held-out mean `unflagged_s` per passage: the sampled time
without `STOPPED_AT` dwell, which is unbiased in aggregate and is what the pipeline
treats as the car-relevant bus time.

## Running

Python through `uv`, from this directory.
Outputs go to `$EVAL_BUS` (default `/mnt/maps/cardinal/gtfsrt-traffic/kcm/eval-bus`).
Each script also writes its printout there as `<script>.txt`.
Peak memory is about 12 GB for `y1.py` and under 10 GB for the others, so run them one at a
time.

```sh
UV="uv run --with duckdb --with numpy --with pyarrow"
$UV python prep.py /mnt/maps/cardinal/gtfsrt-traffic/kcm/passages-rhd $EVAL_BUS   # 5 s
$UV python floor.py             # 1 min: noise floor and variance of a passage
$UV python y1.py                # 40 min: temporal holdout, variants a-d, both designs
$UV python history.py           # 3 min: variant e, history length and recency
$UV python days.py              # 3 min: variant f, the holiday and anomalous days
$UV python plant.py             # 2 min: planted-effect checks (asserts)
$UV --with scipy python y2.py   # 1 min: route holdout and its baselines
$UV python y3.py                # 5 min: whole-run running time
$UV python score.py <predictions.parquet> [--name mine]
$UV python y2_fixed_stops.py <out dir>   # 1 min: S with the bus-stop terms fixed at the cross-route values
```

| script | what it does | what it prints |
| --- | --- | --- |
| `prep.py` | flattens all days into `passages.parquet` (local date, weekday, hour, quarter hour, run and trip IDs) and copies `stretches.parquet` | row counts; fails if its local time disagrees with the Rust `local_hour` / `local_weekday` |
| `floor.py` | split-half noise of every target resolution; resampled sampling floor; leave-one-date-out oracle; variance decomposition of one passage | tables by passage threshold; relative sd by class and period; the shares of sampling, day-to-day, and bus-to-bus variance |
| `y1.py` | leave-one-week-out (11 folds) and first-6-weeks designs; predictors a-d, tuned inside training weeks only | per-fold tuned values; per design and target resolution, metrics with paired bootstrap deltas against `base` (over weeks and over stretches), by class, period, and bus lane |
| `history.py` | forward chaining on weeks 8-10 with 1-8 weeks of history and recency weighting | coverage per history length; metrics and deltas against all history |
| `days.py` | Veterans Day against weekday / Wednesday / Saturday / Sunday profiles; network residual per date | the holiday's service and scores; dates ranked by residual, with hourly profiles |
| `plant.py` | scales a known subset of training times by 1.2; plants a Friday-PM effect | before / after biases; fails on a mismatch |
| `y2.py` | route folds, test stretches, class factor F, separated prior S, neighbour baselines | fold statistics (stretches, km, passages, by class, distance to trained stretches); metrics with bootstrap over routes and over stretches |
| `y3.py` | sums stretch predictions over each held-out run | run-level metrics by length band and period, against sum `unflagged_s` and against sum (`crossing_s - flagged_s`), with the same-trip floor |
| `score.py` | scores a model's predictions on the fixed Y1 or Y2 rows next to the baselines | as `y1.py` / `y2.py` |

## Metrics

Per target cell, weighted by its held-out passages `n`
(definitions in `common.py`):

- `med`, `mape`: passage-weighted median and mean of |pred / target - 1|;
- `bias`: sum(n pred) / sum(n target) - 1;
- `xrmse`: relative RMS error with the target's own sampling variance subtracted
  (from each cell's split halves).
  Its square is unbiased for the error against the cell's true mean.

Read `med` and `mape` with care: with a handful of passages per cell, the target in the
denominator is noisy, so a prediction biased low scores better than the true mean.
A change that lowers `mape` while moving `bias` below zero has usually done just that
(trimmed means do).
`xrmse` and `bias` don't reward that; use them to decide, and `med` to communicate.
`xrmse` is dominated by a few large cells and gets noisy (even clipped at 0) on small
subsets: trust it on the overall rows, not on a class-by-period slice.

Intervals are 95% Poisson bootstrap over clusters (weeks, stretches, routes, or trips),
paired: every predictor shares the draws, so an interval on a delta is the interval of the
delta.

## Scoring contract

`score.py` scores any model on exactly the rows the baselines were scored on.
Write a Parquet file with one row per target row and a column `pred_s`, the predicted mean
`unflagged_s` per passage (seconds) for that stretch and cell.

### Y1: temporal (`y1_rows.parquet`)

Rows: leave-one-week-out day-hour targets.
Keys: `stretch_id`, `day` (days since 2026-09-07, local date), `hour` (local);
also there: `fold` (the held-out calendar week, `day // 7`), `dow`, `n`, `target_s`,
`var_s2`, and every baseline as `pred_<name>`.

Rules for a prediction of a row in fold `w`:
- train only on passages with `day // 7 != w`;
- leave out 2026-11-11 (`day == 65`) entirely;
- tune anything only inside those training weeks.

### Y2: route holdout (`y2_rows.parquet`)

Rows: test stretch-cells of the route folds.
Keys: `fold`, `stretch_id`, `day_type` (0 weekday, 1 Saturday, 2 Sunday), `hour`;
also there: `route_id`, `n`, `target_s`, `var_s2`, `road_class`, `bus_lane`, `length_m`,
`dist_trained_m`, `fit_level`, and the baselines (`pred_F`, `pred_S`, `pred_NB500`,
`pred_NB1K`, `pred_S_NB500`, `pred_S_NB1K`).

Rules for a prediction of a row in fold `f`:
- use no passage of a stretch whose route is in fold `f` (`y2_folds.parquet` maps
  `route_id` to `fold`, and `stretches.parquet` maps `stretch_id` to `shape_id`, whose
  route is in GTFS `trips.txt`);
- static facts (OSM, default speeds, stops, signals) of any stretch are fine;
- leave out 2026-11-11.

`y2_edges.parquet` lists each edge with how many routes cover it and the fold that holds it
out (-1 if none).

### Running it

```sh
$UV python score.py my_y1_predictions.parquet --name mine
```

A file that misses rows is refused; `--allow-missing` scores the covered rows only (and the
baselines on the same rows).
Duplicate keys are refused.

## Design notes

- Holiday 2026-11-11 is left out of training and targets everywhere except `days.py`.
- Weeks run Monday to Sunday from 2026-09-07; week 0 has 5 days (from 09-09 11:34) and
  week 10 ends on 11-22 at 16:00.
- Target thresholds: day-hour cells need >= 3 held-out passages, half and quarter hours
  >= 2, Y2 stretch-cells >= 10; a Y1 target also needs >= 10 training passages in its
  base cell, so every predictor is scored on the same rows (finer profiles fall back to
  `base` where their own cell is empty).
  `floor.txt` shows how the floor falls with the threshold.
- The passages hold only trips listed in the 2026-11-23 static feed: about 8% of
  September's GTFS-RT trips and 3% of early October's are not in it and are missing, so
  early weeks are thinner.
- Commands use `$UV` unquoted, so run them from bash or sh (zsh doesn't split it).
