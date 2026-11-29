"""Question 5: is one shared shape adequate?

For every tile and arterial class (and every district and class) with enough data, fit on one
half of the weeks (even or odd calendar weeks) and score hour-by-hour against the other half:

- `model`: the regional shape (learned from the other tiles, same half) with the unit's own
  level and depths (no shrinkage);
- `own`: the unit's own 168-hour profile from its half.

Lack of fit is the model's error with the noise taken out. With halves A and B, the true
profile P, and week-to-week plus sampling noise in each half,
E (M_A - y_B)^2 = (M - P)^2 + noise_B and E (y_A - y_B)^2 = noise_A + noise_B, so
lof^2 = mean (M_A / y_B - 1)^2 - mean (y_A / y_B - 1)^2 / 2 (both folds averaged; M's own
estimation noise, four numbers from thousands of kilometres, is neglected). Intervals are
95% bootstrap over units.

Variants: periods split at 12, 13, or 14 h, and a fourth (midday) period; the shape from the
unit's own city or the other city (Seattle's on Minneapolis and back).

Writes `<OUT>/kcm/shape.txt` and `<OUT>/kcm/shape_profiles.csv` (regional relative profile
and shape per city, period scheme 3/13).

Usage: shape.py
"""
import numpy as np
import pandas as pd

import model
from common import OUT, HOW, N_PERIODS, Tee, arterial_rows, boot_ci, cube, load_rows, period_of

say = print
MIN_KM = 20.0  # per hour, in each half, for an hour to be scored
MIN_UNIT_KM = 2000.0  # per half, for a unit to be scored
# "all": every hour of week with data; "day": 05:00 to 23:59 only. The night hours carry most of
# the lack of fit and little traffic, and bus night running (few trips, timepoint holding) is
# the least car-like part of the data.
HOURS = "all"


def city_cubes(city, level):
    R = load_rows(city)
    m = arterial_rows(R)
    area = (R["tile"] if level == "tile" else R["cell"])[m]
    tile = R["tile"][m]
    key = area * 10 + R["class_code"][m]
    keys, ui = np.unique(key, return_inverse=True)
    utile = np.zeros(len(keys), np.int64)
    utile[ui] = tile
    half = (R["week"][m] % 2).astype(int)
    out = {}
    for h in (0, 1):
        sel = half == h
        out[h] = cube(ui[sel], R["how"][m][sel], R["run_s_clamped"][m][sel], R["default_s"][m][sel],
                      R["metres"][m][sel] / 1000, len(keys))
    return keys, utile, out


def shape_for(cubes, keep, per, P):
    S, D, _ = cubes
    return model.shape_fit(S[keep], D[keep], per, P)


def score(city, level, per, P, shape_from=None):
    """Per-unit lack of fit of the model and the own-profile disagreement, both folds."""
    keys, utile, cubes = city_cubes(city, level)
    if shape_from is not None:
        _, _, other = city_cubes(shape_from, "tile")
    rows = []
    for a in (0, 1):
        b = 1 - a
        Sa, Da, Ka = cubes[a]
        Sb, Db, Kb = cubes[b]
        with np.errstate(invalid="ignore", divide="ignore"):
            ya, yb = Sa / Da, Sb / Db
        for u in range(len(keys)):
            if Ka[u].sum() < MIN_UNIT_KM or Kb[u].sum() < MIN_UNIT_KM:
                continue
            if shape_from is None:
                keep = utile != utile[u]  # leave the unit's tile out of the shape
                shape = shape_for(cubes[a], keep, per, P)[0]
            else:
                shape = shape_for(other[a], np.ones(other[a][0].shape[0], bool), per, P)[0]
            L, Dp, _, _ = model.fit(Sa[u], Da[u], Ka[u], shape, per, P, np.float64(1.0), np.zeros(P), 0.0, 0.0)
            M = model.predict(L, Dp, shape, per, P)
            h = (Ka[u] >= MIN_KM) & (Kb[u] >= MIN_KM)
            if h.sum() < 24:
                continue
            if HOURS == "day":
                h &= np.arange(HOW) % 24 >= 5
            em = np.mean((M[h] / yb[u][h] - 1) ** 2)
            eo = np.mean((ya[u][h] / yb[u][h] - 1) ** 2)
            rows.append(dict(unit=keys[u], fold=a, km=Ka[u].sum() + Kb[u].sum(), hours=int(h.sum()),
                             mse_model=em, mse_own=eo, L=float(L), D=np.asarray(Dp).tolist()))
    df = pd.DataFrame(rows)
    g = df.groupby("unit").agg(km=("km", "mean"), mse_model=("mse_model", "mean"), mse_own=("mse_own", "mean"),
                               hours=("hours", "mean"))
    g["lof2"] = g.mse_model - g.mse_own / 2
    return g


def report(name, g):
    w = g.km.to_numpy()
    lof2 = g.lof2.to_numpy()
    rms_m = np.sqrt(np.average(g.mse_model, weights=w))
    rms_o = np.sqrt(np.average(g.mse_own, weights=w))
    l = np.average(lof2, weights=w)
    lo, hi = boot_ci(lof2, w)
    say(f"  {name:<34} units {len(g):>3}  model vs other half {rms_m:.4f}  own vs other half {rms_o:.4f}  "
        f"lack of fit {np.sqrt(max(l, 0)):.4f} [{np.sqrt(max(lo, 0)):.4f}, {np.sqrt(max(hi, 0)):.4f}]  "
        f"(lof^2 {l:+.5f}; units with lof^2 > 0: {(lof2 > 0).mean():.0%})")
    return l


def main():
    global say, HOURS
    say = Tee(f"{OUT}/kcm/shape.txt")
    for HOURS in ("all", "day"):
        main_hours()


def main_hours():
    say(f"\n######## scored hours: {HOURS}")
    say("Lack of fit of the shared-shape model: relative RMS over scored hours, km-weighted over units.")
    say("'own vs other half' is the week-to-week and sampling disagreement of a full 168-hour profile;")
    say("lack of fit = sqrt(mse_model - mse_own / 2), the model's error against the true profile.")
    for city in ("kcm", "mt"):
        for level in ("tile", "cell"):
            say(f"\n{city}, {level} x class (arterial, no bus lane), shape from the other tiles of the same city:")
            for scheme, split in (("3", 12), ("3", 13), ("3", 14), ("4", 13)):
                per = period_of(np.arange(HOW), split=split, scheme=scheme)
                report(f"periods {scheme}, split {split}", score(city, level, per, N_PERIODS[scheme]))

    say("\nShape transfer (tile x class, periods 3 split 13): the other city's shape, local level and depths only")
    per = period_of(np.arange(HOW), split=13)
    for city, other in (("mt", "kcm"), ("kcm", "mt")):
        own = score(city, "tile", per, 3)
        tr = score(city, "tile", per, 3, shape_from=other)
        report(f"{city} with its own city's shape", own)
        report(f"{city} with {other}'s shape", tr)
        d = (tr.lof2 - own.lof2).to_numpy()
        lo, hi = boot_ci(d, own.km.to_numpy())
        say(f"    lof^2 increase from the transfer {np.average(d, weights=own.km):+.5f} [{lo:+.5f}, {hi:+.5f}]")

    # Regional profiles for the record.
    rows = []
    for city in ("kcm", "mt"):
        keys, utile, cubes = city_cubes(city, "tile")
        S = cubes[0][0] + cubes[1][0]
        D = cubes[0][1] + cubes[1][1]
        shape, Rrel, r_free, _ = model.shape_fit(S, D, per, 3)
        for t in range(HOW):
            rows.append(dict(city=city, how=t, rel=Rrel[t], shape=shape[t], period=per[t]))
        say(f"\n{city} regional relative pace by hour (weekday Wed / Sat / Sun), free-flow ratio {r_free:.3f}:")
        for name, dow in (("Wed", 2), ("Sat", 5), ("Sun", 6)):
            say(f"  {name} " + " ".join(f"{Rrel[dow * 24 + h]:.2f}" for h in range(24)))
    pd.DataFrame(rows).to_csv(f"{OUT}/kcm/shape_profiles.csv", index=False)


if __name__ == "__main__":
    main()
