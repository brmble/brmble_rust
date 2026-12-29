//! What official Mumble does with echo on Windows, from its own C code of Speex and a port of what is around it.
//!
//! The port is of `Resynchronizer`, `resetAudioProcessor` and `encodeAudioFrame` in `AudioInput.cpp` of Mumble
//! v1.5.939. That code is Copyright The Mumble Developers, BSD-3-Clause, see
//! `crates/brmble-proto/LICENSE-mumble.txt`.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::ptr::NonNull;

use super::piece::{BEGIN, MIDDLE, Piece};
use super::{BLOCK, Fault, Parts, RATE};

/// `iFrameSize * (10 + resync.getNominalLag())`.
const TAIL: c_int = BLOCK as c_int * 12;
/// The queue holds back two blocks and the preprocessor one.
pub const DELAY: usize = 3 * BLOCK;

const SET_SAMPLING_RATE: c_int = 24;
const SET_DENOISE: c_int = 0;
const SET_AGC: c_int = 2;
const SET_VAD: c_int = 4;
const SET_DEREVERB: c_int = 8;
const SET_NOISE_SUPPRESS: c_int = 18;
const SET_ECHO_STATE: c_int = 24;
const SET_AGC_DECREMENT: c_int = 28;
const SET_AGC_MAX_GAIN: c_int = 30;
const GET_AGC_GAIN: c_int = 35;
const SET_AGC_TARGET: c_int = 46;

unsafe extern "C" {
    fn speex_echo_state_init_mc(frame: c_int, tail: c_int, mics: c_int, outs: c_int)
    -> *mut c_void;
    fn speex_echo_state_destroy(st: *mut c_void);
    fn speex_echo_cancellation(st: *mut c_void, mic: *const i16, far: *const i16, out: *mut i16);
    fn speex_echo_ctl(st: *mut c_void, request: c_int, value: *mut c_void) -> c_int;
    fn brmble_echo_notch(st: *const c_void, memory: *mut f32, input: *const f32, out: *mut f32);
    #[cfg(test)]
    fn brmble_echo_no_notch(st: *mut c_void);
    fn brmble_echo_size(st: *const c_void) -> c_int;
    fn brmble_echo_keep(st: *const c_void, kept: *mut f32);
    fn brmble_echo_learn_less(st: *mut c_void, kept: *const f32, part: f32);
    fn brmble_echo_learn_all(st: *mut c_void);

    fn speex_preprocess_state_init(frame: c_int, rate: c_int) -> *mut c_void;
    fn speex_preprocess_state_destroy(st: *mut c_void);
    fn speex_preprocess_run(st: *mut c_void, sound: *mut i16) -> c_int;
    fn speex_preprocess_ctl(st: *mut c_void, request: c_int, value: *mut c_void) -> c_int;
    fn brmble_after_size(st: *const c_void) -> c_int;
    fn brmble_after_part(
        st: *mut c_void,
        memory: *mut f32,
        input: *const f32,
        out: *mut f32,
        power: f32,
        whole: c_int,
    );
}

type Block = [f32; BLOCK];
const SILENCE: Block = [0.0; BLOCK];

/// The three versions of the rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// Noise suppression at 0 dB. It takes no noise away, and still suppresses what echo is left.
    Decides,
    /// As Mumble is after the installation.
    Defaults,
    /// Noise suppression switched off. In Speex this also turns off what it does to echo.
    FilterOnly,
}

/// The filter of Speex.
struct Filter {
    st: NonNull<c_void>,
    notch: [f32; 2],
    kept: Vec<f32>,
}

impl Filter {
    fn new() -> Self {
        // SAFETY: plain numbers. It gives a state or stops the program.
        let st = unsafe { speex_echo_state_init_mc(BLOCK as c_int, TAIL, 1, 1) };
        let st = NonNull::new(st).expect("Speex has memory");
        let mut rate = RATE as c_int;
        // SAFETY: the state is ours, and this request reads an int.
        unsafe { speex_echo_ctl(st.as_ptr(), SET_SAMPLING_RATE, (&raw mut rate).cast()) };
        // SAFETY: the state is ours.
        let size = unsafe { brmble_echo_size(st.as_ptr()) };
        Self {
            st,
            notch: [0.0; 2],
            kept: vec![0.0; size as usize],
        }
    }

    /// Takes the echo out of a block. Gives what is left and the near part of that.
    fn run(&mut self, reference: &Block, near: &Block, echo: &Block) -> (Block, Block) {
        let far = whole_numbers(reference);
        let microphone = whole_numbers(&std::array::from_fn(|n| near[n] + echo[n]));
        let (mut out, mut part) = ([0i16; BLOCK], SILENCE);
        let near = near.map(|x| x * 32_768.0);
        // SAFETY: the state is ours, all blocks have the length that it was made with, and `notch` has two numbers.
        unsafe {
            speex_echo_cancellation(
                self.st.as_ptr(),
                microphone.as_ptr(),
                far.as_ptr(),
                out.as_mut_ptr(),
            );
            brmble_echo_notch(
                self.st.as_ptr(),
                self.notch.as_mut_ptr(),
                near.as_ptr(),
                part.as_mut_ptr(),
            );
        }
        (out.map(f32::from), part)
    }

    fn keep(&mut self) {
        // SAFETY: the state is ours, and `kept` has the length that it asked for.
        unsafe { brmble_echo_keep(self.st.as_ptr(), self.kept.as_mut_ptr()) };
    }

    /// What it learned since `keep` counts for this part only.
    fn learn_less(&mut self, part: f32) {
        // SAFETY: as in `keep`.
        unsafe { brmble_echo_learn_less(self.st.as_ptr(), self.kept.as_ptr(), part) };
    }

    fn learn_all(&mut self) {
        // SAFETY: the state is ours.
        unsafe { brmble_echo_learn_all(self.st.as_ptr()) };
    }
}

impl Drop for Filter {
    fn drop(&mut self) {
        // SAFETY: the state is ours, and nobody uses it after this.
        unsafe { speex_echo_state_destroy(self.st.as_ptr()) };
    }
}

/// The preprocessor of Speex. It looks into the filter, so it has to go first.
struct After {
    st: NonNull<c_void>,
    version: Version,
    near: Vec<f32>,
    echo: Vec<f32>,
    all: Vec<f32>,
    bare: Vec<f32>,
}

impl After {
    fn new(filter: &Filter, version: Version) -> Self {
        // SAFETY: plain numbers. It gives a state or stops the program.
        let st = unsafe { speex_preprocess_state_init(BLOCK as c_int, RATE as c_int) };
        let st = NonNull::new(st).expect("Speex has memory");
        // SAFETY: the state is ours.
        let size = unsafe { brmble_after_size(st.as_ptr()) } as usize;
        let [near, echo, all, bare] = [(); 4].map(|()| vec![0.0; size]);
        let mut after = Self {
            st,
            version,
            near,
            echo,
            all,
            bare,
        };
        after.set(SET_DENOISE, i32::from(version != Version::FilterOnly));
        after.set(SET_VAD, 1);
        // The gain only counts for the noise suppression of the defaults, and is left out of all numbers.
        after.set(SET_AGC, i32::from(version == Version::Defaults));
        after.set(SET_DEREVERB, 1);
        after.set(SET_AGC_TARGET, 30_000);
        after.set(SET_AGC_MAX_GAIN, 29);
        after.set(SET_AGC_DECREMENT, -60);
        after.set(
            SET_NOISE_SUPPRESS,
            if version == Version::Defaults { -30 } else { 0 },
        );
        // SAFETY: both states are ours. The filter lives as long as this, see `Chain`.
        unsafe { speex_preprocess_ctl(st.as_ptr(), SET_ECHO_STATE, filter.st.as_ptr()) };
        after
    }

    fn set(&mut self, request: c_int, mut value: c_int) {
        // SAFETY: the state is ours, and these requests read an int.
        unsafe { speex_preprocess_ctl(self.st.as_ptr(), request, (&raw mut value).cast()) };
    }

    /// Gives the near part, what is left of the echo, what came out, and the power by which the gains that were
    /// used on the parts are not those of Speex.
    fn run(&mut self, sound: &Block, near: &Block, power: f32) -> ([Block; 3], f64) {
        if self.version == Version::Defaults {
            let mut gain: c_int = 0;
            // SAFETY: the state is ours, and this request writes an int.
            unsafe { speex_preprocess_ctl(self.st.as_ptr(), GET_AGC_GAIN, (&raw mut gain).cast()) };
            self.set(SET_NOISE_SUPPRESS, -30 - gain);
        }
        let mut out = sound.map(|x| x as i16);
        // SAFETY: the state is ours and the block has its length.
        unsafe { speex_preprocess_run(self.st.as_ptr(), out.as_mut_ptr()) };
        let echo = std::array::from_fn(|n| sound[n] - near[n]);
        let mut parts = [SILENCE; 4];
        // `all` is what Speex itself does. `bare` is the same as the parts get it.
        let memories = [
            &mut self.near,
            &mut self.echo,
            &mut self.all,
            &mut self.bare,
        ];
        let sounds = [near, &echo, sound, sound];
        for (n, ((part, memory), sound)) in parts.iter_mut().zip(memories).zip(sounds).enumerate() {
            let (power, whole) = if n == 2 { (1.0, 1) } else { (power, 0) };
            // SAFETY: the state is ours, and all blocks and memories have the lengths that it asked for.
            unsafe {
                let (st, memory) = (self.st.as_ptr(), memory.as_mut_ptr());
                brmble_after_part(st, memory, sound.as_ptr(), part.as_mut_ptr(), power, whole);
            }
        }
        let [near, echo, all, bare] = parts;
        // The automatic gain of the defaults can go past 16 bits, and Speex cuts that off. The parts do without
        // that gain, so there it is no fault of theirs.
        let wrong = all
            .iter()
            .zip(&out)
            .map(|(all, out)| f64::from(all.clamp(-32_768.0, 32_767.0) - f32::from(*out)).powi(2));
        let wrong = wrong.sum::<f64>() / BLOCK as f64 / 32_768f64.powi(2);
        // The parts have to add up to the output itself. Only with the automatic gain, or with a fault in the
        // gains, that is another sound, and then `bare` stands in for it.
        let same = self.version != Version::Defaults && power == 1.0;
        let heard = if same { out.map(f32::from) } else { bare };
        (
            [near, echo, heard].map(|part| part.map(|x| x / 32_768.0)),
            wrong,
        )
    }
}

impl Drop for After {
    fn drop(&mut self) {
        // SAFETY: the state is ours, and nobody uses it after this.
        unsafe { speex_preprocess_state_destroy(self.st.as_ptr()) };
    }
}

/// As Mumble does it: what does not fit is cut off, and the rest of a step falls away.
fn whole_numbers(block: &Block) -> [i16; BLOCK] {
    block.map(|x| (x * 32_768.0).clamp(-32_768.0, 32_767.0) as i16)
}

/// `Resynchronizer`: holds the microphone back, so that the loudspeaker always comes first.
struct Queue<T> {
    blocks: VecDeque<T>,
    state: State,
}

#[derive(Clone, Copy)]
enum State {
    S0,
    S1a,
    S1b,
    S2,
    S3,
    S4a,
    S4b,
    S5,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            blocks: VecDeque::new(),
            state: State::S0,
        }
    }
}

impl<T> Queue<T> {
    fn microphone(&mut self, block: T) {
        self.blocks.push_back(block);
        let (state, drop) = match self.state {
            State::S0 => (State::S1a, false),
            State::S1a | State::S1b => (State::S2, false),
            State::S2 => (State::S3, false),
            State::S3 => (State::S4a, false),
            State::S4a => (State::S5, false),
            State::S4b => (State::S4b, true),
            State::S5 => (State::S5, true),
        };
        self.state = state;
        if drop {
            self.blocks.pop_front();
        }
    }

    /// The block of the microphone that goes with this one of the loudspeaker.
    fn loudspeaker(&mut self) -> Option<T> {
        self.state = match self.state {
            State::S0 | State::S1a => return None,
            State::S1b => State::S0,
            State::S2 => State::S1b,
            State::S3 => State::S2,
            State::S4a | State::S4b => State::S3,
            State::S5 => State::S4b,
        };
        self.blocks.pop_front()
    }
}

struct Chain {
    queue: Queue<(usize, Block, Block)>,
    // Before the filter, because it looks into that.
    after: After,
    filter: Filter,
}

impl Chain {
    fn new(version: Version) -> Self {
        let filter = Filter::new();
        Self {
            queue: Queue::default(),
            after: After::new(&filter, version),
            filter,
        }
    }

    fn piece(&mut self, piece: &Piece, fault: Option<Fault>) -> Parts {
        let length = piece.reference.len();
        let mut parts = [(); 3].map(|()| vec![0.0; length]);
        let mut error = 0.0;
        let power = if fault == Some(Fault::SuppressesTwice) {
            2.0
        } else {
            1.0
        };
        let block =
            |sound: &[f32], start: usize| -> Block { std::array::from_fn(|n| sound[start + n]) };
        // The last three blocks stay behind: two in the queue and one in the preprocessor.
        for now in (0..length).step_by(BLOCK) {
            let late = fault == Some(Fault::LateReference) && now >= FIXED;
            let from = if late { now - BLOCK } else { now };
            if let Some((start, mine, back)) = self.queue.loudspeaker() {
                self.before(fault, now);
                let (left, part) = self
                    .filter
                    .run(&block(&piece.reference, from), &mine, &back);
                self.learned(fault, now);
                let (blocks, wrong) = self.after.run(&left, &part, power);
                error += wrong * BLOCK as f64 / length as f64;
                if let Some(start) = start.checked_sub(BLOCK) {
                    for (part, block) in parts.iter_mut().zip(&blocks) {
                        part[start..start + BLOCK].copy_from_slice(block);
                    }
                }
            }
            self.queue
                .microphone((now, block(&piece.near, now), block(&piece.echo, now)));
        }
        let [near, echo, heard] = parts;
        Parts {
            heard,
            near,
            echo,
            error,
        }
    }

    fn before(&mut self, fault: Option<Fault>, now: usize) {
        match fault {
            Some(Fault::LearnsSlower) => self.filter.keep(),
            Some(Fault::LateReference) if now < FIXED => self.filter.keep(),
            Some(Fault::KeepsOldDelay) if now < MIDDLE => self.filter.keep(),
            _ => {}
        }
    }

    fn learned(&mut self, fault: Option<Fault>, now: usize) {
        match fault {
            Some(Fault::LearnsSlower) => self.filter.learn_less(0.25),
            Some(Fault::LateReference) if now >= FIXED => self.filter.learn_less(0.0),
            Some(Fault::KeepsOldDelay) if now >= MIDDLE => self.filter.learn_less(0.0),
            Some(Fault::WrongFilter) => self.filter.learn_less(0.0),
            Some(Fault::LearnsFromNear) if now >= MIDDLE => self.filter.learn_all(),
            _ => {}
        }
    }
}

/// When the filter is fixed in [`Fault::LateReference`].
const FIXED: usize = BEGIN + 5 * RATE;

/// Runs a piece through the chain of Mumble.
pub fn run(piece: &Piece, version: Version, fault: Option<Fault>) -> Parts {
    let mut chain = Chain::new(version);
    if fault == Some(Fault::WrongFilter) {
        // The same sound with the echo of a room. What it learns there then stays.
        chain.piece(&piece.in_a_room(), None);
        chain.filter.keep();
        chain.queue = Queue::default();
    }
    chain.piece(piece, fault)
}

/// Hands out the work of every block by itself, so that somebody can see how long it takes: from floats to floats,
/// with the queue, as in the run that decides.
pub fn blocks(piece: &Piece, mut each: impl FnMut(&mut dyn FnMut())) {
    let filter = Filter::new();
    let after = After::new(&filter, Version::Decides);
    let mut queue = Queue::default();
    for start in (0..piece.reference.len()).step_by(BLOCK) {
        let reference: Block = std::array::from_fn(|n| piece.reference[start + n]);
        let sound: Block = std::array::from_fn(|n| piece.near[start + n] + piece.echo[start + n]);
        let mut out = SILENCE;
        each(&mut || {
            if let Some(microphone) = queue.loudspeaker() {
                let microphone: [i16; BLOCK] = microphone;
                let (far, mut left) = (whole_numbers(&reference), [0i16; BLOCK]);
                // SAFETY: both states are ours, and all blocks have the length that they were made with.
                unsafe {
                    let filter = filter.st.as_ptr();
                    speex_echo_cancellation(
                        filter,
                        microphone.as_ptr(),
                        far.as_ptr(),
                        left.as_mut_ptr(),
                    );
                    speex_preprocess_run(after.st.as_ptr(), left.as_mut_ptr());
                }
                out = left.map(|x| f32::from(x) / 32_768.0);
            }
            queue.microphone(whole_numbers(&sound));
        });
        std::hint::black_box(out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Speech-like sound: noise that is loud and soft by turns, in whole numbers.
    fn sound(seed: u32, length: usize) -> Vec<f32> {
        let mut state = seed;
        let mut soft = 0.0;
        (0..length)
            .map(|n| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                soft = 0.7 * soft + 0.3 * (state as f32 / u32::MAX as f32 - 0.5);
                let loud = [12_000.0, 3_000.0, 200.0, 8_000.0][n / 9_600 % 4];
                (loud * soft).round() / 32_768.0
            })
            .collect()
    }

    #[test]
    fn our_port_of_the_filter_does_what_the_c_code_does() {
        const LENGTH: usize = 12 * RATE;
        let (reference, voice) = (sound(1, LENGTH), sound(2, LENGTH));
        // A room of a few reflections, and a near voice from 6 s on. At 9 s the room changes.
        let echo = |n: usize| {
            let paths = if n < 9 * RATE {
                [(300, 0.3), (900, -0.15), (4_000, 0.05)]
            } else {
                [(700, 0.25), (1_500, 0.1), (3_000, -0.05)]
            };
            let part = |(late, much): (usize, f32)| {
                n.checked_sub(late).map_or(0.0, |n| much * reference[n])
            };
            let voice = if n < 6 * RATE { 0.0 } else { 0.2 * voice[n] };
            (32_768.0 * (paths.map(part).iter().sum::<f32>() + voice)).round() / 32_768.0
        };
        let microphone: Vec<f32> = (0..LENGTH).map(echo).collect();
        let mut theirs = Filter::new();
        // SAFETY: the state is ours.
        unsafe { brmble_echo_no_notch(theirs.st.as_ptr()) };
        let mut ours = brmble_echo::filter::Filter::new(12);
        let (mut wrong, mut left, mut whole) = (0.0f64, 0.0f64, 0.0f64);
        for start in (0..LENGTH).step_by(BLOCK) {
            let block = |sound: &[f32]| -> Block { std::array::from_fn(|n| sound[start + n]) };
            let (far, near) = (block(&reference), block(&microphone));
            let (out, _) = theirs.run(&far, &near, &SILENCE);
            let estimate = ours.run(
                &far.map(|x| x * 32_768.0),
                &near.map(|x| x * 32_768.0),
                true,
            );
            for n in 0..BLOCK {
                let mine = near[n] * 32_768.0 - estimate[n];
                wrong += f64::from(mine - out[n]).powi(2);
                // Before the near voice comes, all of it is echo.
                if (3 * RATE..6 * RATE).contains(&(start + n)) {
                    left += f64::from(mine).powi(2);
                    whole += f64::from(near[n] * 32_768.0).powi(2);
                }
            }
        }
        // Theirs is rounded to whole numbers, which alone makes 0.29.
        let wrong = (wrong / LENGTH as f64).sqrt();
        assert!(wrong < 0.5, "ours is {wrong:.3} of a step of 16 bits off");
        let left = 10.0 * (left / whole).log10();
        assert!(left < -20.0, "it takes the echo away: {left:.1} dB");
    }

    #[test]
    fn the_queue_holds_two_blocks_and_never_more_than_five() {
        let mut queue = Queue::default();
        let mut pairs = Vec::new();
        for now in 0..10 {
            pairs.extend(queue.loudspeaker().map(|block| (now, block)));
            queue.microphone(now);
        }
        assert!(
            pairs.iter().all(|(now, block)| now - block == 2),
            "{pairs:?}"
        );
        for now in 10..30 {
            queue.microphone(now);
        }
        assert_eq!(queue.blocks.len(), 5);
        let left: Vec<_> = std::iter::from_fn(|| queue.loudspeaker()).collect();
        assert_eq!(left.len(), 5);
    }
}
