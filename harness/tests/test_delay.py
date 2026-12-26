import numpy as np
import pytest
from synth import recording

from brmble_harness import analysis, delay, detect, opus
from brmble_harness.signals import SR


@pytest.fixture(scope="module")
def clean():
    x, clips = recording()
    return x, opus.roundtrip(x), clips


def shifted(y, ms):
    n = int(ms * SR / 1000)
    return np.concatenate([np.zeros(n), y[: len(y) - n]])


def test_codec_delay_is_the_known_lookahead(clean):
    x, y, _ = clean
    a = detect.prepare(x, y)
    clear = [d for _, d in a.chirps if d is not None]
    assert clear and clear == pytest.approx([6.5] * len(clear), abs=0.1)
    assert np.median([d for _, d, _ in a.sliding]) == pytest.approx(6.5, abs=0.1)
    assert a.jumps == []


@pytest.mark.parametrize("ms", [0, 3, 50, 200, 450])
def test_known_delay_is_measured(clean, ms):
    x, y, _ = clean
    x, y = (np.concatenate([v, np.zeros(SR // 2)]) for v in (x, y))  # room for the last chirp
    a = detect.prepare(x, shifted(y, ms))
    assert np.median(analysis._path_delays(a.segs)) == pytest.approx(6.5 + ms, abs=0.1)
    assert all(d is None or d == pytest.approx(6.5 + ms, abs=0.1) for _, d in a.chirps)


def test_lost_chirp_is_reported_as_lost(clean):
    x, _, _ = clean
    y = opus.roundtrip(x, 72000)  # keeps every chirp clear
    y[: SR // 2] = 0
    assert [d is None for _, d in delay.chirp_delays(x, y)] == [True, False, False]


@pytest.mark.parametrize("ms", [-10, 10, 20])
def test_jump_has_its_size_and_time(clean, ms):
    x, y, clips = clean
    k, n = int((clips[0][0] + 3) * SR), abs(ms) * SR // 1000
    z = np.concatenate([y[:k], np.zeros(n), y[k:-n]]) if ms > 0 else np.concatenate([y[:k], y[k + n :], np.zeros(n)])
    jumps = detect.prepare(x, z).jumps
    assert len(jumps) == 1
    assert jumps[0][1] == pytest.approx(ms, abs=0.5)
    assert jumps[0][0] == pytest.approx(k / SR, abs=0.25)


@pytest.mark.parametrize("ppm", [-200, 0, 50, 200])
def test_drift(clean, ppm):
    x, y, _ = clean
    n = np.arange(len(y))
    a = detect.prepare(x, np.interp(n * (1 - ppm * 1e-6), n, y))
    assert delay.drift_ppm(a.ref16, a.deg16, a.segs)[0] == pytest.approx(ppm, abs=15)


def test_drift_is_not_confused_by_a_jump(clean):
    x, y, clips = clean
    k = int((clips[1][0] + 2) * SR)
    a = detect.prepare(x, np.concatenate([y[:k], y[k + 480 :], np.zeros(480)]))
    assert abs(delay.drift_ppm(a.ref16, a.deg16, a.segs)[0]) < 15


def test_unrelated_audio_gives_no_delay():
    x, _ = recording(seed=1)
    noise = np.random.default_rng(0).normal(0, 0.01, len(x))
    a = detect.prepare(x, noise)
    assert all(d is None for _, d in a.chirps)
