"""A-vs-A spread from repeated identical rig runs: compare_runs.py OUT_DIR

Runs belong together only if their configuration is identical. That is the content of
config.txt as written by repeat.sh, or else the folder name without its run number.
"""
import collections
import glob
import itertools
import json
import os
import re
import sys

import numpy as np

root = sys.argv[1]
runs = {}
groups = collections.defaultdict(list)
for p in sorted(glob.glob(root + "/*/result.json")):
    folder = os.path.dirname(p)
    name = os.path.basename(folder)
    try:
        runs[name] = json.loads(open(p).read().strip().splitlines()[-1])
    except Exception as e:
        print("bad", p, e)
        continue
    cfg = os.path.join(folder, "config.txt")
    if os.path.exists(cfg):
        key = open(cfg).read().strip()
    else:
        m = re.fullmatch(r"(.+)-\d+", name)
        key = m.group(1) if m else name
    groups[key].append(name)
failed = {k for k, r in runs.items() if not r.get("delays")}
for k, r in runs.items():
    if k in failed:
        # Nothing arrived. That is a result of the client, so it counts, and it has no dropouts or gain.
        print("%-8s FAILED OUTPUT, found %s/%s" % (k, r.get("chirps_found", 0), r.get("chirps_sent", "?")))
        continue
    d = np.array(r["delays"])
    print("%-8s median %6.1f min %6.1f max %6.1f found %d/%d visqol %.3f drop %s gain %s" % (
        k, r.get("delay_ms_median", -1), d.min(), d.max(), r["chirps_found"], r["chirps_sent"],
        r.get("visqol_mean", -1), r.get("dropout_frames"), r.get("gain_db_active")))
    print("         delays", r.get("delays"))
for key, names in sorted(groups.items()):
    ks = [k for k in names if k not in failed and "visqol_speech" in runs[k]]
    print("[%s] %d runs, %d of them without output, %d with a quality score" % (
        key, len(names), len(failed.intersection(names)), len(ks)))
    if len(ks) < 2:
        continue
    diffs = []
    for a, b in itertools.combinations(ks, 2):
        va, vb = np.array(runs[a]["visqol_speech"]), np.array(runs[b]["visqol_speech"])
        if len(va) == len(vb):
            diffs.append(va - vb)
    if diffs:
        allv = np.concatenate(diffs)
        print("  A-A per-segment ViSQOL diff: sd %.3f, max abs %.3f, run-mean diffs %s" % (
            allv.std(ddof=1), np.abs(allv).max(), np.round([d.mean() for d in diffs], 3).tolist()))
    meds = [runs[k]["delay_ms_median"] for k in ks]
    print("  medians", meds, "span", max(meds) - min(meds))
