"""Question 3: nowcast backtest of live anomaly factors over the historical profile.

Simulated real time. At each decision time t (every 15 minutes, 05:00 to 01:00 local) the
predictor sees only passages with exit_ts < t - LATENCY (LATENCY = 2 min: the next report after the
exit, plus feed delay). It predicts, for each stretch, the mean sampled car-relevant time
(`unflagged_s`) of passages *entering* the stretch in (t, t+15], (t+15, t+30], and (t+30, t+60].

Predictors (all multiply the LOWO historical profile P0, per target passage):

- P0: the profile alone (f = 1).
- P1: f = 1 + delta[h, grp] * (A - 1), A = (U + k) / (E + k), with U and E the observed and expected
  seconds of the corridor's passages (the stretch, plus the overlapping parts of other routes on
  shared edges) that exited in the last W minutes (W = 1500: since 03:00). k shrinks toward 1 by
  evidence; delta is the horizon decay. The evidence measure is a hyperparameter too: the sampled
  car-relevant time (`unflagged_s`, the target's own measure) or the interpolated crossing time
  (`crossing_s`, smoother but with dwell smeared in), each against its own LOWO profile.
- P2: as P1 with U and E also gathering lambda_up / lambda_dn times the evidence of same-route
  stretches (and their corridors) up to D km upstream / downstream.
- P3: A' = (U' + k g) / (E' + k), with g the network-wide ratio over the last W minutes;
  f = 1 + delta[h, grp] * (A' - g) + gamma[h, grp] * (g - 1).
  (P1+net is the same on top of P1 instead of P2.)
- P1x2+gate: P1x2, but where a fast window shows a strong slowdown (thresholds fitted), the fast
  factor A^gam[h] replaces it: a gated incident layer on top of a slow offset.
- P1x2: two corridor windows, a short one (15-60 min: now) and a long one (240 min or since 03:00:
  today's persistent offset), f = 1 + delta1 (A_short - 1) + delta2 (A_long - 1).

Fitting: W, k, lambda_up, lambda_dn, and D by grid search, delta / gamma by weighted least squares in
closed form, minimising sum E_t (min(U_t / E_t - 1, 4) - (f - 1))^2 (see `fit_target`) — on a
sample of cells from the training weeks (`TRAIN_WEEKS`) only. Evaluation on all cells of the held-out
weeks (`EVAL_WEEKS`), whose profiles are also leave-one-week-out.

Two modes: "realistic" (all vehicles as evidence and as targets) and "vehicle-disjoint" (evidence
from one vehicle half, targets from the other, both ways round) so a slow bus can't predict
itself — what is left is what would transfer to cars.

Usage:
    uv run --with duckdb --with numpy --with pyarrow --with scipy q3_nowcast.py fit
    uv run --with duckdb --with numpy --with pyarrow --with scipy q3_nowcast.py eval [--plant]
Writes OUT/nowcast_fit.json and OUT/nowcast_eval[_planted].npz / .json.
"""

import itertools
import json
import os
import sys
import time

import numpy as np
import scipy.sparse as sp

from common import DATA, EVAL_WEEKS, GROUPS, PERIODS, TRAIN_WEEKS, Data, cumulative, dense, period_of

LATENCY = 2  # minutes
TQ = np.arange(120, 1321, 15)  # decision times, minutes since 03:00
HORIZONS = [(0, 15), (15, 30), (30, 60)]
WS = [15, 30, 60, 120, 240, 1500]  # 1500: everything since 03:00
KS = [5, 10, 20, 40, 80, 160, 320, 640, 1280]
LAMS = [0.0, 0.1, 0.25, 0.5, 1.0]
DS = [500]
MIN_E_COVER = 20.0  # seconds of expected time that count as "live evidence exists"
TRAIN_SAMPLE = 0.05
MODES = ["realistic", "disjoint"]
rng = np.random.default_rng(11)
t0 = time.time()


def log(*a):
    print(f"[{time.time() - t0:6.0f}s]", *a, flush=True)


def neighbour_mats(D):
    """Same-shape neighbour matrices (stretch x stretch), upstream / downstream, center distance <= d,
    each composed with the overlap matrix so neighbours' corridors count too."""
    order = np.lexsort((D.mid_m, D.shape))
    sh = D.shape[order]
    starts = np.searchsorted(sh, np.arange(D.shape.max() + 2))
    rows, cols, dist = [], [], []
    for k in range(D.shape.max() + 1):
        idx = order[starts[k] : starts[k + 1]]
        m = D.mid_m[idx]
        for off in range(1, 40):
            if off >= len(idx):
                break
            dd = m[off:] - m[:-off]
            keep = dd <= max(DS)
            if not keep.any():
                break
            rows.append(idx[:-off][keep])  # s
            cols.append(idx[off:][keep])  # downstream neighbour
            dist.append(dd[keep])
    rows, cols, dist = map(np.concatenate, (rows, cols, dist))
    up, dn = {}, {}
    for d in DS:
        k = dist <= d
        ones = np.ones(k.sum())
        Mdn = sp.csr_matrix((ones, (rows[k], cols[k])), shape=(D.S, D.S))
        Mup = sp.csr_matrix((ones, (cols[k], rows[k])), shape=(D.S, D.S))
        dn[d] = (Mdn @ D.OV).tocsr()
        up[d] = (Mup @ D.OV).tocsr()
    return up, dn


def segments(D):
    """1 km segments: (shape, floor(mid_m / 1000)) -> dense id per stretch."""
    key = D.shape.astype(np.int64) * 10_000 + (D.mid_m // 1000).astype(np.int64)
    return np.unique(key, return_inverse=True)[1]


def day_cells(D, d, up, dn, plant=None):
    """Features and targets for every (stretch, decision time, horizon) with a target passage,
    for each mode. Returns {mode: dict of arrays}."""
    sl = D.day_slice(d)
    s = D.sid[sl]
    u = D.u[sl].astype(np.float64)
    if plant is not None:
        u = u * plant[sl]
    e = D.e[sl].astype(np.float64)
    cr = D.c[sl].astype(np.float64)
    if plant is not None:
        cr = cr * plant[sl]
    ecr = D.ec[sl].astype(np.float64)
    rep = D.reports[sl].astype(np.float64)
    h = D.half[sl]
    m_out = D.t_out[sl] // 60
    m_in = D.t_in[sl] // 60
    # targets enter in (t+a, t+b]: minute bins [t+a, t+b) of floor((t_in - 1) / 60)
    m_tg = (D.t_in[sl] - 1) // 60
    S = D.S
    dt = D.dtype(d)
    per = period_of(TQ, dt)
    out = {}
    combos = [("realistic", None, None), ("disjoint", 0, 1), ("disjoint", 1, 0)]
    for mode, ev_half, tg_half in combos:
        ev = np.ones(len(s), bool) if ev_half is None else h == ev_half
        tg = np.ones(len(s), bool) if tg_half is None else h == tg_half
        feats = {}
        # live evidence: the sampled time u (prefix "") or the interpolated crossing time
        # (prefix "c"), each against its own LOWO profile
        for pre, val, exp in (("", u, e), ("c", cr, ecr)):
            CU = cumulative(dense(S, s[ev], m_out[ev], val[ev]))
            CE = cumulative(dense(S, s[ev], m_out[ev], exp[ev]))
            for W in WS:
                a, b = TQ - LATENCY - W, TQ - LATENCY
                Uw = CU[:, b] - CU[:, np.clip(a, 0, None)]
                Ew = CE[:, b] - CE[:, np.clip(a, 0, None)]
                feats[f"{pre}U{W}"], feats[f"{pre}E{W}"] = D.OV @ Uw, D.OV @ Ew
                for dd in DS:
                    feats[f"{pre}Uup{W}_{dd}"], feats[f"{pre}Eup{W}_{dd}"] = up[dd] @ Uw, up[dd] @ Ew
                    feats[f"{pre}Udn{W}_{dd}"], feats[f"{pre}Edn{W}_{dd}"] = dn[dd] @ Uw, dn[dd] @ Ew
                if pre == "":
                    feats[f"gU{W}"] = np.broadcast_to(Uw.sum(0), Uw.shape)
                    feats[f"gE{W}"] = np.broadcast_to(Ew.sum(0), Ew.shape)
        del CU, CE
        CtU = cumulative(dense(S, s[tg], m_tg[tg], u[tg]))
        CtE = cumulative(dense(S, s[tg], m_tg[tg], e[tg]))
        CtN = cumulative(dense(S, s[tg], m_tg[tg], np.ones(tg.sum())))
        CtR = cumulative(dense(S, s[tg], m_tg[tg], rep[tg]))
        # a vehicle split of the targets (dense vehicle rank parity, independent of the hash
        # halves), so the true anomaly's size can be measured free of passage noise
        sp_ = tg & (D.veh[sl] % 2 == 0)
        CaU = cumulative(dense(S, s[sp_], m_tg[sp_], u[sp_]))
        CaE = cumulative(dense(S, s[sp_], m_tg[sp_], e[sp_]))
        CaN = cumulative(dense(S, s[sp_], m_tg[sp_], np.ones(sp_.sum())))
        for hi, (ha, hb) in enumerate(HORIZONS):
            a, b = np.clip(TQ + ha, 0, 1500), np.clip(TQ + hb, 0, 1500)
            n = CtN[:, b] - CtN[:, a]
            # cells whose profile expects under 2 s per passage (0.6% of passages: stretches
            # where buses almost never report outside a stop) carry no car-relevant signal
            keep = (n > 0.5) & ((CtE[:, b] - CtE[:, a]) > 2 * n)
            cell = {k: v[keep].astype(np.float32) for k, v in feats.items()}
            cell["Ut"] = (CtU[:, b] - CtU[:, a])[keep].astype(np.float32)
            cell["Et"] = (CtE[:, b] - CtE[:, a])[keep].astype(np.float32)
            cell["Rt"] = (CtR[:, b] - CtR[:, a])[keep].astype(np.float32)
            cell["n"] = n[keep].astype(np.float32)
            cell["UtA"] = (CaU[:, b] - CaU[:, a])[keep].astype(np.float32)
            cell["EtA"] = (CaE[:, b] - CaE[:, a])[keep].astype(np.float32)
            cell["nA"] = (CaN[:, b] - CaN[:, a])[keep].astype(np.float32)
            si, ti = np.nonzero(keep)
            cell["sid"] = si.astype(np.int32)
            cell["ti"] = ti.astype(np.int16)
            cell["h"] = np.full(len(si), hi, np.int8)
            cell["grp"] = D.grp[si].astype(np.int8)
            cell["per"] = per[ti].astype(np.int8)
            cell["day"] = np.full(len(si), d, np.int16)
            lst = out.setdefault(mode, [])
            lst.append(cell)
        # coverage: does live evidence exist, for all stretch-times and for stretch-times with
        # service in the next hour?
        if "cover" not in out:
            out["cover"] = {}
        nh = CtN[:, np.clip(TQ + 60, 0, 1500)] - CtN[:, TQ]
        cov = out["cover"].setdefault(mode, {})
        for W in WS:
            cov[W] = (feats[f"E{W}"] >= MIN_E_COVER, nh > 0.5)
            cov[f"{W}_nb500"] = (
                (feats[f"E{W}"] + feats[f"Eup{W}_500"] + feats[f"Edn{W}_500"]) >= MIN_E_COVER,
                nh > 0.5,
            )
        del CtU, CtE, CtN, CtR, CaU, CaE, CaN
    res = {}
    for mode in MODES:
        cells = out[mode]
        res[mode] = {k: np.concatenate([c[k] for c in cells]) for k in cells[0]}
    res["cover"] = out["cover"]
    res["per"] = per
    return res


# ---- models -----------------------------------------------------------------------------------


def raw_factor(c, cfg):
    """A (and g) for a config dict on cell arrays c."""
    W, k = cfg["W"], cfg["k"]
    p = cfg.get("ev", "")
    U = c[f"{p}U{W}"].astype(np.float64)
    E = c[f"{p}E{W}"].astype(np.float64)
    if cfg.get("lu", 0) > 0:
        U = U + cfg["lu"] * c[f"{p}Uup{W}_{cfg['D']}"]
        E = E + cfg["lu"] * c[f"{p}Eup{W}_{cfg['D']}"]
    if cfg.get("ld", 0) > 0:
        U = U + cfg["ld"] * c[f"{p}Udn{W}_{cfg['D']}"]
        E = E + cfg["ld"] * c[f"{p}Edn{W}_{cfg['D']}"]
    if cfg.get("net"):
        gw = cfg.get("gW", W)
        g = (c[f"gU{gw}"].astype(np.float64) + 1) / (c[f"gE{gw}"].astype(np.float64) + 1)
        return (U + k * g) / (E + k), g
    return (U + k) / (E + k), None


def fit_target(c):
    """Relative deviation y = U_t / E_t - 1 and its weight for fitting.

    Weighted by expected seconds E_t, i.e. squared error (U_t - f E_t)^2 / E_t: sampled time's
    variance grows with its mean, and weighting by passages instead lets stretches with a few
    seconds of expected time and the odd 20x passage dominate. y is capped at 4 (5x) for fitting
    only; evaluation is on the raw values."""
    return np.minimum(c["Ut"] / c["Et"] - 1, 4.0), c["Et"].astype(np.float64)


def regressors(c, cfg):
    A, g = raw_factor(c, cfg)
    X = [A - 1] if g is None else [A - g, g - 1]
    if "W2" in cfg:
        # a second, longer window on the same corridor: separates today's persistent offset
        # from what is happening now
        A2, _ = raw_factor(c, {"W": cfg["W2"], "k": cfg["k2"], "ev": cfg.get("ev", "")})
        X.append(A2 - 1)
    return X


def fit_coefs(c, cfg):
    """Per (horizon, group) least-squares coefficients; returns array (H, G, nreg) and loss."""
    X = regressors(c, cfg)
    y, w = fit_target(c)
    H, G = len(HORIZONS), len(GROUPS)
    coef = np.zeros((H, G, len(X)))
    loss = 0.0
    key = c["h"].astype(np.int64) * G + c["grp"]
    nk = H * G
    # sufficient statistics via bincount
    XtX = np.zeros((nk, len(X), len(X)))
    Xty = np.zeros((nk, len(X)))
    for i in range(len(X)):
        Xty[:, i] = np.bincount(key, w * X[i] * y, minlength=nk)
        for j in range(len(X)):
            XtX[:, i, j] = np.bincount(key, w * X[i] * X[j], minlength=nk)
    yy = np.bincount(key, w * y * y, minlength=nk)
    for kk in range(nk):
        A = XtX[kk] + 1e-9 * np.eye(len(X))
        b = np.linalg.solve(A, Xty[kk])
        coef[kk // G, kk % G] = b
        loss += yy[kk] - 2 * b @ Xty[kk] + b @ XtX[kk] @ b
    return coef, loss, yy.sum()


def gate_factor(c, g):
    """The fast incident factor A of a gate config and where the gate is open."""
    A = (c[f"U{g['Wf']}"].astype(np.float64) + g["kf"]) / (c[f"E{g['Wf']}"].astype(np.float64) + g["kf"])
    return A, (A >= g["thr"]) & (c[f"E{g['Wf']}"] >= g["ethr"])


def predict(c, cfg, coef):
    if cfg is None:
        return np.ones(len(c["n"]))
    if "gate" in cfg:
        f = predict(c, cfg["base"], coef)
        A, open_ = gate_factor(c, cfg["gate"])
        gam = np.array(cfg["gate"]["gam"])[c["h"]]
        f = np.where(open_, A**gam, f)
        return np.maximum(f, 0.2)
    X = regressors(c, cfg)
    co = coef[c["h"], c["grp"]]
    f = 1 + sum(co[:, i] * X[i] for i in range(len(X)))
    return np.maximum(f, 0.2)


def fit():
    D = Data()
    up, dn = neighbour_mats(D)
    train_days = [d for d in D.days if D.week(d) in TRAIN_WEEKS]
    train_days = train_days[: int(os.environ.get("NOWCAST_MAX_DAYS", len(train_days)))]
    log(f"training on {len(train_days)} days")
    cache = f"{DATA}/nowcast_train_sample.npz"
    if os.path.exists(cache):
        z = np.load(cache)
        samp = {m: [{k.split("/", 1)[1]: z[k] for k in z.files if k.startswith(m + "/")}] for m in MODES}
        log("loaded cached training sample")
    else:
        samp = {m: [] for m in MODES}
        for d in train_days:
            r = day_cells(D, d, up, dn)
            for m in MODES:
                c = r[m]
                keep = rng.random(len(c["n"])) < TRAIN_SAMPLE
                samp[m].append({k: v[keep] for k, v in c.items()})
            log(f"day {d} {D.days[d][0]}: {len(r['realistic']['n'])} realistic cells")
        np.savez(cache, **{f"{m}/{k}": np.concatenate([x[k] for x in samp[m]]) for m in MODES for k in samp[m][0]})
    result = {}
    for m in MODES:
        c = {k: np.concatenate([x[k] for x in samp[m]]) for k in samp[m][0]}
        log(f"{m}: {len(c['n'])} training cells")
        best = {}
        y, w = fit_target(c)
        base = float(np.sum(w * y * y))
        grid = []
        for W, k, ev in itertools.product(WS, KS, ["", "c"]):
            grid.append(("P1", {"W": W, "k": k, "ev": ev}))
            for lu, ld, Dd in itertools.product(LAMS, LAMS, DS):
                if lu == 0 and ld == 0:
                    continue
                grid.append(("P2", {"W": W, "k": k, "ev": ev, "lu": lu, "ld": ld, "D": Dd}))
        scores = []
        for name, cfg in grid:
            _, loss, _ = fit_coefs(c, cfg)
            scores.append((name, cfg, loss))
            if name not in best or loss < best[name][1]:
                best[name] = (cfg, loss)
        log(f"{m}: P1 best {best['P1']}, P2 best {best['P2']}, base {base:.1f}")
        # P3 on top of the best P2 (network factor over W' in WS)
        for gW in WS:
            cfg = dict(best["P2"][0], net=True, gW=gW)
            _, loss, _ = fit_coefs(c, cfg)
            if "P3" not in best or loss < best["P3"][1]:
                best["P3"] = (cfg, loss)
        # also P3 without spatial pooling, to see the network factor alone on P1
        for gW in WS:
            cfg = dict(best["P1"][0], net=True, gW=gW)
            _, loss, _ = fit_coefs(c, cfg)
            if "P1+net" not in best or loss < best["P1+net"][1]:
                best["P1+net"] = (cfg, loss)
        # two windows: a short one (what is happening now) and a long one (today's offset)
        for Ws, ks, Wl, kl in itertools.product([15, 30, 60], KS, [240, 1500], KS):
            cfg = {"W": Ws, "k": ks, "ev": best["P1"][0]["ev"], "W2": Wl, "k2": kl}
            _, loss, _ = fit_coefs(c, cfg)
            if "P1x2" not in best or loss < best["P1x2"][1]:
                best["P1x2"] = (cfg, loss)
        result[m] = {"base_loss": base}
        for name, (cfg, loss) in best.items():
            coef, _, _ = fit_coefs(c, cfg)
            result[m][name] = {"cfg": cfg, "loss": loss, "skill_train": 1 - loss / base, "coef": coef.tolist()}
            log(f"{m} {name}: {cfg} train skill {1 - loss / base:.4f}")
        # sensitivity: best loss by W and by k for P1 (to show the shape of the optimum)
        result[m]["P1_grid"] = [
            {"W": cfg["W"], "k": cfg["k"], "ev": cfg["ev"], "skill": 1 - loss / base}
            for name, cfg, loss in scores if name == "P1"
        ]
        result[m]["P2_top"] = sorted(
            [{"cfg": cfg, "skill": 1 - loss / base} for name, cfg, loss in scores if name == "P2"],
            key=lambda x: -x["skill"],
        )[:15]
    with open(f"{DATA}/nowcast_fit.json", "w") as f:
        json.dump(result, f, indent=1)


def fit_gate():
    """P1x2+gate: P1x2, except where a fast window (sampled time, W 15/30 min, light shrinkage)
    shows a strong slowdown (A >= thr with E >= ethr seconds of evidence); there f = A^gam[h].
    Thresholds and gam are fitted on the cached training sample, after `fit`."""
    with open(f"{DATA}/nowcast_fit.json") as f:
        result = json.load(f)
    z = np.load(f"{DATA}/nowcast_train_sample.npz")
    gams = np.linspace(0, 1, 11)
    for m in MODES:
        c = {k.split("/", 1)[1]: z[k] for k in z.files if k.startswith(m + "/")}
        base_cfg = result[m]["P1x2"]["cfg"]
        coef = np.array(result[m]["P1x2"]["coef"])
        fb = predict(c, base_cfg, coef)
        y, w = fit_target(c)
        lb = w * (y - (fb - 1)) ** 2
        best = None
        for Wf, kf, thr, ethr in itertools.product([15, 30], [10, 20, 40], [1.5, 2.0, 2.5, 3.0], [30, 60, 120]):
            g = {"Wf": Wf, "kf": kf, "thr": thr, "ethr": ethr}
            A, open_ = gate_factor(c, g)
            gain, gam_h = 0.0, []
            for h in range(len(HORIZONS)):
                sel = open_ & (c["h"] == h)
                base_l = lb[sel].sum()
                losses = [(w[sel] * (y[sel] - (A[sel] ** gm - 1)) ** 2).sum() for gm in gams]
                k = int(np.argmin(losses))
                gam_h.append(float(gams[k]))
                gain += base_l - min(losses[k], base_l)
            if best is None or gain > best[0]:
                best = (gain, dict(g, gam=gam_h), float(open_.mean()))
        gain, g, share = best
        result[m]["P1x2+gate"] = {"cfg": {"base": base_cfg, "gate": g}, "coef": coef.tolist(),
                                  "gate_share": share, "gain_vs_P1x2": gain / result[m]["base_loss"]}
        log(f"{m} gate: {g}, open on {100 * share:.2f}% of cells, extra train skill {100 * gain / result[m]['base_loss']:.3f}%")
    with open(f"{DATA}/nowcast_fit.json", "w") as f:
        json.dump(result, f, indent=1)


# ---- evaluation ---------------------------------------------------------------------------------

APE_BINS = np.linspace(0, 5, 1001)


def plant_effect(D, eval_days, factor, n_events, minutes, length_m):
    """Multipliers on u: n_events slowdowns of `factor` for `minutes` on `length_m` of one route
    (plus every stretch overlapping it), starting 06:00-20:00 local on random eval days.
    Returns (multiplier per passage, list of events, set of (day, sid, start, end) for scoring)."""
    mult = np.ones(len(D.sid), np.float32)
    events = []
    shapes = np.unique(D.shape)
    for _ in range(n_events):
        d = int(rng.choice(eval_days))
        sl = D.day_slice(d)
        # pick a passage at random to anchor the event on a served place and time
        while True:
            i = int(rng.integers(sl.start, sl.stop))
            if 180 * 60 <= D.t_in[i] <= 1020 * 60:  # 06:00 to 20:00
                break
        s0 = int(D.sid[i])
        start = int(D.t_in[i])
        on = (D.shape == D.shape[s0]) & (D.mid_m >= D.mid_m[s0]) & (D.mid_m <= D.mid_m[s0] + length_m)
        region = np.unique(D.OV[np.nonzero(on)[0]].indices)
        hit = np.isin(D.sid[sl], region) & (D.t_in[sl] >= start) & (D.t_in[sl] < start + minutes * 60)
        mult[sl][hit] = factor
        events.append({"day": d, "sid": s0, "start_s": start, "region": region.tolist(), "minutes": minutes})
    return mult, events


class Metrics:
    """Per-day sums for every (model, mode, level, horizon, group, period, subset)."""

    def __init__(self, models, ndays):
        self.models = models
        self.H, self.G, self.P = len(HORIZONS), len(GROUPS), len(PERIODS)
        self.subsets = ["all", "abnormal", "abnormal slow", "abnormal fast", "planted"]
        shape = (len(MODES), 2, len(models), len(self.subsets), self.H, self.G, self.P, ndays)
        # sums: n, n*ape (obs>0), n (obs>0), |err| sec, obs sec, signed err sec,
        # n*p0*relsq (squared relative error weighted by expected seconds, as in fitting)
        self.s = np.zeros(shape + (7,))
        self.hist = np.zeros((len(MODES), 2, len(models), len(self.subsets), self.H, len(APE_BINS) + 1))
        # noise-free reference on cells with target passages from both vehicle splits:
        # sums of w, w (y - f)^2, w yA yB
        self.R = np.zeros((len(MODES), len(models), self.H, self.G, self.P, ndays, 3))

    def add_true(self, mi, d, c, preds):
        nA = c["nA"]
        nB = c["n"] - nA
        EB = c["Et"] - c["EtA"]
        m = (nA > 0.5) & (nB > 0.5) & (c["EtA"] > 1) & (EB > 1)
        key = ((c["h"].astype(np.int64) * self.G + c["grp"]) * self.P + c["per"])[m]
        nk = self.H * self.G * self.P
        y = (c["Ut"] / c["Et"] - 1)[m]
        yA = (c["UtA"] / c["EtA"] - 1)[m]
        yB = ((c["Ut"] - c["UtA"]) / EB - 1)[m]
        w = c["Et"][m].astype(np.float64)  # expected seconds, as in fitting (tails dominate otherwise)
        for k, f in enumerate(preds):
            for ci, v in enumerate([w, w * (y - f[m]) ** 2, w * yA * yB]):
                self.R[mi, k, ..., d, ci] += np.bincount(key, v, minlength=nk).reshape(self.H, self.G, self.P)

    def add(self, mi, level, d, c, preds, subset_masks):
        key = (c["h"].astype(np.int64) * self.G + c["grp"]) * self.P + c["per"]
        nk = self.H * self.G * self.P
        obs, p0, n = c["obs"], c["p0"], c["w"]
        for k, f in enumerate(preds):
            pred = f * p0
            err = pred - obs
            pos = obs > 0
            ape = np.where(pos, np.abs(err) / np.where(pos, obs, 1), 0)
            relsq = (err / p0) ** 2
            for si, m in enumerate(subset_masks):
                if m is None:
                    continue
                kk = key[m]
                cols = [n[m], n[m] * ape[m], n[m] * pos[m], n[m] * np.abs(err[m]), n[m] * obs[m], n[m] * err[m], n[m] * p0[m] * relsq[m]]
                for ci, w in enumerate(cols):
                    self.s[mi, level, k, si, ..., d, ci] += np.bincount(kk, w, minlength=nk).reshape(self.H, self.G, self.P)
                b = np.searchsorted(APE_BINS, ape[m & pos])
                for hh in range(self.H):
                    hm = c["h"][m & pos] == hh
                    self.hist[mi, level, k, si, hh] += np.bincount(b[hm], (n[m & pos])[hm], minlength=len(APE_BINS) + 1)


def evaluate(plant=False):
    D = Data()
    up, dn = neighbour_mats(D)
    seg = segments(D)
    nseg = seg.max() + 1
    with open(f"{DATA}/nowcast_fit.json") as f:
        fitres = json.load(f)
    models = ["P0", "P1", "P2", "P1+net", "P3", "P1x2", "P1x2+gate"]
    eval_days = [d for d in D.days if D.week(d) in EVAL_WEEKS]
    eval_days = eval_days[: int(os.environ.get("NOWCAST_MAX_DAYS", len(eval_days)))]
    ndays = max(D.days) + 1
    M = Metrics(models, ndays)
    mult, events = (None, [])
    planted_cells = None
    if plant:
        mult, events = plant_effect(D, eval_days, factor=1.5, n_events=400, minutes=60, length_m=1500)
        ev_by_day = {}
        for ev in events:
            ev_by_day.setdefault(ev["day"], []).append(ev)
    cover = {m: {} for m in MODES}
    for d in eval_days:
        r = day_cells(D, d, up, dn, plant=mult)
        for mi, mode in enumerate(MODES):
            c = r[mode]
            preds = [np.ones(len(c["n"]))]
            for name in models[1:]:
                fr = fitres[mode][name]
                preds.append(predict(c, fr["cfg"], np.array(fr["coef"])))
            if not plant:
                M.add_true(mi, d, c, preds)
            # stretch level
            cs = dict(c, obs=c["Ut"] / c["n"], p0=c["Et"] / c["n"], w=c["n"])
            dev = cs["obs"] / cs["p0"] - 1
            ab = (np.abs(dev) > 0.25) & (c["Rt"] >= 4)
            pm = None
            if plant:
                pm = np.zeros(len(c["n"]), bool)
                for ev in ev_by_day.get(d, []):
                    t_start = TQ[c["ti"]] * 60 + np.array([a for a, _ in HORIZONS])[c["h"]] * 60
                    t_end = TQ[c["ti"]] * 60 + np.array([b for _, b in HORIZONS])[c["h"]] * 60
                    inside = (t_start >= ev["start_s"]) & (t_end <= ev["start_s"] + ev["minutes"] * 60)
                    pm |= inside & np.isin(c["sid"], ev["region"])
            M.add(mi, 0, d, cs, preds, [None if plant else np.ones(len(c["n"]), bool), None if plant else ab,
                                         None if plant else ab & (dev > 0), None if plant else ab & (dev < 0), pm])
            if not plant:
                # 1 km segment level: per (segment, decision time, horizon), sum of stretch means
                sk = (seg[c["sid"]].astype(np.int64) * len(TQ) + c["ti"]) * len(HORIZONS) + c["h"]
                uk, inv = np.unique(sk, return_inverse=True)
                agg = lambda w: np.bincount(inv, w, minlength=len(uk))
                obs_s = agg(cs["obs"])
                p0_s = agg(cs["p0"])
                n_s = agg(c["n"])
                r_s = agg(c["Rt"])
                first = np.zeros(len(uk), np.int64)
                first[inv] = np.arange(len(inv))
                cg = {"obs": obs_s, "p0": p0_s, "w": n_s, "h": c["h"][first], "grp": c["grp"][first], "per": c["per"][first]}
                pg = [agg(f * cs["p0"]) / p0_s for f in preds]
                devs = obs_s / p0_s - 1
                abs_ = (np.abs(devs) > 0.25) & (r_s >= 8)
                M.add(mi, 1, d, cg, pg, [np.ones(len(uk), bool), abs_, abs_ & (devs > 0), abs_ & (devs < 0), None])
        for mode in MODES:
            for W, (ev, served) in r["cover"][mode].items():
                cc = cover[mode].setdefault(str(W), np.zeros((len(GROUPS), len(PERIODS), 4)))
                per = r["per"]
                for g in range(len(GROUPS)):
                    gm = D.grp == g
                    L = D.length[gm][:, None]
                    for p in range(len(PERIODS)):
                        pmk = per == p
                        cc[g, p, 0] += (L * ev[gm][:, pmk]).sum()
                        cc[g, p, 1] += (L * np.ones_like(ev[gm][:, pmk])).sum()
                        cc[g, p, 2] += (L * (ev[gm][:, pmk] & served[gm][:, pmk])).sum()
                        cc[g, p, 3] += (L * served[gm][:, pmk]).sum()
        log(f"eval day {d} {D.days[d][0]}")
    tag = "_planted" if plant else ""
    np.savez_compressed(
        f"{DATA}/nowcast_eval{tag}.npz",
        s=M.s, hist=M.hist, R=M.R, eval_days=np.array(eval_days),
        **{f"cover_{m}_{W}": v for m in MODES for W, v in cover[m].items()},
    )
    with open(f"{DATA}/nowcast_eval{tag}_meta.json", "w") as f:
        json.dump({"models": models, "modes": MODES, "subsets": M.subsets, "horizons": HORIZONS, "groups": GROUPS,
                   "periods": PERIODS, "levels": ["stretch", "1 km segment"],
                   "cols": ["n", "n_ape", "n_pos", "abs_err_s", "obs_s", "err_s", "e_relsq"],
                   "events": [{k: v for k, v in e.items() if k != "region"} | {"region_n": len(e["region"])} for e in events]},
                  f, indent=1)


if __name__ == "__main__":
    cmd = sys.argv[1]
    if cmd == "fit":
        fit()
        fit_gate()
    elif cmd == "fitgate":
        fit_gate()
    elif cmd == "eval":
        evaluate(plant="--plant" in sys.argv)
