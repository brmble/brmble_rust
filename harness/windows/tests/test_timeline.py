"""Two devices with their own clocks, packet sizes and late time stamps must land on one time line."""

import dataclasses

import numpy as np
import pytest
import soundfile as sf

from m1win import analysis
from m1win.session import chirp_train, invalid_reasons
from m1win.streams import Line
from m1win.timeline import RATE, Block, ClockError, FirstSample, align, place


def recorded(signal, start, ppm=0.0, frames=480, jitter=0.0, first=0.0, seed=1):
    """Blocks as a device with its own clock would deliver them. `signal(t)` is what happens at time t."""
    rng, blocks, rate = np.random.default_rng(seed), [], RATE * (1 + ppm / 1e6)
    for index in range(0, 8 * RATE, frames):
        moment = start + index / rate
        samples = signal(moment + np.arange(frames) / rate).astype(np.float32)
        late = jitter * rng.random() * (rng.random() < 0.1)
        blocks.append(Block(moment + first + late, samples, 1000 + index))
    return blocks


def heard(delay):
    chirps = chirp_train(5, np.random.default_rng(3))
    grid = np.arange(len(chirps)) / RATE
    return lambda t: np.interp(t - 1000.2 - delay, grid, chirps, left=0, right=0)


@pytest.mark.parametrize("delay_ms", [0.0, 7.3, 52.1])
def test_delay_is_exact_across_two_device_clocks(tmp_path, delay_ms):
    left = recorded(heard(0), 1000.0, ppm=120, jitter=0.001)
    right = recorded(heard(delay_ms / 1000), 1000.0137, ppm=-80, frames=441, jitter=0.001, seed=2)
    stereo, facts = align(left, right)
    sf.write(tmp_path / "rec.wav", stereo, RATE, subtype="PCM_16")
    result = analysis.analyse(tmp_path / "rec.wav", quality=False)
    assert result["chirps_found"] == 5
    assert result["delay_ms_median"] == pytest.approx(delay_ms, abs=0.1)
    assert facts["drift_ppm"] == pytest.approx([120, -80], abs=5)
    assert facts["gaps"] == [0, 0]


def test_missing_audio_is_a_gap_and_does_not_shift_what_follows():
    blocks = recorded(heard(0), 1000.0)
    whole = place(blocks)
    del blocks[300]  # one lost packet of 10 ms must not disappear into the clock rate
    broken = place(blocks)
    assert broken.gaps == 1
    assert broken.rate == pytest.approx(whole.rate, abs=0.01)
    assert np.array_equal(broken.samples[-RATE:], whole.samples[-RATE:])
    assert len(broken.samples) == len(whole.samples)


def test_a_loss_that_the_device_does_not_count_is_refused():
    """The times jump by 10 ms, but the device position does not. Nobody knows then what is right."""
    blocks = recorded(heard(0), 1000.0)
    half = [dataclasses.replace(block, time=block.time + 0.01) for block in blocks[400:]]
    with pytest.raises(ClockError, match="ms off"):
        place(blocks[:400] + half)


def test_a_late_or_unreliable_time_stamp_is_not_missing_audio():
    blocks = recorded(heard(0), 1000.0)
    whole = place(blocks)
    for index in range(50, 750, 60):
        blocks[index] = dataclasses.replace(blocks[index], time=blocks[index].time + 0.045)
    for index in (100, 500):
        blocks[index] = dataclasses.replace(blocks[index], time=5000.0, bad_time=True)
    late = place(blocks)
    assert late.gaps == 0
    assert np.array_equal(late.samples, whole.samples)
    assert late.start == pytest.approx(whole.start, abs=1e-5)


def test_a_device_that_reports_a_glitch_counts_as_a_gap():
    blocks = recorded(heard(0), 1000.0)
    blocks[200] = dataclasses.replace(blocks[200], discontinuity=True)
    assert place(blocks).gaps == 1


def test_an_absurd_position_does_not_allocate_hours_of_silence():
    blocks = recorded(heard(0), 1000.0)
    blocks[-1] = dataclasses.replace(blocks[-1], position=10**12)
    with pytest.raises(ClockError, match="ahead"):
        place(blocks)


def test_unusable_clock_is_refused():
    with pytest.raises(ClockError, match="blocks"):
        place([])
    fast = recorded(heard(0), 1000.0, ppm=2000)
    with pytest.raises(ClockError, match="Hz"):
        place(fast)


def test_a_played_sample_gets_the_time_at_which_the_device_played_it():
    """The device starts 0.3 s late and its clock is read every 20 ms, while 0.5 s is already queued."""
    line = Line("not opened")
    line._written = [np.arange(5 * RATE, dtype=np.float32)]
    for step in range(200):
        moment = 500.0 + 0.02 * step
        line._clock.append((moment, max(0.0, (moment - 500.3) * RATE)))
    blocks = line.blocks(shift=-0.05)
    assert len(blocks) > 300
    for block in blocks[:: len(blocks) // 5]:
        assert block.time == pytest.approx(500.3 + float(block.samples[0]) / RATE - 0.05, abs=1e-5)


def run(**changes):
    windows = {"feed_starved": 0, "cpu": {"system_share": 0.1}}
    result = {"clock": {"gaps": [0, 0]}, "chirps_sent": 9, "chirps_found": 9, "delay_ms_median": 60.0}
    return result | changes | {"windows": windows | changes.get("windows", {})}


def test_only_causes_outside_the_client_make_a_run_invalid():
    assert invalid_reasons(run(), 9) == []
    assert invalid_reasons(run(delay_ms_median=900.0, dropout_frames=500, chirps_found=2), 9) == []
    assert invalid_reasons(run(clock={"gaps": [0, 1]}), 9)
    assert invalid_reasons(run(chirps_sent=8), 9)
    assert invalid_reasons(run(windows={"cpu": {"system_share": 0.8}}), 9)
    assert invalid_reasons(run(windows={"feed_starved": 1}), 9)


@pytest.mark.parametrize("stamp_of_end", [False, True])
def test_the_stamp_of_a_packet_is_that_of_its_first_sample_or_its_end(stamp_of_end):
    # The least and the most that was measured on a real microphone, and a thread that is late.
    first_sample = FirstSample()
    for index, late in enumerate([0.000036, 0.000742, 0.009, 0.025, 0.0003]):
        truth = 1000 + 0.01 * index
        stamp = truth + 0.01 * stamp_of_end
        assert first_sample(stamp, truth + 0.01 + late, 0.01) == pytest.approx(truth, abs=1e-9)
    assert first_sample.of_end == stamp_of_end


def test_a_packet_never_holds_sound_from_after_its_arrival():
    first_sample = FirstSample()
    # A thread that is late from the start cannot know it yet. The error is then at most one packet.
    assert first_sample(1000.01, 1000.016, 0.01) == pytest.approx(1000.006)
    assert first_sample(1000.02, 1000.0203, 0.01) == pytest.approx(1000.01)
