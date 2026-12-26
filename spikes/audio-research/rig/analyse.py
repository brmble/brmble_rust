"""Measure delay from a stereo recording (L = mic, R = far-end speaker).

Per-chirp delay, windowed speech delay, simple dropout statistics, and
optionally ViSQOL (speech mode 16 kHz) on ~8 s segments.
"""
import json
import sys

import numpy as np
import soundfile as sf
from scipy.signal import butter, chirp, correlate, hilbert, resample_poly, sosfiltfilt

path = sys.argv[1]
want_visqol = "--visqol" in sys.argv
x, sr = sf.read(path)
mic, spk = x[:, 0], x[:, 1]
n = int(0.04 * sr)
t = np.arange(n) / sr
tpl = chirp(t, 300, 0.04, 8000) * np.hanning(n)
cm = np.abs(hilbert(correlate(mic, tpl, "valid")))
cs = np.abs(hilbert(correlate(spk, tpl, "valid")))
thr = 0.6 * cm.max()
hits, i = [], 0
while i < len(cm):
    if cm[i] > thr:
        j = i + int(np.argmax(cm[i:i + n]))
        hits.append(j)
        i = j + sr
    else:
        i += 1
delays = []
for h in hits:
    w = cs[h:h + int(0.6 * sr)]
    if len(w) and w.max() > 0.05 * cm[h]:
        delays.append(1000 * int(np.argmax(w)) / sr)
res = {"file": path, "chirps_sent": len(hits), "chirps_found": len(delays)}
if delays:
    d = np.array(delays)
    res.update(delay_ms_median=round(float(np.median(d)), 1), delay_ms_min=round(d.min(), 1),
               delay_ms_max=round(d.max(), 1), delays=[round(v, 1) for v in d])
    lag = int(np.median(d) * sr / 1000)
    a, b = mic[: len(mic) - lag], spk[lag:]
    f = sr // 100
    k = min(len(a), len(b)) // f
    ea = 10 * np.log10(np.mean(a[: k * f].reshape(k, f) ** 2, 1) + 1e-10)
    eb = 10 * np.log10(np.mean(b[: k * f].reshape(k, f) ** 2, 1) + 1e-10)
    active = ea > ea.max() - 25
    res["active_10ms_frames"] = int(active.sum())
    res["dropout_frames"] = int((active & (eb < -75)).sum())
    res["gain_db_active"] = round(float(np.mean(eb[active] - ea[active])), 2)
if want_visqol and delays:
    from visqol import VisqolApi
    api = VisqolApi()
    api.create(mode="speech")
    scores = []
    for s, e in zip(hits[:-1], hits[1:]):
        s0, e0 = s + n + int(0.1 * sr), e - int(0.1 * sr)
        ref = resample_poly(mic[s0:e0], 1, 3)
        deg = resample_poly(spk[s0 + lag:e0 + lag], 1, 3)
        r = api.measure_from_arrays(ref, deg, 16000)
        scores.append(round(float(r.moslqo), 3))
    res["visqol_speech"] = scores
    res["visqol_mean"] = round(float(np.mean(scores)), 3)
print(json.dumps(res))
