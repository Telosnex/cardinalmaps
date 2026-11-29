"""Print the Q3 tables from the q3_nowcast.py outputs, with 95% bootstrap intervals over eval days.

Usage:
    uv run --with numpy --with pyarrow --with scipy report_nowcast.py
"""

import json
import os

import numpy as np

from common import DATA

rng = np.random.default_rng(3)
NB = 300

fit = json.load(open(f"{DATA}/nowcast_fit.json"))
meta = json.load(open(f"{DATA}/nowcast_eval_meta.json"))
Z = np.load(f"{DATA}/nowcast_eval.npz")
S, HIST, R = Z["s"], Z["hist"], Z["R"]
days = Z["eval_days"]
models, modes, subsets = meta["models"], meta["modes"], meta["subsets"]
H = [f"{a}-{b} min" for a, b in meta["horizons"]]
G, P = meta["groups"], meta["periods"]
bins = np.linspace(0, 5, 1001)
idx = [np.arange(len(days))] + [rng.integers(0, len(days), len(days)) for _ in range(NB)]


def boot(f):
    v = np.array([f(days[i]) for i in idx])
    return v[0], np.nanpercentile(v[1:], 2.5, 0), np.nanpercentile(v[1:], 97.5, 0)


def fmt(v, lo, hi, pct=True):
    if pct:
        return f"{100 * v:.1f}% [{100 * lo:.1f}, {100 * hi:.1f}]"
    return f"{v:.3f} [{lo:.3f}, {hi:.3f}]"


def sums(mode, level, model, subset, h=None, g=None, p=None, S=S):
    x = S[modes.index(mode), level, models.index(model), subsets.index(subset)]
    x = x if h is None else x[h : h + 1]
    x = x[:, :] if g is None else x[:, g : g + 1]
    x = x[:, :, :] if p is None else x[:, :, p : p + 1]
    return x.sum((0, 1, 2))  # (days, 7)


def metric(name, x):
    n, n_ape, n_pos, ae, obs, err, rsq = x.T
    return {"mape": n_ape / n_pos, "wape": ae / obs, "bias": err / obs, "rmse": rsq / n}[name]


def median_ape(mode, level, model, subset, h):
    hst = HIST[modes.index(mode), level, models.index(model), subsets.index(subset), h]
    c = np.cumsum(hst)
    if c[-1] == 0:
        return np.nan
    return bins[min(np.searchsorted(c, c[-1] / 2), len(bins) - 1)]


print("# Fitted configurations (training weeks only)\n")
for m in modes:
    for name in models[1:]:
        fr = fit[m][name]
        if "gate" in fr["cfg"]:
            print(f"- {m} {name}: gate {fr['cfg']['gate']}; open on {100 * fr['gate_share']:.2f}% of training cells; "
                  f"extra train skill over P1x2 {100 * fr['gain_vs_P1x2']:.3f}%")
            continue
        co = np.array(fr["coef"])
        print(f"- {m} {name}: {fr['cfg']}; train skill {100 * fr['skill_train']:.2f}%; "
              f"coef by horizon (mean over groups): {np.round(co[..., 0].mean(1), 2).tolist()}"
              + (f"; second coef {np.round(co[..., 1].mean(1), 2).tolist()}" if co.shape[-1] > 1 else ""))
    print(f"  {m} P1 grid (skill by W, k, evidence): " + ", ".join(
        f"W{x['W']}/k{x['k']}/{x.get('ev') or 'u'}:{100 * x['skill']:.2f}" for x in fit[m]["P1_grid"]))
    print(f"  {m} P2 top 5: " + "; ".join(f"{x['cfg']} {100 * x['skill']:.2f}" for x in fit[m]["P2_top"][:5]))

for level, lname in enumerate(meta["levels"]):
    for mode in modes:
        print(f"\n# {lname}, {mode}: all held-out cells\n")
        print("| horizon | model | MAPE | median APE | WAPE | bias | rel. MSE skill vs P0 |")
        print("|---|---|---|---|---|---|---|")
        for h in range(3):
            for model in models:
                d = lambda dd, model=model: metric("mape", sums(mode, level, model, "all", h)[dd].sum(0))
                mape = boot(d)
                wape = boot(lambda dd, model=model: metric("wape", sums(mode, level, model, "all", h)[dd].sum(0)))
                bias = boot(lambda dd, model=model: metric("bias", sums(mode, level, model, "all", h)[dd].sum(0)))
                sk = boot(lambda dd, model=model: 1 - metric("rmse", sums(mode, level, model, "all", h)[dd].sum(0))
                          / metric("rmse", sums(mode, level, "P0", "all", h)[dd].sum(0)))
                print(f"| {H[h]} | {model} | {fmt(*mape)} | {100 * median_ape(mode, level, model, 'all', h):.1f}% | "
                      f"{fmt(*wape)} | {fmt(*bias)} | {fmt(*sk)} |")

# Abnormal situations: share of P0's absolute error removed
for level, lname in enumerate(meta["levels"]):
    for mode in modes:
        print(f"\n# {lname}, {mode}: abnormal cells (profile off by > 25%), share of P0 abs. error removed\n")
        print("| subset | horizon | share of cells' passages | " + " | ".join(models[1:]) + " |")
        print("|---|---|---|" + "---|" * (len(models) - 1))
        for sub in ["abnormal", "abnormal slow", "abnormal fast"]:
            for h in range(3):
                share = sums(mode, level, "P0", sub, h)[:, 0].sum() / sums(mode, level, "P0", "all", h)[:, 0].sum()
                cells = []
                for model in models[1:]:
                    r = boot(lambda dd, model=model: 1 - sums(mode, level, model, sub, h)[dd].sum(0)[3]
                             / sums(mode, level, "P0", sub, h)[dd].sum(0)[3])
                    cells.append(fmt(*r))
                print(f"| {sub} | {H[h]} | {100 * share:.1f}% | " + " | ".join(cells) + " |")

# By period and group: WAPE change vs P0 for the best model, stretch level and segment level
for level, lname in enumerate(meta["levels"]):
    for mode in modes:
        best = "P2"
        print(f"\n# {lname}, {mode}: {best} vs P0 rel. MSE skill and WAPE change, by period and group\n")
        print("| view | " + " | ".join(f"{h} skill | {h} dWAPE" for h in H) + " |")
        print("|---|" + "---|---|" * 3)
        views = [(f"period: {p}", None, i) for i, p in enumerate(P)] + [(f"group: {g}", i, None) for i, g in enumerate(G)]
        for name, g, p in views:
            cells = []
            for h in range(3):
                sk = boot(lambda dd: 1 - metric("rmse", sums(mode, level, best, "all", h, g, p)[dd].sum(0))
                          / metric("rmse", sums(mode, level, "P0", "all", h, g, p)[dd].sum(0)))
                dw = boot(lambda dd: metric("wape", sums(mode, level, best, "all", h, g, p)[dd].sum(0))
                          - metric("wape", sums(mode, level, "P0", "all", h, g, p)[dd].sum(0)))
                cells += [fmt(*sk), fmt(*dw)]
            print(f"| {name} | " + " | ".join(cells) + " |")

# Noise-free: share of the true anomaly energy removed (stretch level)
print("\n# Stretch level: share of the true (noise-free) anomaly energy removed\n")
print("Cells with target passages from both vehicle splits; (E[y^2]_P0 - E[(y-f)^2]_P) / E[yA yB].\n")
for mode in modes:
    print(f"\n## {mode}\n")
    print("| view | horizon | true anomaly rms | " + " | ".join(models[1:]) + " |")
    print("|---|---|---|" + "---|" * (len(models) - 1))
    mi = modes.index(mode)
    views = [("all", None, None)] + [(f"group: {g}", i, None) for i, g in enumerate(G)] + [(f"period: {p}", None, i) for i, p in enumerate(P)]
    for name, g, p in views:
        for h in range(3):
            def sel(k, dd):
                x = R[mi, k, h]
                x = x if g is None else x[g : g + 1]
                x = x if p is None else x[:, p : p + 1]
                return x[..., dd, :].sum((0, 1, 2))
            sig = sel(0, days)
            rms = np.sqrt(max(sig[2] / sig[0], 0))
            cells = []
            for k in range(1, len(models)):
                r = boot(lambda dd, k=k: (sel(0, dd)[1] - sel(k, dd)[1]) / sel(0, dd)[2])
                cells.append(fmt(*r))
            print(f"| {name} | {H[h]} | {100 * rms:.1f}% | " + " | ".join(cells) + " |")
            if g is not None or p is not None:
                break  # only the first horizon for sub-views

# Coverage
print("\n# Coverage: share of stretch-km-time (05:00-01:00, every 15 min) with live evidence (E >= 20 s)\n")
for mode in modes:
    keys = [k for k in Z.files if k.startswith(f"cover_{mode}_")]
    print(f"\n## {mode}\n")
    print("| window | view | all stretch-time | stretch-time with a bus in the next hour |")
    print("|---|---|---|---|")
    for k in sorted(keys, key=lambda x: (len(x), x)):
        c = Z[k]
        W = k.split("_", 2)[2]
        t = c.sum((0, 1))
        print(f"| {W} | all | {100 * t[0] / t[1]:.1f}% | {100 * t[2] / t[3]:.1f}% |")
        if W in ("30", "30_nb500"):
            for gi, gname in enumerate(G):
                t = c[gi].sum(0)
                print(f"| {W} | group: {gname} | {100 * t[0] / t[1]:.1f}% | {100 * t[2] / t[3]:.1f}% |")
            for pi, pname in enumerate(P):
                t = c[:, pi].sum(0)
                print(f"| {W} | period: {pname} | {100 * t[0] / t[1]:.1f}% | {100 * t[2] / t[3]:.1f}% |")

# Planted
if os.path.exists(f"{DATA}/nowcast_eval_planted.npz"):
    ZP = np.load(f"{DATA}/nowcast_eval_planted.npz")
    SP = ZP["s"]
    print("\n# Planted slowdowns (x1.5 for 60 min over 1.5 km + overlaps), realistic, stretch level, planted cells\n")
    print("| horizon | model | cells' passages | WAPE | bias | share of injected effect recovered |")
    print("|---|---|---|---|---|---|")
    for h in range(3):
        b0 = metric("bias", sums("realistic", 0, "P0", "planted", h, S=SP).sum(0))
        for model in models:
            x = sums("realistic", 0, model, "planted", h, S=SP).sum(0)
            print(f"| {H[h]} | {model} | {x[0]:.0f} | {100 * metric('wape', x):.1f}% | {100 * metric('bias', x):+.1f}% | "
                  f"{100 * (1 - metric('bias', x) / b0):.0f}% |")
