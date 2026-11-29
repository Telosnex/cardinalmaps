# Live traffic nowcast backtest

Can live King County Metro bus positions improve traffic predictions over the historical
(leave-one-week-out) bus-derived profile? Everything runs offline on the archived per-passage table
(`passages-rhd/`, see `src/passages.rs`); no network calls.

Inputs: `/mnt/maps/cardinal/gtfsrt-traffic/kcm/passages-rhd/` and the static GTFS shapes.
Outputs: `/mnt/maps/cardinal/gtfsrt-traffic/kcm/nowcast/` (override with `NOWCAST_DATA`).

## Scripts

Run from this directory, in order:

```sh
R="uv run --with duckdb --with numpy --with pyarrow --with scipy"
$R prep.py                     # passages + LOWO profile, stretch metadata, overlaps (~15 s)
$R q12_signal.py               # Q1 persistence, Q2 spatial reach, decomposition (~6 min)
$R report_signal.py            # print the Q1/Q2 tables
$R q3_nowcast.py fit           # tune P1-P3 on the training weeks (~13 min; caches its sample)
$R q3_nowcast.py fitgate       # (re)fit only the gated incident layer, from the cache
$R q3_nowcast.py eval          # score P0-P3 on the held-out weeks (~13 min)
$R q3_nowcast.py eval --plant  # planted-slowdown test (400 x 1.5 for 60 min over 1.5 km)
$R report_nowcast.py           # print the Q3 tables (bootstrap over days)
$R check_planted_response.py   # how much the raw evidence vs the tuned model reacts to a plant
$R q4_incidents.py             # Q4 episodes, detection latency, durations (~5 min)
$R q4_incidents.py --null      # same on shuffled ratios: the definition's noise-only rate
$R q4_incidents.py --plant     # planted-incident test (200 x 3 for 30 min over 1 km)
$R --with pandas --with tabulate report_incidents.py  # print the Q4 tables
```

`NOWCAST_MAX_DAYS=n` limits any step to its first n days, for smoke tests. `fit` caches its
training sample in `nowcast_train_sample.npz`; delete it after changing features in `day_cells`.

## Method in brief

- **Profile (P0)**: mean `unflagged_s` per passage for (stretch, weekday / Saturday / Sunday,
  local hour), fitted on all weeks except the passage's own (weeks run Monday to Sunday), shrunk
  toward the stretch's hour and overall means with a prior of 10 passages. Operating days run
  03:00 to 03:00 local.
- **Corridor**: a stretch plus the overlapping parts of other routes' stretches (shared graph
  edges), weighted by the shared fraction of each passage.
- **Residual** of a window: `log((U + 20) / (E + 20))` of summed sampled and expected seconds;
  only cells with `E >= 20 s` count.
- **Noise control**: vehicles are hashed into two halves; persistence and spatial correlations
  always pair one half with the other, so covariances measure the shared traffic signal and not
  a bus's own slowness or single-passage noise. Evidence windows are by `exit_ts`, targets by
  `enter_ts`; evidence must have exited 2 minutes before the decision time.
- **Split**: all tuning on weeks 0-4 (2026-09-09 to 2026-10-11); scoring on weeks 5-10
  (2026-10-12 to 2026-11-22). Uncertainty is a bootstrap over days.
- **Bus lanes** are their own group throughout.

See each script's docstring for the exact definitions. The outputs of the 2026-11-29 run (and
`report_*.md` with the printed tables) are in the output directory; that `eval` run predates the
`P1x2+gate` model, which was fitted (training weeks only) but not scored on held-out weeks because
its training gain was nil.
