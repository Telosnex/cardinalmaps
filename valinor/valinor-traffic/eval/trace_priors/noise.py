"""How noisy is one session's row, and how much of that is the bus?

For every arterial session row (session, cell, class, default-speed bin, hour) in tiles with a
lot of data, compare its pace ratio with the hour-of-week mean of its tile and class over all
sessions, r = (s / d) / y(tile, class, hour). Binned by the row's kilometres, the variance
of r - 1 is fitted as omega^2 + sigma^2 / km: sigma^2 is the per-kilometre noise that makes
pooling constants in km depend on the data source, omega^2 the part that more kilometres in
one session don't average out (the session's own day and conditions, and the district's
difference from its tile).

Against the tile and class mean, and against the mean of the row's own district, class,
signal flag, and default-speed bin (which takes out most of the composition: short rows are on
slow downtown segments). Rows under 0.2 km are left out (partial segments at cell edges).
Done three ways on the same rows:
- `run`: the experiment's running seconds (unflagged less stop seconds, row clamped);
- `run unclamped`: the same before the row clamp;
- `crossing - stop`: crossing seconds less stop seconds, which includes dwell but has no
  dwell-attribution sampling noise; if it is much quieter per km than `run unclamped`, the
  sampling of `STOPPED_AT` reports, a bus artefact, dominates sigma^2.

Writes `<OUT>/kcm/noise.txt`.

Usage: noise.py
"""
import duckdb
import numpy as np

from common import OUT, Tee

say = Tee(f"{OUT}/kcm/noise.txt")
c = duckdb.connect()
c.sql("set threads=16")
rows = f"'{OUT}/kcm/session_rows.parquet'"
c.sql(f"""create table r as select * from {rows}
  where class_code in (2, 3, 4) and not lane
    and tile in (select tile from {rows} where class_code in (2, 3, 4) and not lane
                 group by tile having sum(metres) > 1e8)""")
say("tiles:", [t[0] for t in c.sql("select distinct tile from r order by 1").fetchall()])
variants = [("run", "run_s_clamped"), ("run unclamped", "run_s"), ("crossing - stop", "crossing_s - stop_s")]
for (name, expr), ref in [(v, ref) for ref in ("tile, class_code", "cell, class_code, signalled, dbin") for v in variants]:
    c.sql(f"""create or replace table t as
      with y as (select {ref}, how, sum({expr}) / sum(default_s) y from r group by all)
      select r.metres / 1000 km, ({expr}) / r.default_s / y.y - 1 e from r join y using ({ref}, how) where y.y > 0""")
    name = f"{name}, against the mean of ({ref}, hour)"
    b = c.sql("""select floor(log2(km) * 2) / 2 b, count(*) n, avg(km) km, avg(e) mean_e, var_samp(e) v
                 from t where km >= 0.2 group by 1 having count(*) > 1000 order by 1""").fetchnumpy()
    X = np.c_[np.ones(len(b["km"])), 1 / b["km"]]
    w = b["n"].astype(float)
    coef = np.linalg.lstsq(X * np.sqrt(w)[:, None], b["v"] * np.sqrt(w), rcond=None)[0]
    say(f"\n{name}: var(r - 1) by row km;  fit omega^2 = {coef[0]:.4f} (omega {np.sqrt(max(coef[0], 0)):.3f}), "
        f"sigma^2 = {coef[1]:.4f} per km (one km's relative sd {np.sqrt(max(coef[1], 0)):.3f})")
    for i in range(len(b["km"])):
        say(f"  km {b['km'][i]:7.2f}  rows {b['n'][i]:>8}  mean {b['mean_e'][i]:+.3f}  var {b['v'][i]:.4f}  "
            f"fit {coef[0] + coef[1] / b['km'][i]:.4f}")
