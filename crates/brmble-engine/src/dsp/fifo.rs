//! Decoded samples of one talker on their way to the output, and every operation that changes how
//! fast they are used up.

use super::resample::{HALF, Kernel, TAPS};

/// Shortest and longest piece that [`Fifo::cut`] and [`Fifo::repeat`] take out or put in: 2 and
/// 12 ms, a pitch of 500 to 83 Hz. Lower voices still match at 12 ms, only less often.
pub(crate) const MIN_PERIOD: usize = 96;
pub(crate) const MAX_PERIOD: usize = 576;
/// Length of a cross-fade: 5 ms.
pub(crate) const FADE: usize = 240;
/// Samples before the playhead that stay available, to repeat them.
const HISTORY: usize = MAX_PERIOD + HALF;
/// Room before the history, so that a repeat only has to move the part before it.
const FRONT: usize = HISTORY + MAX_PERIOD;
/// Quieter than this (-50 dBFS), two pieces need not look alike to be joined.
const QUIET: f32 = 0.003;
/// Silence is quiet in each step of this length: 1 ms. In a longer one the start of a "t" or a click of the
/// tongue would be lost in the average.
const STEP: usize = 48;

/// How well two pieces must match, from -1 to 1.
const ALIKE: f32 = 0.7;

/// What [`Fifo::cut`] may take out.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Cut {
    /// Only silence.
    Silence,
    /// Also a pitch period, if two places match well enough.
    Period,
    /// Also the piece that matches best.
    Any,
}

pub(crate) struct Fifo {
    samples: Box<[f32]>,
    /// The playhead lies `fraction` (0 to 1) after the sample at `read`.
    read: usize,
    fraction: f64,
    end: usize,
}

impl Fifo {
    /// Room for `capacity` samples that were not played yet.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            samples: vec![0.0; FRONT + capacity + 4 * TAPS].into(),
            read: FRONT,
            fraction: 0.0,
            end: FRONT,
        }
    }

    /// Forgets everything and starts with silence for the filter to look ahead at. The next sample
    /// that is pushed is then the first that the filter misses.
    pub(crate) fn restart(&mut self) {
        self.samples[..FRONT + HALF].fill(0.0);
        self.read = FRONT;
        self.fraction = 0.0;
        self.end = FRONT + HALF;
    }

    /// Samples that later calls of [`read`](Self::read) can use before a new one is needed. Negative
    /// is impossible after [`restart`](Self::restart).
    pub(crate) fn ahead(&self) -> usize {
        (self.end - self.read).saturating_sub(HALF)
    }

    /// How many samples have to be ahead for `count` samples of output at `speed`.
    pub(crate) fn needs(&self, count: usize, speed: f64) -> usize {
        // `read` adds up its steps, so it can end one sample further than this when it rounds the
        // other way at a whole sample. There the filter gives that last sample no weight.
        let last = self.fraction + count.saturating_sub(1) as f64 * speed;
        last as usize + 1
    }

    pub(crate) fn lacks(&self, count: usize, speed: f64) -> bool {
        self.ahead() < self.needs(count, speed)
    }

    /// Room at the end for `count` samples. The caller writes all of them.
    pub(crate) fn push(&mut self, count: usize) -> &mut [f32] {
        if self.end + count > self.samples.len() {
            self.rewind();
        }
        // Only reachable if a caller pushes without reading. Better a jump than a panic.
        if self.end + count > self.samples.len() {
            self.end = self.samples.len() - count;
        }
        let start = self.end;
        self.end += count;
        &mut self.samples[start..start + count]
    }

    /// The last samples that were pushed, at most `count`, without those that were played.
    pub(crate) fn tail(&mut self, count: usize) -> &mut [f32] {
        let start = self.end.saturating_sub(count).max(self.read);
        &mut self.samples[start..self.end]
    }

    /// Takes the last `count` samples back.
    pub(crate) fn unpush(&mut self, count: usize) {
        self.end = self.end.saturating_sub(count).max(self.read + HALF);
    }

    /// The last sample that was pushed.
    pub(crate) fn last(&self) -> f32 {
        self.samples[self.end - 1]
    }

    /// Fills `out` and moves the playhead `speed` samples for each sample of output.
    pub(crate) fn read(&mut self, out: &mut [f32], speed: f64, kernel: &Kernel) {
        debug_assert!(!self.lacks(out.len().max(1), speed));
        if speed == 1.0 && self.fraction == 0.0 {
            let from = &self.samples[self.read..][..out.len()];
            out.copy_from_slice(from);
            self.read += out.len();
            return;
        }
        for out in out {
            let first = self.read + 1 - HALF;
            let around = self.samples[first..].first_chunk::<TAPS>();
            *out = around.map_or(0.0, |around| kernel.at(around, self.fraction));
            self.fraction += speed;
            let whole = self.fraction as usize;
            self.read = (self.read + whole).min(self.end);
            self.fraction -= whole as f64;
        }
    }

    /// Samples ahead that [`cut`](Self::cut) needs to take out up to `most` samples.
    pub(crate) fn cut_needs(most: usize) -> usize {
        most.min(MAX_PERIOD) + FADE
    }

    /// Samples ahead that [`is_quiet`](Self::is_quiet) needs.
    pub(crate) fn quiet_needs() -> usize {
        FADE
    }

    /// Samples ahead that [`repeat`](Self::repeat) needs.
    pub(crate) fn repeat_needs() -> usize {
        FADE
    }

    /// Takes out silence or one pitch period of at most `most` samples, just after the playhead. Returns
    /// how many samples went, or 0 if there is nothing that `what` allows.
    pub(crate) fn cut(&mut self, most: usize, what: Cut) -> usize {
        let most = most.min(MAX_PERIOD).min(self.ahead().saturating_sub(FADE));
        if most < MIN_PERIOD {
            return 0;
        }
        let from = self.read + HALF;
        let quiet = quiet_start(&self.samples[from..from + most + FADE], QUIET * QUIET);
        if quiet < FADE && what == Cut::Silence {
            return 0;
        }
        let after = |from: usize, period: usize| from + period;
        let Some(period) = self.best(from, most, what == Cut::Any, quiet, after) else {
            return 0;
        };
        let fade = FADE.min(period);
        for n in 0..fade {
            let weight = rise(n, fade);
            let (old, new) = (self.samples[from + n], self.samples[from + period + n]);
            self.samples[from + period + n] = old + (new - old) * weight;
        }
        let first = from - HISTORY;
        self.samples.copy_within(first..from, first + period);
        self.read += period;
        period
    }

    /// Plays the last pitch period again, just after the playhead. Returns how many samples that
    /// adds, at most `most`, or 0 as in [`cut`](Self::cut).
    pub(crate) fn repeat(&mut self, most: usize, force: bool) -> usize {
        if self.ahead() < FADE {
            return 0;
        }
        if self.read < FRONT {
            self.rewind();
        }
        let from = self.read + HALF;
        let most = most.min(MAX_PERIOD);
        let backwards = self.samples[from - most..from + FADE].rchunks(STEP);
        let quiet = quiet_samples(backwards, QUIET * QUIET);
        let before = |from: usize, period: usize| from - period;
        let Some(period) = self.best(from, most, force, quiet, before) else {
            return 0;
        };
        // Everything before `from` moves to the front. The last period of it stays behind as well,
        // and becomes the repetition once its start is faded in.
        let first = from - HISTORY;
        self.samples.copy_within(first..from, first - period);
        self.read -= period;
        let fade = FADE.min(period);
        for n in 0..fade {
            let weight = rise(n, fade);
            let (old, new) = (self.samples[from + n], self.samples[from - period + n]);
            self.samples[from - period + n] = old + (new - old) * weight;
        }
        period
    }

    /// Whether the next 5 ms are there and close to silence.
    pub(crate) fn is_quiet(&self) -> bool {
        let from = self.read + HALF;
        self.ahead() >= FADE && quiet_start(&self.samples[from..from + FADE], QUIET * QUIET) == FADE
    }

    /// `quiet` is how far it is quiet from the far end of the cross-fade at `from` towards the other place.
    fn best(
        &self,
        from: usize,
        most: usize,
        force: bool,
        quiet: usize,
        other: impl Fn(usize, usize) -> usize,
    ) -> Option<usize> {
        // In silence any length will do, but not beyond it: a sound in the middle would go too, or come twice.
        if quiet >= FADE {
            let period = (quiet - FADE).min(most);
            return (period >= MIN_PERIOD).then_some(period);
        }
        best_period(&self.samples, from, most, force, other)
    }

    /// Moves everything to the front of the memory.
    fn rewind(&mut self) {
        let first = self.read.saturating_sub(HISTORY);
        let target = FRONT - (self.read - first);
        self.samples.copy_within(first..self.end, target);
        self.end = self.end - self.read + FRONT;
        self.read = FRONT;
    }
}

/// How many samples at the start of this piece have a power below `limit`, looked at in steps of 1 ms.
pub(crate) fn quiet_start(piece: &[f32], limit: f32) -> usize {
    quiet_samples(piece.chunks(STEP), limit)
}

fn quiet_samples<'a>(steps: impl Iterator<Item = &'a [f32]>, limit: f32) -> usize {
    steps
        .take_while(|step| power(step) < limit * step.len() as f32)
        .map(<[f32]>::len)
        .sum()
}

/// The period up to `most` for which the audio at `from` looks most like that at `other`. Looks at
/// 5 ms ([`FADE`]) from both places.
pub(crate) fn best_period(
    samples: &[f32],
    from: usize,
    most: usize,
    force: bool,
    other: impl Fn(usize, usize) -> usize,
) -> Option<usize> {
    if most < MIN_PERIOD {
        return None;
    }
    let piece = &samples[from..from + FADE];
    let likeness = |period: usize, step: usize| {
        let start = other(from, period);
        let that = &samples[start..start + FADE];
        let (mut both, mut this_power, mut that_power) = (0.0, 0.0, 0.0);
        for (a, b) in piece.iter().zip(that).step_by(step) {
            both += a * b;
            this_power += a * a;
            that_power += b * b;
        }
        both / (this_power * that_power).sqrt().max(1e-9)
    };
    let better = |a: (usize, f32), b: (usize, f32)| if b.1 > a.1 { b } else { a };
    // Every fourth sample is enough to find the place: pitch lies far below 6 kHz.
    let rough = (MIN_PERIOD..=most)
        .step_by(4)
        .map(|period| (period, likeness(period, 4)))
        .fold((0, f32::MIN), better);
    let near = rough.0.saturating_sub(3).max(MIN_PERIOD)..=(rough.0 + 3).min(most);
    let (period, likeness) = near
        .map(|period| (period, likeness(period, 1)))
        .fold((0, f32::MIN), better);
    (force || likeness > ALIKE).then_some(period)
}

/// Weight of the new signal in a cross-fade: from almost 0 to almost 1.
pub(crate) fn rise(n: usize, length: usize) -> f32 {
    let turn = std::f32::consts::PI * (n as f32 + 0.5) / length as f32;
    0.5 - 0.5 * turn.cos()
}

pub(crate) fn power(samples: &[f32]) -> f32 {
    samples.iter().map(|s| s * s).sum()
}

#[cfg(test)]
mod tests {
    use std::f32::consts::TAU;

    use super::*;

    /// A voice of 125 Hz: a period of 384 samples.
    fn voice(n: usize) -> f32 {
        let turn = TAU * n as f32 / 384.0;
        0.2 * (turn.sin() + 0.5 * (2.0 * turn).sin() + 0.3 * (5.0 * turn).cos())
    }

    fn filled(count: usize, signal: impl Fn(usize) -> f32) -> Fifo {
        let mut fifo = Fifo::new(8192);
        fifo.restart();
        for (n, sample) in fifo.push(count).iter_mut().enumerate() {
            *sample = signal(n);
        }
        fifo
    }

    fn corner(signal: &[f32]) -> f32 {
        let corners = signal.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs());
        corners.fold(0.0, f32::max)
    }

    #[test]
    fn at_normal_speed_every_sample_comes_out_unchanged() {
        let kernel = Kernel::new();
        let mut fifo = filled(1000, voice);
        let mut out = [0.0; 900];
        assert!(!fifo.lacks(900, 1.0));
        fifo.read(&mut out, 1.0, &kernel);
        for (n, sample) in out.iter().enumerate().skip(HALF) {
            assert_eq!(*sample, voice(n - HALF));
        }
        assert_eq!(fifo.ahead(), 100);
        assert!(!fifo.lacks(100, 1.0));
        assert!(fifo.lacks(101, 1.0));
    }

    #[test]
    fn cutting_and_repeating_keep_the_wave_whole() {
        let kernel = Kernel::new();
        let limit = 1.2 * corner(&(0..2000).map(voice).collect::<Vec<_>>());
        for repeat in [false, true] {
            let mut fifo = filled(4000, voice);
            let mut out = vec![0.0; 1000];
            fifo.read(&mut out, 1.0, &kernel);
            let before = fifo.ahead();
            let period = if repeat {
                fifo.repeat(MAX_PERIOD, false)
            } else {
                fifo.cut(MAX_PERIOD, Cut::Period)
            };
            assert!(period.abs_diff(384) <= 1, "{period}");
            let change = fifo.ahead() as i64 - before as i64;
            assert_eq!(change.unsigned_abs() as usize, period);
            assert_eq!(change > 0, repeat);
            let mut rest = vec![0.0; 1500];
            fifo.read(&mut rest, 1.0, &kernel);
            out.extend(rest);
            assert!(corner(&out[100..]) < limit, "repeat {repeat}");
        }
    }

    #[test]
    fn audio_that_does_not_match_is_left_alone_unless_forced() {
        // A sweep looks like no other part of itself.
        let sweep = |n: usize| (0.000_2 * (n * n) as f32).sin();
        let mut fifo = filled(4000, sweep);
        assert_eq!(fifo.cut(MAX_PERIOD, Cut::Period), 0);
        assert!(fifo.cut(MAX_PERIOD, Cut::Any) >= MIN_PERIOD);
        assert_eq!(fifo.cut(MIN_PERIOD - 1, Cut::Any), 0);
    }

    /// A "t" or a click of the tongue between two silences. It may not go with the silence around it, and it may
    /// not come twice.
    #[test]
    fn a_short_sound_in_a_silence_is_heard_once() {
        let mut seed = 1_u32;
        let mut noise = |level: f32| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            level * ((seed >> 8) as f32 / 8_388_608.0 - 1.0)
        };
        let kernel = Kernel::new();
        // From far before the piece to far after it.
        const AHEAD: usize = 2000;
        for (length, room) in [96, 192, 384]
            .into_iter()
            .flat_map(|length| [0.0, 0.002].map(|room| (length, room)))
        {
            let (mut shortened, mut lengthened) = (0, 0);
            for place in (1000 - 700..1000 + MAX_PERIOD + FADE + 50).step_by(12) {
                let sound: Vec<f32> = (0..AHEAD + 1000)
                    .map(|n| {
                        noise(if (place..place + length).contains(&n) {
                            0.05
                        } else {
                            room
                        })
                    })
                    .collect();
                // Without the noise of the room.
                let loud = |sound: &[f32]| -> f32 {
                    let loud = sound.iter().filter(|s| s.abs() > 0.004);
                    loud.map(|s| s * s).sum()
                };
                for repeat in [false, true] {
                    let mut fifo = filled(sound.len(), |n| sound[n]);
                    let mut out = vec![0.0; sound.len() + MAX_PERIOD];
                    let (first, rest) = out.split_at_mut(1000);
                    fifo.read(first, 1.0, &kernel);
                    let changed = if repeat {
                        fifo.repeat(MAX_PERIOD, false)
                    } else {
                        fifo.cut(MAX_PERIOD, Cut::Period)
                    };
                    let left = fifo.ahead();
                    fifo.read(&mut rest[..left], 1.0, &kernel);
                    let heard = loud(&out) / loud(&sound);
                    let what =
                        format!("{length} at {place}, room {room}, repeat {repeat}: {changed}");
                    assert!((0.98..1.02).contains(&heard), "{what}, {heard} heard");
                    *(if repeat {
                        &mut lengthened
                    } else {
                        &mut shortened
                    }) += changed;
                }
            }
            // What is quiet before or after it can still go or come again.
            assert!(shortened > 20 * MAX_PERIOD, "{length}, {room}: {shortened}");
            assert!(
                lengthened > 20 * MAX_PERIOD,
                "{length}, {room}: {lengthened}"
            );
        }
    }

    #[test]
    fn silence_is_cut_at_full_length() {
        let mut fifo = filled(4000, |_| 0.0);
        assert!(fifo.is_quiet());
        assert_eq!(fifo.cut(500, Cut::Silence), 500);
    }

    /// 2.5 ms of silence and 2.5 ms of sound in turn match at each 5 ms, so they can go as a period. But not
    /// where only silence may go, also if there was nothing but silence before the next packet was decoded.
    #[test]
    fn where_only_silence_may_go_nothing_else_goes() {
        let sound = |n: usize| {
            if (n / 120).is_multiple_of(2) {
                0.0
            } else {
                0.1
            }
        };
        let mut fifo = filled(120, sound);
        assert_eq!(fifo.ahead(), 120);
        assert!(!fifo.is_quiet(), "not enough to tell");
        for (n, sample) in fifo.push(3000).iter_mut().enumerate() {
            *sample = sound(120 + n);
        }
        assert!(!fifo.is_quiet());
        assert_eq!(fifo.cut(MAX_PERIOD, Cut::Silence), 0);
        assert!(fifo.cut(MAX_PERIOD, Cut::Period) > 0);
    }

    #[test]
    fn a_long_run_of_every_operation_stays_inside_the_memory() {
        let kernel = Kernel::new();
        let mut fifo = filled(100, voice);
        let mut out = [0.0; 700];
        for n in 0..20_000usize {
            let count = 1 + n * 7919 % 700;
            let speed = 1.0 + ((n % 9) as f64 - 4.0) * 0.001;
            while fifo.lacks(count, speed) {
                let push = [480, 960, 2880, 5760][n % 4];
                fifo.push(push).fill(0.1);
            }
            match n % 5 {
                0 => drop(fifo.cut(400, Cut::Any)),
                1 => drop(fifo.repeat(MAX_PERIOD, true)),
                2 => fifo.unpush(n % 300),
                _ => {}
            }
            if !fifo.lacks(count, speed) {
                fifo.read(&mut out[..count], speed, &kernel);
            }
        }
    }
}
