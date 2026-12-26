"""Is PLCMOS / ViSQOL level-sensitive? Score the same decoded clips at several gains."""
import glob
import sys

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly
from speechmos import plcmos
from visqol import VisqolApi

root = sys.argv[1]
api = VisqolApi()
api.create(mode="speech")
ids = sorted(glob.glob(root + "/dl/ref/X_CleanReference/*.wav"))[:12]
gains = [-12, -6, -3, -1.5, 0, 1.5, 3, 6]
res = {g: [] for g in gains}
vis = {g: [] for g in gains}
for p in ids:
    x, sr = sf.read(p)
    assert sr == 16000
    for g in gains:
        y = np.clip(x * 10 ** (g / 20), -1, 1)
        res[g].append(plcmos.run(y, 16000)["plcmos"])
        vis[g].append(api.measure_from_arrays(x, y, 16000).moslqo)
b = np.array(res[0])
vb = np.array(vis[0])
print("peak of clips (dBFS):", np.round([20 * np.log10(np.abs(sf.read(p)[0]).max()) for p in ids], 1))
for g in gains:
    d = np.array(res[g]) - b
    v = np.array(vis[g]) - vb
    print("gain %+5.1f dB  plcmos diff %+.3f (sd %.3f, min %+.3f, max %+.3f)   visqol diff %+.3f" % (
        g, d.mean(), d.std(ddof=1), d.min(), d.max(), v.mean()))
