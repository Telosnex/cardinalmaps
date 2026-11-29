"""Question 4: do classes move together within an area?

Per area (tile, and district) and class, the level and three depths are fitted with no
shrinkage on the regional shape of the class group, separately on even and odd calendar
weeks, and expressed as deviations from the region's value for the class: log(L / L_region)
and D - D_region. Across areas, for each pair of arterial classes (Primary, Secondary,
Tertiary), the correlation of their deviations is reported raw and disattenuated for the
noise in each, with the split halves:

    r_true ~ mean(corr(X_A, Y_B), corr(X_B, Y_A)) / sqrt(corr(X_A, X_B) corr(Y_A, Y_B)),

where the denominators are each class's own between-half reliability (reported too). Also the
slope of one class's deviation on the mean of the other two (out of half: A on B), which is
what pooling depth through a tile-and-group parent would use.

Motorway: buses aren't a car proxy there, so the motorway signal is the car-speed model's
output (`motorway_cells.parquet`, usable cells only): pace ratio = default speed / model
speed per segment and hour, weekday rows repeated over Monday to Friday. It has no halves
(it is already a fit over all 75 days), so only the arterial side is disattenuated.

95% bootstrap over areas. Writes `<OUT>/kcm/classes.txt`.

Usage: classes.py
"""
import duckdb
import numpy as np

import model
from common import ARTERIALS, CLASSES, HOW, MOTORWAY_CELLS, OUT, Tee, arterial_rows, cube, load_rows, period_of

say = Tee(f"{OUT}/kcm/classes.txt")
per = period_of(np.arange(HOW), split=13)
P, C = 3, len(ARTERIALS)
MIN_KM = 1000.0  # per class and half
PARAMS = ["level", "depth AM", "depth PM", "depth weekend"]

R = load_rows("kcm")
m = arterial_rows(R)
cls = np.searchsorted(ARTERIALS, R["class_code"][m])
how = R["how"][m].astype(np.int64)
s, d, km = R["run_s_clamped"][m], R["default_s"][m], R["metres"][m] / 1000
week = R["week"][m]
tile_all, cell_all = R["tile"][m], R["cell"][m]
del R

# Regional shape and region values per class (all data).
Sall, Dall, Kall = cube(cls, how, s, d, km, C)
tiles = np.unique(tile_all)
Su, Du, _ = cube(np.searchsorted(tiles, tile_all) * C + cls, how, s, d, km, len(tiles) * C)
shape = model.shape_fit(Su, Du, per, P)[0]
L_reg, D_reg, _, _ = model.fit(Sall, Dall, Kall, shape, per, P, np.ones(C), np.zeros((C, P)), 0.0, 0.0)
say("region: level " + ", ".join(f"{CLASSES[ARTERIALS[k]]} {L_reg[k]:.3f}" for k in range(C))
    + "; depths (AM, PM, weekend) " + "; ".join(f"{CLASSES[ARTERIALS[k]]} " + ", ".join(f"{x:.3f}" for x in D_reg[k]) for k in range(C)))


def area_params(area):
    """[halves, areas, classes, 4] deviations, and [areas, classes] ok mask."""
    areas = np.unique(area)
    ai = np.searchsorted(areas, area)
    out = np.full((2, len(areas), C, 4), np.nan)
    ok = np.ones((len(areas), C), bool)
    for h in (0, 1):
        sel = (week % 2) == h
        S, D, K = cube(ai[sel] * C + cls[sel], how[sel], s[sel], d[sel], km[sel], len(areas) * C)
        L, Dp, _, nD = model.fit(S, D, K, shape, per, P, np.ones(len(areas) * C), np.zeros((len(areas) * C, P)), 0.0, 0.0)
        L, Dp, K = L.reshape(len(areas), C), Dp.reshape(len(areas), C, P), K.sum(1).reshape(len(areas), C)
        ok &= K >= MIN_KM
        out[h, :, :, 0] = np.log(L / L_reg)
        out[h, :, :, 1:] = Dp - D_reg
    return areas, out, ok


def corr(x, y):
    x, y = x - x.mean(), y - y.mean()
    return (x * y).sum() / np.sqrt((x * x).sum() * (y * y).sum())


def dis_corr(X, Y):
    """X, Y [2, n] halves -> raw (pooled halves), reliabilities, disattenuated."""
    raw = corr(X.mean(0), Y.mean(0))
    rx, ry = corr(X[0], X[1]), corr(Y[0], Y[1])
    cross = (corr(X[0], Y[1]) + corr(X[1], Y[0])) / 2
    dis = cross / np.sqrt(max(rx, 1e-6) * max(ry, 1e-6)) if rx > 0 and ry > 0 else np.nan
    return raw, rx, ry, dis


def boot(fn, n, draws=1000):
    rng = np.random.default_rng(0)
    vals = []
    for _ in range(draws):
        i = rng.integers(0, n, n)
        vals.append(fn(i))
    return np.nanpercentile(np.array(vals, float), [2.5, 97.5], axis=0)


for level, area in (("tile", tile_all), ("district", cell_all)):
    areas, X, ok = area_params(area)
    say(f"\n{level}s: arterial class pairs (deviation from the region's class value; areas with >= {MIN_KM:g} km of both in each half)")
    say(f"  {'pair':<22} {'param':<14} {'areas':>5} {'raw r':>6} {'rel x':>6} {'rel y':>6} {'true r':>7} [95%]")
    for a_, b_ in ((0, 1), (0, 2), (1, 2)):
        both = ok[:, a_] & ok[:, b_]
        n = both.sum()
        if n < 4:
            continue
        for p in range(4):
            Xa, Xb = X[:, both, a_, p], X[:, both, b_, p]
            raw, rx, ry, dis = dis_corr(Xa, Xb)
            lo, hi = boot(lambda i: dis_corr(Xa[:, i], Xb[:, i])[3], n)
            say(f"  {CLASSES[ARTERIALS[a_]] + '-' + CLASSES[ARTERIALS[b_]]:<22} {PARAMS[p]:<14} {n:>5} {raw:6.2f} {rx:6.2f} "
                f"{ry:6.2f} {dis:7.2f} [{lo:.2f}, {hi:.2f}]")
    say(f"  slope of a class's deviation (half A) on the mean of the other two arterial classes (half B):")
    for k in range(C):
        others = [j for j in range(C) if j != k]
        sel = ok[:, k] & ok[:, others].all(1)
        if sel.sum() < 4:
            continue
        for p in range(4):
            yv = X[:, sel, k, p]
            xv = X[:, sel][:, :, others, p].mean(-1)
            sl = lambda i: np.mean([np.polyfit(xv[1 - h][i], yv[h][i], 1)[0] for h in (0, 1)])
            v = sl(np.arange(sel.sum()))
            lo, hi = boot(sl, sel.sum())
            say(f"    {CLASSES[ARTERIALS[k]]:<10} {PARAMS[p]:<14} areas {sel.sum():>3}  slope {v:+.2f} [{lo:+.2f}, {hi:+.2f}]")

    # Motorway against the arterial group mean of the area.
    c = duckdb.connect()
    seg = f"'{OUT}/kcm/segments.parquet'"
    col = "tile" if level == "tile" else "cell"
    mw = c.sql(f"""select g.{col} area, case m.day_type when 'weekday' then 0 when 'saturday' then 5 else 6 end dt,
          m.hour, m.length_m / (m.kph / 3.6) s, m.length_m / (m.f_kph / 3.6) d, m.length_m / 1000 km
        from '{MOTORWAY_CELLS}' m join {seg} g using (segment_id) where m.usable and m.kph > 0""").fetchnumpy()
    dows = [np.arange(5) if x == 0 else np.array([x]) for x in mw["dt"]]
    rep = np.array([len(x) for x in dows])
    mh = np.concatenate(dows) * 24 + np.repeat(mw["hour"].astype(np.int64), rep)
    marea = np.repeat(mw["area"], rep)
    keep = np.isin(marea, areas)
    ma = np.searchsorted(areas, marea[keep])
    Sm, Dm, Km = cube(ma, mh[keep], np.repeat(mw["s"], rep)[keep], np.repeat(mw["d"], rep)[keep],
                      np.repeat(mw["km"], rep)[keep], len(areas))
    mshape = model.shape_fit(Sm[Km.sum(1) > 0], Dm[Km.sum(1) > 0], per, P)[0]
    Lm, Dpm, _, _ = model.fit(Sm, Dm, Km, mshape, per, P, np.ones(len(areas)), np.zeros((len(areas), P)), 0.0, 0.0)
    has = Dm.sum(1) > 0
    Lr, Dr, _, _ = model.fit(Sm[has].sum(0), Dm[has].sum(0), Km[has].sum(0), mshape, per, P, np.float64(1), np.zeros(P), 0.0, 0.0)
    Mdev = np.c_[np.log(Lm / Lr), Dpm - Dr]
    art_ok = ok.any(1)
    sel = has & art_ok & (Km.sum(1) >= 24 * 7 * 0.5)  # some motorway length in the area
    say(f"\n  motorway (car-speed model; regional depths AM {Dr[0]:.3f}, PM {Dr[1]:.3f}, weekend {Dr[2]:.3f}) "
        f"against the arterial km-weighted mean, {sel.sum()} {level}s:")
    if sel.sum() >= 4:
        for p in range(4):
            # arterial group mean deviation per half (classes with ok data)
            w = ok[sel].astype(float)
            Xg = np.nansum(np.where(ok[sel][None], X[:, sel][..., p], 0) * w[None], -1) / w.sum(-1)[None]
            mv = Mdev[sel, p]
            rel = corr(Xg[0], Xg[1])
            f = lambda i: (corr(Xg[0][i], mv[i]) + corr(Xg[1][i], mv[i])) / 2 / np.sqrt(max(corr(Xg[0][i], Xg[1][i]), 1e-6))
            v = f(np.arange(sel.sum()))
            lo, hi = boot(f, sel.sum())
            say(f"    {PARAMS[p]:<14} raw r {corr(Xg.mean(0), mv):+.2f}  arterial reliability {rel:.2f}  "
                f"disattenuated {v:+.2f} [{lo:+.2f}, {hi:+.2f}]")
