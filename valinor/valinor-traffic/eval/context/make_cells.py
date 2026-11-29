"""The study's KCM cells (eval/propagation/prep_region.py's kcm/cells.parquet) in the schema of
`ratios`' stretch_ratios.parquet, so `valinor-traffic fit-context --stretches` fits on exactly the
rows the study's ladder.py did: all routes, and per route fold f the training rows without fold f.

The response survives the round trip: bus_kph = length_m * 3.6 / y, and the fit reads
seconds = length_m * 3.6 / bus_kph (relative error ~1e-16). Bus-lane rows are kept and marked;
fit-context drops them, as the study's training masks did.

Writes $CTX/cells/{all,fold0..fold4}.parquet.
"""
import os

import numpy as np
import pyarrow as pa
import pyarrow.parquet as pq

PROP = "/mnt/maps/cardinal/gtfsrt-traffic/kcm/propagation"
EVAL = "/mnt/maps/cardinal/gtfsrt-traffic/kcm/eval-bus"
CTX = os.environ.get("CTX", "/mnt/maps/cardinal/gtfsrt-traffic/kcm/context")
DAY = np.array(["weekday", "saturday", "sunday"])

os.makedirs(f"{CTX}/cells", exist_ok=True)
u = pq.read_table(f"{PROP}/kcm/units.parquet", columns=["unit", "fold", "length_m", "bus_lane"]).to_pandas()
st = pq.read_table(f"{EVAL}/stretches.parquet").to_pandas().set_index("stretch_id")
assert (u["unit"].to_numpy() == np.arange(len(u))).all()
st = st.loc[u["unit"].to_numpy()]
assert np.allclose(st["length_m"].to_numpy(), u["length_m"].to_numpy())
ce = pq.read_table(f"{PROP}/kcm/cells.parquet").to_pandas()
uid = ce["unit"].to_numpy().astype(np.int64)
L = u["length_m"].to_numpy()[uid]
base = {
    "shape_id": pa.array(st["shape_id"].to_numpy()[uid].astype(str), pa.string()),
    "stretch": pa.array(st["stretch"].to_numpy()[uid], pa.uint32()),
    "first_seq": pa.array(st["first_seq"].to_numpy()[uid], pa.uint32()),
    "last_seq": pa.array(st["last_seq"].to_numpy()[uid], pa.uint32()),
    "road_class": pa.array(st["road_class"].to_numpy()[uid].astype(str), pa.string()),
    "length_m": pa.array(L, pa.float64()),
    "bus_lane": pa.array(u["bus_lane"].to_numpy()[uid].astype(bool), pa.bool_()),
    "day_type": pa.array(DAY[ce["day_type"].to_numpy()], pa.string()),
    "hour": pa.array(ce["hour"].to_numpy(), pa.uint8()),
    "passages": pa.array(ce["n"].to_numpy(), pa.uint32()),
    "bus_kph": pa.array(L * 3.6 / ce["y"].to_numpy(), pa.float64()),
    "unit": pa.array(uid, pa.int64()),
}
t = pa.table(base)
fold = u["fold"].to_numpy()[uid]
pq.write_table(t, f"{CTX}/cells/all.parquet", compression="zstd")
for f in range(5):
    pq.write_table(t.filter(pa.array(fold != f)), f"{CTX}/cells/fold{f}.parquet", compression="zstd")
print(f"{len(t)} cells on {len(np.unique(uid))} stretches; folds: {[int((fold != f).sum()) for f in range(5)]} training rows")
