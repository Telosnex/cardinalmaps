"""Print the Q1 / Q2 tables from OUT/signal.json (written by q12_signal.py).

Usage:
    uv run --with numpy report_signal.py
"""

import json

from common import DATA

with open(f"{DATA}/signal.json") as f:
    R = json.load(f)
lags = ["same window"] + [f"lag {x} min" for x in R["lags_min"]]  # lag = gap from now-window end to later-window start


def ci(v, lo, hi, i):
    return f"{v[i]:+.3f} [{lo[i]:+.3f},{hi[i]:+.3f}]"


def table(sec, names, title, views=None, rel=True):
    print(f"\n## {title}\n")
    views = views or list(sec)
    head = "| view | " + " | ".join(names) + " |"
    print(head)
    print("|" + "---|" * (len(names) + 1))
    for v in views:
        x = sec[v]
        cells = [f"{x['corr'][i]:.3f} ({x['cov_rel'][i]:.2f}) n={x['n'][i] / 1e3:.0f}k" for i in range(len(names))]
        print(f"| {v} | " + " | ".join(cells) + " |")
    print("\n(correlation; in parentheses covariance relative to the same-window reference = estimated signal autocorrelation)")
    print("95% bootstrap intervals over days:")
    for v in views[:1]:
        x = sec[v]
        for i, n in enumerate(names):
            print(f"  {v} {n}: corr {ci(x['corr'], x['corr_lo'], x['corr_hi'], i)}  cov_rel {ci(x['cov_rel'], x['cov_rel_lo'], x['cov_rel_hi'], i)}")


table(R["q1"], lags, "Q1 corridor residual persistence (vehicle halves disjoint)")
table(R["q1_net_removed"], lags, "Q1 with the network-wide window factor removed")
table(R["q2"], R["q2_pairs"], "Q2 simultaneous residual correlation, own stretch vs other stretch (all views)")
table(R["q2_lagged"], R["q2_pairs"], "Q2 lagged: neighbour now (exits t-15..t) vs stretch next (entries t..t+15)", views=["all"] + [f"grp:{g}" for g in R["groups"]] + [f"period:{p}" for p in R["periods"]])
dec_names = ["signal (A vs B)", "network window", "network day", "repeatable slot"]
table(R["decomposition"], dec_names, "Decomposition: share of same-window signal covariance")
# compact Q2 for the 'all' view with CIs
print("\n## Q2 compact (all)\n")
x = R["q2"]["all"]
for i, n in enumerate(R["q2_pairs"]):
    print(f"| {n} | {ci(x['corr'], x['corr_lo'], x['corr_hi'], i)} | {ci(x['cov_rel'], x['cov_rel_lo'], x['cov_rel_hi'], i)} | {x['n'][i] / 1e3:.0f}k |")
