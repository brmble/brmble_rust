"""A-vs-A spread from repeated identical rig runs: compare_runs.py OUT_DIR"""
import glob
import itertools
import json
import sys

import numpy as np

root = sys.argv[1]
runs = {}
for p in sorted(glob.glob(root + "/*/result.json")):
    try:
        runs[p.replace("\\", "/").split("/")[-2]] = json.loads(open(p).read().strip().splitlines()[-1])
    except Exception as e:
        print("bad", p, e)
for k, r in runs.items():
    d = np.array(r.get("delays", []))
    print("%-8s median %6.1f min %6.1f max %6.1f found %d/%d visqol %.3f drop %s gain %s" % (
        k, r.get("delay_ms_median", -1), d.min(), d.max(), r["chirps_found"], r["chirps_sent"],
        r.get("visqol_mean", -1), r.get("dropout_frames"), r.get("gain_db_active")))
    print("         delays", r.get("delays"))
for prefix in ("tuned", "def"):
    ks = [k for k in runs if k.startswith(prefix) and "visqol_speech" in runs[k]]
    if len(ks) < 2:
        continue
    diffs = []
    for a, b in itertools.combinations(ks, 2):
        va, vb = np.array(runs[a]["visqol_speech"]), np.array(runs[b]["visqol_speech"])
        if len(va) == len(vb):
            diffs.append(va - vb)
    if diffs:
        allv = np.concatenate(diffs)
        print(prefix, "A-A per-segment ViSQOL diff: sd %.3f, max abs %.3f, run-mean diffs %s" % (
            allv.std(ddof=1), np.abs(allv).max(), np.round([d.mean() for d in diffs], 3).tolist()))
    meds = [runs[k]["delay_ms_median"] for k in ks]
    print(prefix, "medians", meds, "span", max(meds) - min(meds))
