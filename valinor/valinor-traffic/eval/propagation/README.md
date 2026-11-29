# Spatial transfer: priors for roads without observations

Can graph structure and static road facts predict bus travel times on stretches no training
bus covered better than the separated prior S?
Everything is scored on eval/bus's Y2 route holdout (`../bus/README.md`) with `../bus/score.py`,
on its fixed rows, and every model is fitted and tuned without the held-out fold's passages.
No routing or traffic provider is called.

Outputs go to `$PROP` (default `/mnt/maps/cardinal/gtfsrt-traffic/kcm/propagation`);
each script writes its printout there as `<name>.txt`.

## Running

From this directory, with bash (zsh doesn't split `$UV`):

```sh
UV="uv run --with duckdb --with numpy --with pyarrow --with scipy --with pandas"
# 1. Graph dump (throwaway Rust program, own workspace, depends on valhalla-graphtile by path).
(cd graph_dump && CARGO_TARGET_DIR=$PROP/target cargo build --release --offline)
$PROP/target/release/graph-dump /mnt/maps/cardinal/gtfsrt-traffic/routing-wa/out-v2/tiles $PROP/graph 46.6 -123.3 48.6 -120.6
#    then CSV -> Parquet with duckdb (see "Graph dump" below)                         # 2 s + 1 min
$UV python prep.py                    # 15 s: cells, folds (checked against y2_rows), facts
$UV python relations.py               # 1 min, 10 processes: stretch pairs on the network
$UV python corr.py                    # 10 s: residual correlation by relation (prior S)
$UV python propagate.py --name P_S_nw                 # 3 min: learned-kernel propagation on S
$UV python propagate.py --name P_S_nw_shuffle --shuffle          # gain must vanish
$UV python propagate.py --name P_plant_0.5_nw --plant 0.5        # must recover a planted field
$UV --with osmium python osm_context.py                # 5 min: POI / building / parking context
$UV --with lightgbm python gbm.py --name G_rbo_gate --groups road,bus,osm --class-gate   # 25 min
$UV python corr.py $PROP/pred/G_rbc_cells.parquet --out corr_G_rbc   # correlations after the GBM
$UV python compare.py G_road G_rb G_rbo_gate          # deltas against S with intervals
```

| script | what it does |
| --- | --- |
| `graph_dump/` | dumps every non-shortcut edge with car or bus access (and service roads) in a box: ids, nodes, opposing edge, length, class, use, default speed, speed type, speed limit, lanes, density, access, link / roundabout / internal / tunnel / bridge / toll / unpaved, signals, stop and yield signs, grade, curvature, turn lanes, way id, coordinates, heading, first name; nodes; level transitions |
| `prep.py` | Y2's cells and folds recomputed as `y2.py` does (asserts that every Y2 row's stretch is a test stretch of its fold), S's regressors, road facts `r_*` and bus facts `b_*` per stretch, canonical nodes (levels merged) |
| `lib.py` | loading, the fold rules incl. nested inner folds, S refitted exactly as `y2.py` (checked: max relative difference 2e-16), prediction files, score.py, extra breakdowns |
| `relations.py` | per stretch, a network Dijkstra (2.5 km) to every stretch of another fold; relation: opposite / same street ahead / behind / same street opposite direction / parallel / crossing / other |
| `corr.py` | the residual-correlation-by-relation table (level and shape) for a prior |
| `propagate.py` | prior x exp(propagated level + shape), kernel weights per relation x distance bin learned on inner folds (Nadaraya-Watson, or ridge); `--shuffle`, `--plant` checks |
| `osm_context.py` | POIs, buildings and parking tags from the OSM extract (pyosmium) around each stretch |
| `gbm.py` | LightGBM on the residual to S, road and bus facts in separate interaction groups (log-additive, so bus terms can be switched off); nested route tuning; optional nested class gate |
| `compare.py` | deltas against S with paired route and stretch bootstrap intervals, and breakdowns |

### Graph dump

```sh
cd $PROP && for t in edges nodes transitions; do
  uv run --with duckdb python -c "import duckdb; duckdb.sql(\"copy (select * from read_csv('graph/$t.csv', header=true, sample_size=-1)) to 'graph/$t.parquet' (format parquet)\")"
done && rm graph/*.csv
```

Checked: all 67,925 edges of `bus_edge_speeds_rhd.csv` are in the dump with identical speed,
lanes, density and speed limit; all 68,462 shape edges are in it; every opposing edge whose
tile is in the box has its end node at the edge's start node.

## Nested tuning

In outer fold f, the other four folds are the inner folds: inner training = stretches of
routes in neither f nor g, inner validation = stretches of fold g whose every edge is covered,
among routes outside f, only by routes of g (`y2.py`'s rule one level down, so validation has
the test's single-route domain shift). S is refitted on inner training for inner validation.
GBM round counts and leaf settings, the class gate, and propagation kernels are chosen there.

## Results (2026-11-29)

The full ledger is in `$PROP/ledger.txt`; comparisons in `$PROP/cmp_final.txt`,
`cmp_vs_road.txt` and `cmp_final_vs_rb.txt`; correlation tables in `corr_S.txt` and `corr_G_rbc.txt`.

- Best: `G_rbo` (road facts + bus facts + OSM land use, residual to S): xrmse 32.6% vs S's 35.6%,
  delta -3.0 [-3.7, -2.2] pp (route bootstrap), median 18.3% vs 21.2%, bias +1.4% vs +1.8%.
  Road facts alone (`G_road`): -1.7 [-2.4, -1.1]. It is worse than S on Motorway and Trunk.
- Propagating residuals over the graph adds nothing (|delta| <= 0.2 pp, intervals across 0),
  while passing the shuffle and planted-field checks: residuals of S are specific to a stretch
  and barely correlate with neighbours' (level r <= 0.1 by any relation; shape r ~ 0.1).

## Cross-city and portable forms (follow-up, 2026-11-29)

```sh
UV="uv run --with duckdb --with numpy --with pyarrow --with scipy --with pandas --with lightgbm"
$PROP/target/release/graph-dump /mnt/maps/cardinal/gtfsrt-traffic/routing-mn/out-v2/tiles $PROP/mt/graph 44.3 -94.4 45.7 -92.3
#   (then CSV -> Parquet into $PROP/mt/graph, as above)
$UV python prep_region.py kcm && $UV python prep_region.py mt      # 15 s each
$UV --with osmium python osm_context.py mt && $UV python prep_region.py mt   # 2 min
#   KCM's osm context is osm_context.parquet renamed to $PROP/kcm/osm_context.parquet (stretch_id -> unit)
$UV python xcity.py fit        # 45 min: own-city route holdouts (nested), cross fits, pooled fits
$UV python xcity.py report     # 5 min: calibrations (20 draws per k), tables, Y2-row score.py runs
$UV python xcity_extra.py      # without bus-lane rows; calibrated models by class
OMP_NUM_THREADS=1 $UV python ladder.py && $UV python ladder.py report   # 50 min + 3 min
```

| script | what it does |
| --- | --- |
| `prep_region.py` | the same features and cells for KCM (units = stretches) and Metro Transit (units = edge sequence x route) |
| `xlib.py` | regions, models (S, S + WLS terms, S x exp(linear), GBM), regional calibration, inner folds |
| `xcity.py` | question 1: own-city, other-city, calibrated, and pooled models on each city's own route holdout |
| `xcity_extra.py` | the same without bus-lane rows, and calibrated models by class |
| `ladder.py` | question 2: S + 1/3/5/10 terms in two forms, own-city and cross-city |

Results: `$PROP/ledger.txt` and `$PROP/x/*.txt`.
