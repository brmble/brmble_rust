"""Compare loss strategies on real Teams traces. Paired per clip, bootstrap CI."""
import glob
import json
import os
import subprocess
import sys

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly
from speechmos import plcmos
from visqol import VisqolApi

N = int(sys.argv[1])
root = "dl/blind/blind/lossy_signals/"
refs = {os.path.basename(p).split(".")[0].replace("_clean", ""): p for p in glob.glob("dl/ref/**/*.wav", recursive=True)}
items = []
for t in glob.glob(root + "*_is_lost.txt"):
    cid = os.path.basename(t)[: -len("_is_lost.txt")]
    if cid not in refs:
        continue
    lost = np.array(open(t).read().split(), int)
    runs, k = [], 0
    for v in lost:
        k = k + 1 if v else 0
        runs.append(k)
    items.append((cid, t, lost.mean(), max(runs) * 20))
print("traces", len(items), "refs", len(refs))
q = lambda v: np.round(np.percentile(v, [5, 25, 50, 75, 95]), 3).tolist()
print("loss fraction pctl", q([i[2] for i in items]), "max burst ms pctl", q([i[3] for i in items]))
rng = np.random.default_rng(1)
strata = {"burst<=120": [i for i in items if i[3] <= 120], "120-320": [i for i in items if 120 < i[3] <= 320]}
api = VisqolApi()
api.create(mode="speech")
os.makedirs("plcout", exist_ok=True)
res = {}
for sname, pool in strata.items():
    pick = [pool[i] for i in rng.permutation(len(pool))[:N]]
    print(sname, "n", len(pick), "mean loss %.3f" % np.mean([p[2] for p in pick]))
    for cid, t, *_ in pick:
        x, sr = sf.read(refs[cid])
        assert sr == 16000
        sf.write("plcout/in.wav", np.clip(resample_poly(x, 3, 1), -1, 1), 48000, subtype="PCM_16")
        p = subprocess.run([os.environ.get("PLC_EXE") or os.path.abspath("rs/target/release/plc.exe"), "plcout/in.wav", t, "plcout/o"], capture_output=True, text=True, check=True)
        for f in glob.glob("plcout/o_*.wav"):
            name = os.path.basename(f)[2:-4]
            y, _ = sf.read(f)
            y = resample_poly(y, 1, 3)
            m = min(len(x), len(y))
            r = res.setdefault(sname, {}).setdefault(name, {"plcmos": [], "visqol": []})
            r["plcmos"].append(float(plcmos.run(np.clip(y[:m], -1, 1), 16000)["plcmos"]))
            r["visqol"].append(float(api.measure_from_arrays(x[:m], y[:m], 16000).moslqo))
    last = p.stdout
print(last)
json.dump(res, open("plcout/res.json", "w"))
for s, d in res.items():
    b = {m: np.array(d["mumble"][m]) for m in ("plcmos", "visqol")}
    for name, r in sorted(d.items()):
        row = []
        for m in ("plcmos", "visqol"):
            v = np.array(r[m])
            diff = v - b[m]
            bs = [np.mean(diff[rng.integers(0, len(diff), len(diff))]) for _ in range(4000)]
            row.append("%s %.2f (diff %+.2f [%+.2f,%+.2f])" % (m, v.mean(), diff.mean(), *np.percentile(bs, [2.5, 97.5])))
        print(f"{s:11} {name:18}", " | ".join(row))
