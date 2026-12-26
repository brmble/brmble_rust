"""Inject known faults after the codec and see which detectors notice."""
import subprocess
import os

import numpy as np
import soundfile as sf
from scipy.signal import correlate, resample_poly
from speechmos import dnsmos, plcmos
from visqol import VisqolApi

SR = 48000
rng = np.random.default_rng(3)
api = VisqolApi()
api.create(mode="speech")
ids = ["100179", "10048", "101719", "101992", "103130", "103223"]
open("nolost.txt", "w").write("0\n" * 600)


def load(cid):
    x, _ = sf.read(f"dl/ref/X_CleanReference/{cid}.wav")
    x = np.clip(resample_poly(x, 3, 1), -1, 1)
    sf.write("f_in.wav", x, SR, subtype="PCM_16")
    subprocess.run([os.path.abspath("rs/target/release/plc.exe"), "f_in.wav", "nolost.txt", "f_o"], check=True, capture_output=True)
    y, _ = sf.read("f_o_mumble.wav")
    return x[: len(y)], y


def active(x):
    f = SR // 100
    e = np.mean(x[: len(x) // f * f].reshape(-1, f) ** 2, 1)
    return np.where(e > 0.1 * e.max())[0]


def f_none(y, x): return y.copy()
def f_drop10(y, x):
    z = y.copy(); k = rng.choice(active(x)) * 480; z[k:k + 480] = 0; return z
def f_drop10x5(y, x):
    z = y.copy()
    for k in rng.choice(active(x), 5) * 480: z[k:k + 480] = 0
    return z
def f_skip10(y, x):
    k = rng.choice(active(x)) * 480; return np.concatenate([y[:k], y[k + 480:], np.zeros(480)])
def f_delay20(y, x): return np.concatenate([np.zeros(960), y[:-960]])
def f_step20(y, x):
    k = len(y) // 2; return np.concatenate([y[:k], np.zeros(960), y[k:-960]])
def f_drift(y, x):
    t = np.arange(len(y)) * (1 + 200e-6); return np.interp(t, np.arange(len(y)), y)
def f_nearest(y, x):
    n = len(y) * 441 // 480; a = y[(np.arange(n) * 480 // 441)]
    return a[np.minimum(np.arange(len(y)) * 441 // 480, n - 1)]
def f_clip(y, x):
    return np.clip(y * 4, -1, 1) / 4 if np.abs(y).max() > 0.25 else np.clip(y, -0.3 * np.abs(y).max(), 0.3 * np.abs(y).max())
def f_gain6(y, x): return y * 0.5
def f_noise(y, x): return y + rng.normal(0, 10 ** (-50 / 20), len(y))


def lag(a, b, maxms=60):
    c = correlate(b, a, "full", method="fft"); m = len(a) - 1; w = maxms * SR // 1000
    return (np.argmax(np.abs(c[m - w:m + w])) - w) / SR * 1000


def detectors(x, y):
    d = {}
    ls, ts = [], []
    for s in range(0, len(x) - 2 * SR, SR // 2):
        a, b = x[s:s + 2 * SR], y[s:s + 2 * SR]
        if np.sqrt(np.mean(a ** 2)) > 0.01:
            ls.append(lag(a, b)); ts.append(s / SR)
    ls = np.array(ls)
    d["lag"] = np.median(ls)
    d["lagspan"] = ls.max() - ls.min()
    d["ppm"] = np.polyfit(ts, ls, 1)[0] * 1000
    f = SR // 200
    k = min(len(x), len(y)) // f
    L = int(round(d["lag"] * SR / 1000))
    yy = np.roll(y, -L)
    ex = 10 * np.log10(np.mean(x[:k * f].reshape(k, f) ** 2, 1) + 1e-12)
    ey = 10 * np.log10(np.mean(yy[:k * f].reshape(k, f) ** 2, 1) + 1e-12)
    d["drops5ms"] = int(((ex > ex.max() - 20) & (ey < ex - 30)).sum())
    pk = np.abs(y).max()
    r = np.abs(y) > 0.999 * pk
    d["cliprun"] = int((r[2:] & r[1:-1] & r[:-2]).sum())
    act = ex > ex.max() - 20
    d["gain"] = np.mean(ey[act] - ex[act])
    # Input has nothing above 8 kHz, so energy there is resampler or edge noise.
    S = np.abs(np.fft.rfft(y)) ** 2
    fr = np.fft.rfftfreq(len(y), 1 / SR)
    d["hf_db"] = 10 * np.log10(S[fr > 9000].sum() / S.sum() + 1e-12)
    d["floor"] = np.percentile(ey, 2)
    return d


rows = {}
for cid in ids:
    x, y = load(cid)
    x16 = resample_poly(x, 1, 3)
    for name, fn in list(globals().items()):
        if name.startswith("f_"):
            z = fn(y, x)
            z16 = np.clip(resample_poly(z, 1, 3), -1, 1)
            d = {"visqol": api.measure_from_arrays(x16, z16, 16000).moslqo, "plcmos": plcmos.run(z16, 16000)["plcmos"],
                 "dns_ovrl": dnsmos.run(z16, 16000)["ovrl_mos"]}
            d.update(detectors(x, z))
            rows.setdefault(name, []).append(d)
keys = list(rows["f_none"][0])
print("%-11s" % "fault", " ".join("%8s" % k for k in keys))
for n, r in rows.items():
    print("%-11s" % n[2:], " ".join("%8.2f" % np.mean([q[k] for q in r]) for k in keys))
