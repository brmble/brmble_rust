"""Build a test input: speech file(s) repeated with 40 ms chirps in the gaps, 48 kHz mono s16."""
import sys

import numpy as np
import soundfile as sf
from scipy.signal import chirp, resample_poly

out, secs, *files = sys.argv[1:]
sr = 48000
parts = []
for f in files:
    x, r = sf.read(f)
    if x.ndim > 1:
        x = x[:, 0]
    if r != sr:
        x = resample_poly(x, sr, r)
    parts.append(0.1 * x / np.sqrt(np.mean(x ** 2)))
n = int(0.04 * sr)
t = np.arange(n) / sr
c = 0.5 * chirp(t, 300, 0.04, 8000) * np.hanning(n)
y, i = [], 0
while sum(map(len, y)) < float(secs) * sr:
    y += [np.zeros(sr // 5), c, np.zeros(sr // 5), parts[i % len(parts)]]
    i += 1
y = np.concatenate(y)
sf.write(out, np.clip(y, -0.99, 0.99), sr, subtype="PCM_16")
print(len(y) / sr, "s")
