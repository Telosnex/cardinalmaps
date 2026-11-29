"""What the context correction does off the bus network, in King County Metro's service area
(the area write-separated gives speeds, from its log).

1. The factor exp(b0 + beta . z) by road class over every street edge in the area, against the
   edges buses cover (ratios-running-rhd's edge_ratios.parquet, as write-separated counts
   them), and how often it falls outside the fit's training range (where the writer clamps).
2. Mean prior speed by class at Tuesday 03:00, 08:00, and 17:00 with and without the term, as
   the tiles store it (speedcheck's per-edge CSVs of tiles-baseline-priors-mw2, identical to
   routing-wa/tiles-kcm-priors-mw2, and routing-wa/tiles-kcm-priors-mw2-ctx): length over
   time (harmonic, length-weighted), so it is the speed a car would average over the class.

Usage: offnet.py [fit.json] [edge_context.parquet]   (uv run --with duckdb --with numpy --with pyarrow --with pandas)
"""
import json
import os
import sys

import duckdb
import numpy as np

K = "/mnt/maps/cardinal/gtfsrt-traffic/kcm"
CTX = os.environ.get("CTX", f"{K}/context")
FIT = sys.argv[1] if len(sys.argv) > 1 else f"{CTX}/context_fit_ratios_rhd_e150.json"
EDGES = sys.argv[2] if len(sys.argv) > 2 else f"{CTX}/edge_context_w150.parquet"
# write-separated's service area (its log: stops' bounding box plus 0.02 degrees).
AREA = (-122.52662199999999, 47.1691174, -121.76583500000001, 47.885589100000004)
CLASSES = ["Primary", "Secondary", "Tertiary", "Unclassified", "Residential"]
RAW = ["poi_150", "signals_per_km", "turn_lane_share", "base_pace_s_per_m", "intersections_500"]
out = open(f"{CTX}/offnet.txt", "w")


def say(*a):
    print(*a)
    print(*a, file=out)


def transform(raw):
    f = np.where(np.isfinite(raw), raw, 0.0)
    return np.column_stack([np.log1p(f[:, 0]), np.log1p(f[:, 1]), f[:, 2], np.log(raw[:, 3]), np.log1p(f[:, 4])])


c = duckdb.connect()
e = c.sql(f"""select e.*, r.edge_id is not null covered from '{EDGES}' e
  left join (select distinct edge_id from '{K}/control-delays-rhd/ratios-running-rhd/edge_ratios.parquet') r using (edge_id)
  where street and lon >= {AREA[0]} and lon <= {AREA[2]} and lat >= {AREA[1]} and lat <= {AREA[3]}""").df()
fits = json.load(open(FIT))
say(f"{len(e)} street edges in the area, {int(e['covered'].sum())} covered by buses; fit {FIT}")
for part in ("running", "whole"):
    fj = fits[part]
    T = transform(e[RAW].to_numpy())
    eta = fj["intercept"] + ((T - np.array(fj["mean"])) / np.array(fj["sd"])) @ np.array(fj["beta"])
    lo, hi = fj["min_log_factor"], fj["max_log_factor"]
    e[f"f_{part}"] = np.exp(np.clip(eta, lo, hi))
    e[f"low_{part}"] = eta < lo
    e[f"high_{part}"] = eta > hi
    say(f"\n== {part} fit (window {fj.get('window_m')}): factor by class, length-weighted percentiles; "
        f"training range {np.exp(lo):.3f} to {np.exp(hi):.3f}")
    say(f"{'class':<13} {'edges':>8} {'km':>7}   {'p1':>6} {'p10':>6} {'p50':>6} {'p90':>6} {'p99':>6} "
        f"{'mean':>6}   {'clamped low':>11} {'high':>6}")
    for cl in CLASSES + ["Trunk", "Motorway"]:
        for cov, name in ((None, "all"), (False, "no bus"), (True, "bus")):
            m = (e["road_class"] == cl).to_numpy().copy()
            if cov is not None:
                m &= e["covered"].to_numpy() == cov
            if m.sum() == 0:
                continue
            f = e[f"f_{part}"].to_numpy()[m]
            L = e["length_m"].to_numpy()[m]
            o = np.argsort(f)
            cw = np.cumsum(L[o]) / L.sum()
            q = [f[o][np.searchsorted(cw, p)] for p in (0.01, 0.1, 0.5, 0.9, 0.99)]
            note = " (not applied)" if cl in ("Trunk", "Motorway") else ""
            say(f"{cl + ' ' + name:<13.13} {m.sum():>8} {L.sum() / 1000:>7.0f}   " + " ".join(f"{x:>6.3f}" for x in q)
                + f" {np.average(f, weights=L):>6.3f}   {e[f'low_{part}'].to_numpy()[m].mean():>11.4f} "
                f"{e[f'high_{part}'].to_numpy()[m].mean():>6.4f}{note}")

# The whole tile set (Washington), for how often the clamp would bind outside King County.
wa = c.sql(f"select road_class, {', '.join(RAW)} from '{EDGES}' where street").df()
fj = fits["running"]
eta = fj["intercept"] + ((transform(wa[RAW].to_numpy()) - np.array(fj["mean"])) / np.array(fj["sd"])) @ np.array(fj["beta"])
say(f"\n== whole tile set (Washington, {len(wa)} street edges): running fit clamped low / high by class")
for cl in CLASSES + ["Trunk", "Motorway"]:
    m = (wa["road_class"] == cl).to_numpy()
    say(f"  {cl:<13} {m.sum():>8} {np.mean(eta[m] < fj['min_log_factor']):.4f} {np.mean(eta[m] > fj['max_log_factor']):.4f}")

say("\n== raw features, length-weighted medians (bus-covered vs not)")
say(f"{'class':<20} " + " ".join(f"{r:>18}" for r in RAW))
for cl in CLASSES:
    for cov in (True, False):
        m = ((e["road_class"] == cl) & (e["covered"] == cov)).to_numpy()
        L = e["length_m"].to_numpy()[m]
        med = []
        for r in RAW:
            x = e[r].to_numpy()[m]
            o = np.argsort(x)
            med.append(x[o][np.searchsorted(np.cumsum(L[o]) / L.sum(), 0.5)])
        say(f"{cl + (' bus' if cov else ' no bus'):<20} " + " ".join(f"{v:>18.4g}" for v in med))

# Speeds as stored.
s = c.sql(f"""select b.edge_id, b.class, b.length_m, b.base, b.tue03 b03, b.tue08 b08, b.tue17 b17,
    x.tue03 c03, x.tue08 c08, x.tue17 c17, r.edge_id is not null covered
  from read_csv_auto('{CTX}/speeds_baseline.csv') b join read_csv_auto('{CTX}/speeds_ctx.csv') x using (edge_id)
  left join (select distinct edge_id from '{K}/control-delays-rhd/ratios-running-rhd/edge_ratios.parquet') r using (edge_id)""").df()
say(f"\n== mean prior speed by class, km/h (length / time over the class's edges), Tuesday; {len(s)} edges with speeds")
say(f"{'class':<22} {'edges':>7} {'km':>6} " + " ".join(f"{'%s base' % h:>9} {'%s ctx' % h:>8} {'chg':>6}" for h in ("03", "08", "17")))
for cl in CLASSES + ["Trunk", "Motorway"]:
    for cov, name in ((None, ""), (False, " no bus"), (True, " bus")):
        m = (s["class"] == cl).to_numpy().copy()
        if cov is not None:
            m &= s["covered"].to_numpy() == cov
        if m.sum() == 0:
            continue
        L = s["length_m"].to_numpy()[m]
        cells = []
        for h in ("03", "08", "17"):
            vb = L.sum() / (L / s[f"b{h}"].to_numpy()[m]).sum()
            vc = L.sum() / (L / s[f"c{h}"].to_numpy()[m]).sum()
            cells.append(f"{vb:>9.1f} {vc:>8.1f} {100 * (vc / vb - 1):>+5.1f}%")
        say(f"{cl + name:<22} {m.sum():>7} {L.sum() / 1000:>6.0f} " + " ".join(cells))
say("\n== edges faster than their default speed at 03:00 (share of edges / of km)")
for cl in CLASSES:
    m = (s["class"] == cl).to_numpy()
    L = s["length_m"].to_numpy()[m]
    for tag in ("b", "c"):
        fast = s[f"{tag}03"].to_numpy()[m] > s["base"].to_numpy()[m] + 0.5
        say(f"  {cl:<13} {'baseline' if tag == 'b' else 'context ':<9} {fast.mean():.4f} / {L[fast].sum() / L.sum():.4f}")
