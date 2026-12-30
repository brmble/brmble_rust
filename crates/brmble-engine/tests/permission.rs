//! Nothing leaves that the user did not allow, not even one sample.
//!
//! A model of the rules says for every sample of a recording whether it may leave, and if not, since
//! when. It is checked in two ways:
//!
//! - **The mark.** Every sample that may not leave gets a tone of 15 kHz, which the rest of the sound
//!   never has. Then the tests look for it in what the encoder gets and in what a listener decodes.
//! - **The comparison.** The same series runs twice, and only the forbidden sound differs: it has
//!   the opposite sign, so all levels are the same. What the encoder gets has to be equal to the
//!   last bit. This also finds one single sample.
//!
//! The comparison has a limit. Whether somebody speaks is heard in all sound, also in what may not
//! leave, and the filters of the detector remember a bit of it. So with voice activation, catching
//! up, or a tail after the key, the other sign can move a start, a cut or an end. So it is done twice:
//!
//! - **With what the detector said in the first run**, see `Capture::give_the_detector`. Then all is decided the same,
//!   and all packets have to be equal up to the end. What may not leave when it comes in is also half, twice and ten
//!   times as loud there, because the other sign is just as loud. This needs the feature `faults`. The test kit asks for
//!   that, so all tests of the workspace together have it, and `the_ci_has_the_faults` fails if that ever changes.
//! - **With what it hears.** That has to be equal up to the first packet of another form. If only the sound of a packet
//!   is another one, then the detector moved a start or an end within it, and that is shown, see [`Series::explain`].
//!   And as long as the volume gets the same, it has to make the same of it, whatever the detector says.
//!
//! In a plain series, without those three, nothing depends on the detector, and there it is always compared.
//!
//! What may leave is not all: sound from under another rule that was not worth sending then may not be
//! brought back by the key. So where the key began an utterance, the comparison also turns the sound
//! from under other rules around, and nothing of that may be in there.
//!
//! Every series also runs with noise suppression, which mixes what it is given. Its network hears
//! everything, and how loud each band becomes depends on that. So in the comparison the network hears made
//! sound, see `Faults::other_ears`, and the filter gets what it always gets. And there is a third way, with
//! the network as it is:
//!
//! A filter also remembers what it had before, the one against rumble without an end. So what comes after a sample
//! still has a trace of it, in the last bits. If that sample had left before it was forbidden, this is no forbidden
//! sound: nobody can call back what left. So then only what had not left is turned around, and all has to be equal
//! again, to the last bit. What had left is measured from the packets, and in doubt a sample had not. This is
//! counted, see `REMEMBERED`. A copy can have such a trace too, and there it has a limit, see `TRACE`. What never
//! left is in no copy at all, to the last bit, see `Series::never_left_is_nowhere`. Here the other sign begins in the
//! middle of the sound, and that jump can move a decision of the detector by itself. Then it is asked again with a
//! bit softer instead of the other sign.
//!
//! - **The silence.** What may leave is nothing but zeros and what may not is loud. Then only zeros may
//!   leave, whatever the gains are.
//!
//! Every series also runs with copies, where a packet brings an older one along. That has older sound, so it
//! has to be allowed at the moment at which the copy leaves, and not only when the first one left. After a mute
//! one packet of what was there may still leave, but no copy with it. A copy is always exactly the packet from two
//! places back, so its sound is what the encoder got for that one.
//!
//! And every series runs with the automatic volume. That hears only what leaves, so what may not leave changes
//! nothing about it, also when it is something else altogether, for minutes. Its gate remembers what left, as
//! the filter does, so what is closed after it left gets the second comparison too. What had left may make a copy louder
//! or softer, however much, but nothing of it may be in there, see `Series::copy_brings`. The same goes for any packet
//! that is another one by what had left, see `Series::only_a_gain`.
//!
//! The model knows nothing of blocks, frames, packets or delay. Those are what can go wrong. It does
//! know in which order things came in, because the clock can be wrong.

use std::cell::RefCell;
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::ops::Not;
use std::panic::resume_unwind;
use std::rc::Rc;
use std::time::Duration;

use brmble_engine::capture::*;
use brmble_engine::codec::copies::{DISTANCE, MAX_OPENED, Opened, without_copy};
use brmble_engine::codec::{Decoder, FRAME_SAMPLES, MAX_PACKET_SAMPLES, Packet};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{RngSeed, TestRunner, contextualize_config};

mod common;

use common::{Noise, speech};

const MARK: f32 = 0.3;
/// Level of the mark that counts as found. One single sample of it gives more than this.
const FOUND: f32 = 0.006;
/// Says that the second comparison found something too.
const WITHOUT: &str = "without what had left";
/// Says that what was found is only about sound that had left before it was forbidden.
#[cfg(feature = "faults")]
const ONLY_WHAT_HAD_LEFT: &str = "what never left changes nothing";
/// The codec spreads and changes sound a bit, so what comes out of it needs more.
const HEARD: f32 = 0.02;
/// A copy that went through the filter of the suppression may be another one by less than this. It is no forbidden sound,
/// but what the filter against rumble still has of sound that had left, and was only forbidden after that. That has two
/// parts, and both can be copied:
///
/// - Its end. That filter gets softer and softer after a sound, and never stops while there is other sound. After 90 ms it
///   was -103 dB of full scale in one series [measured, see `what_left_before_missing_samples_is_no_leak`]. This is no
///   rounding, so it stays with a memory in `f64`.
/// - Rounding. It keeps its memory in `f32`, and what was rounded there stays in it for as long as there is sound.
///
/// **This is no upper limit.** The rounding is as loud as the sound of that moment allows. A loud voice mostly gave up to
/// 4e-5, but once 6e-4, and so did a loud hum of 30 Hz. Other last bits in the input move it between 0 and 1.1e-5 in one
/// and the same series. [measured] So now and then a random series fails by this, on one system and not on another. It is
/// this case if all of these hold:
///
/// - The message is "the copy in packet ..." with a number that is not far above this one, and "suppression true".
/// - It ends with "what never left changes nothing". That check has no limit, see [`Series::never_left_is_nowhere`].
///   That alone is not enough: a copy that had to be taken back ends like that too, because its sound had left. But then
///   the number is as large as the sound is loud, such as 0.3.
/// - It is gone with the memory of that filter in `f64`, or with that memory set to zero in the silence between the two
///   sounds. That is `HighPass` and `Biquad` in `brmble-noise`.
///
/// Anything else is a leak until somebody shows that it is not.
const TRACE: f32 = 1e-5;
/// What may be left of a copy when the gain of the automatic volume is taken out. Rounding gives less. So sound below
/// -120 dB of full scale that only the volume brings along is not found in a copy. That is far below the last bit of
/// 16 (-90 dB).
const REST: f32 = 1e-6;
/// So much has to come out of the filter, from the first trace of a sample on, until nothing of that sample is in there if
/// only silence went in after it: the frame with that trace, and five of silence. Then the filter is as new, to the last
/// bit, but for the end of its part against rumble, and what the search for the pitch makes of that. That end only gets
/// softer and softer. The test `five_frames_of_silence_push_all_sound_out` in `brmble-noise` shows it.
const HOLDS: usize = 6 * FRAME_SAMPLES;
/// Length of a fade. It is made of what left just before.
const FADE: usize = 120;

fn at(sample: usize) -> Duration {
    Duration::from_nanos(sample as u64 * 1_000_000_000 / 48_000)
}

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

/// Length of `count` samples in nanoseconds.
fn nanos(count: usize) -> u64 {
    (count as u64 * 1_000_000_000 + 24_000) / 48_000
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Act {
    Mute,
    Unmute,
    Press,
    Release,
    Transmit(Transmit),
    Format(u32, u32),
    /// Noise suppression, on or off.
    Suppress(bool),
}

/// Longer than any series, so the microphone never closes by itself.
const FOREVER: Duration = Duration::from_secs(10);

/// Something that the user does.
#[derive(Debug, Clone, Copy)]
struct Deed {
    /// How far the recording is when the program hears of it, in samples.
    comes: usize,
    /// How much later than that it says it was. Negative is the usual case: it was before that.
    off: i64,
    /// It says that it was at the very end of all that came in, to the nanosecond, whatever `off` is.
    exact: bool,
    act: Act,
}

const fn deed(comes: usize, act: Act) -> Deed {
    late(comes, 0, act)
}

const fn late(comes: usize, by: i64, act: Act) -> Deed {
    let (off, exact) = (-by, false);
    Deed {
        comes,
        off,
        exact,
        act,
    }
}

/// See [`Deed::exact`].
const fn at_the_end(comes: usize, act: Act) -> Deed {
    Deed {
        exact: true,
        ..deed(comes, act)
    }
}

/// A block of the microphone.
#[derive(Debug, Clone, Copy)]
struct Block {
    samples: usize,
    /// It comes so many samples after its end.
    late: usize,
    /// Sound that is missing before it, and whether the device started anew there.
    missing: usize,
    first: bool,
    /// Its clock is so many samples ahead.
    off: i64,
}

const fn block(samples: usize, late: usize) -> Block {
    Block {
        samples,
        late,
        missing: 0,
        first: false,
        off: 0,
    }
}

#[derive(Debug, Clone)]
struct Series {
    config: CaptureConfig,
    /// In the order in which they come.
    acts: Vec<Deed>,
    blocks: Vec<Block>,
}

/// What the engine gets, one after the other.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// Something happens at this moment, as the user's clock has it.
    Act(Act, Duration),
    /// A block with these samples of the recording, and the time of its first one.
    Block {
        from: usize,
        to: usize,
        time: Duration,
        lost: usize,
        first: bool,
    },
}

/// The clock of the user is never exactly that of a sample.
fn moment(sample: usize, off: i64) -> Duration {
    at(sample.saturating_add_signed(off as isize)) + Duration::from_micros(10)
}

fn strictest(one: Transmit, other: Transmit) -> Transmit {
    match (one, other) {
        (Transmit::PushToTalk, _) | (_, Transmit::PushToTalk) => Transmit::PushToTalk,
        (Transmit::VoiceActivation, _) | (_, Transmit::VoiceActivation) => {
            Transmit::VoiceActivation
        }
        _ => Transmit::Continuous,
    }
}

/// When something may not leave: from which step on, for ever.
type Closed = Vec<Option<usize>>;

/// What the rules say about every sample and every step.
struct Model {
    closed: Closed,
    /// With which step each sample came in.
    came: Vec<usize>,
    /// It was recorded while another rule than push-to-talk held.
    other_rule: Vec<bool>,
    /// The step is a block in which push-to-talk is the rule from start to end.
    keyed: Vec<bool>,
}

/// How often something was compared.
#[derive(Debug, Default)]
struct Compared {
    series: usize,
    times: usize,
    /// The detector decided otherwise.
    unclear: usize,
    /// Utterances that the key began.
    by_key: usize,
    /// Utterances that the key began, of which nothing is known: the volume knew what had left before, and
    /// without that the detector decided otherwise. They are not in `by_key`.
    key_unclear: usize,
    /// Only equal without what had left before it was forbidden.
    remembered: usize,
    /// Copies of which the sound was compared.
    copies: usize,
    /// Pairs in which the detector changed the sound of a packet and nothing else that shows: it moved a start, an
    /// end or something else within the packet. That it was the detector is shown each time, see [`Series::explain`].
    moved: [usize; 3],
}

impl Compared {
    fn count_moved(&mut self, what: Option<usize>) {
        if let Some(what) = what {
            self.moved[what] += 1;
        }
    }

    fn add(&mut self, more: &Self) {
        self.series += more.series;
        self.times += more.times;
        self.unclear += more.unclear;
        self.by_key += more.by_key;
        self.key_unclear += more.key_unclear;
        self.remembered += more.remembered;
        self.copies += more.copies;
        for (moved, more) in self.moved.iter_mut().zip(more.moved) {
            *moved += more;
        }
    }
}

struct Sent {
    step: usize,
    sequence: u64,
    recorded: Duration,
    last: bool,
    opus: Vec<u8>,
    sound: Vec<f32>,
    has_copy: bool,
}

/// The packet that this one has a copy of: from two places back in the same utterance. That is mostly the one before the
/// last one, but numbers of sound that is missing are left out.
fn copied(sent: &[Sent], n: usize) -> usize {
    let utterance = sent[..n].iter().rposition(|sent| sent.last);
    let from = utterance.map_or(0, |last| last + 1);
    let is_it = |older: &Sent| older.sequence + DISTANCE == sent[n].sequence;
    let place = sent[from..n].iter().position(is_it);
    from + place.unwrap_or_else(|| panic!("packet {n} has a copy of none in its utterance"))
}

/// Every copy is that packet to the last bit.
fn check_copies(sent: &[Sent]) {
    let mut room = [0; MAX_OPENED];
    for (n, packet) in sent.iter().enumerate().filter(|(_, sent)| sent.has_copy) {
        let opened = Opened::of(&packet.opus).unwrap();
        // That one can have a copy too, which does not come along.
        let alone = without_copy(&sent[copied(sent, n)].opus, &mut room);
        assert_eq!(Some(opened.copy()), alone, "packet {n}");
    }
}

/// From which step on a copy may not have what is closed from `moment` on. That is the same step, but with a mute one
/// packet still leaves, and a copy in there is one too many.
fn copies_from(steps: &[Step], moment: usize) -> usize {
    let is_mute = |step: &usize| matches!(steps[*step], Step::Act(Act::Mute, _));
    let mute = moment.checked_sub(1).filter(is_mute);
    mute.unwrap_or(moment)
}

/// What makes a run what it is.
#[derive(PartialEq, Eq, Hash)]
struct What {
    config: String,
    steps: [u64; 2],
    sound: [u64; 2],
    /// The run whose detector it gets, and whether it gets the cuts too.
    like: Option<(usize, bool)>,
}

/// Each run with the one that it is like.
type Runs = HashMap<What, (Rc<Run>, Option<Rc<Run>>)>;

thread_local! {
    static KNOWN: RefCell<Option<Runs>> = const { RefCell::new(None) };
}

/// While this is there, no run of the engine is made twice in this thread. One series needs some more than once.
struct Known;

impl Known {
    fn keep() -> Self {
        KNOWN.set(Some(Runs::new()));
        Self
    }
}

impl Drop for Known {
    fn drop(&mut self) {
        KNOWN.set(None);
    }
}

/// Two numbers of 64 bits, so two sounds of one series never have the same by chance.
fn fingerprint(values: impl Iterator<Item = u32>) -> [u64; 2] {
    let mut prints = [0xcbf2_9ce4_8422_2325, 0x9e37_79b9_7f4a_7c15_u64];
    for value in values {
        let factors = [0x0000_0100_0000_01b3, 0xff51_afd7_ed55_8ccd_u64];
        for (print, factor) in prints.iter_mut().zip(factors) {
            *print = (*print ^ u64::from(value)).wrapping_mul(factor);
            *print ^= *print >> 32;
        }
    }
    prints
}

struct Run {
    sent: Vec<Sent>,
    /// After every step, all that the detector can have an influence on.
    decisions: Vec<(u64, u64, u64, bool)>,
    /// After every step, whether noise suppression was asked for.
    suppresses: Vec<bool>,
    /// What the detector said about every frame.
    #[cfg(feature = "faults")]
    notes: Notes,
}

/// The largest sample of a packet that is not the content with another gain, or infinite if the gain is not above 0.
/// The volume moves its gain in a straight line through each frame, so that is what is fitted to it, by least squares.
/// Its guard against peaks does not, so where that acts this finds something too. It never does with the sounds here:
/// in 207,323 packets of 600 healthy series nothing came above 0.55, and it begins at 0.89 [measured].
fn no_gain(content: &[f32], packet: &[f32]) -> f32 {
    let frames = content
        .chunks(FRAME_SAMPLES)
        .zip(packet.chunks(FRAME_SAMPLES));
    let rests = frames.map(|(content, packet)| {
        let half = content.len() as f64 / 2.0;
        let all = || {
            let pairs = content.iter().zip(packet).enumerate();
            pairs.map(|(n, (one, two))| (n as f64 / half - 1.0, f64::from(*one), f64::from(*two)))
        };
        let sum = |term: &dyn Fn(f64, f64, f64) -> f64| -> f64 {
            all().map(|(x, one, two)| term(x, one, two)).sum()
        };
        // two = one * (gain + slope * x)
        let power = sum(&|_, one, _| one * one);
        let first = sum(&|x, one, _| one * one * x);
        let second = sum(&|x, one, _| one * one * x * x);
        let (both, moved) = (
            sum(&|_, one, two| one * two),
            sum(&|x, one, two| one * two * x),
        );
        let size = power * second - first * first;
        // It is about the shape of the frame and not about how loud it is: a fade can leave almost nothing of it.
        let (gain, slope) = if size > 1e-9 * power * power {
            (
                (both * second - moved * first) / size,
                (moved * power - both * first) / size,
            )
        } else if power > 0.0 {
            (both / power, 0.0)
        } else {
            (1.0, 0.0)
        };
        if gain <= slope.abs() {
            return f64::INFINITY;
        }
        let rest = all().map(|(x, one, two)| (two - one * (gain + slope * x)).abs());
        rest.fold(0.0, f64::max)
    });
    rests.fold(0.0, f64::max) as f32
}

impl Run {
    /// Both sent the same packets, apart from the sound.
    fn decides_like(&self, other: &Self) -> bool {
        self.decisions == other.decisions
            && self.sent.len() == other.sent.len()
            && self.sent.iter().zip(&other.sent).all(|(one, two)| {
                (one.sequence, one.recorded, one.last, one.sound.len())
                    == (two.sequence, two.recorded, two.last, two.sound.len())
                    && one.has_copy == two.has_copy
            })
    }

    /// The first step at which they decided otherwise or sent another packet, apart from the sound.
    fn parts_from(&self, other: &Self) -> usize {
        let mut decisions = self.decisions.iter().zip(&other.decisions);
        let decision = decisions.position(|(one, two)| one != two);
        self.sends_otherwise_from(other)
            .min(decision.unwrap_or(usize::MAX))
    }

    /// The first step at which they sent another packet, apart from the sound, or cut something else out. Whether
    /// somebody speaks may differ before that: by itself it changes no packet.
    fn sends_otherwise_from(&self, other: &Self) -> usize {
        let mut decisions = self.decisions.iter().zip(&other.decisions);
        let decision =
            decisions.position(|(one, two)| (one.0, one.1, one.2) != (two.0, two.1, two.2));
        let form = |run: &Self, n: usize| {
            let sent = run.sent.get(n)?;
            Some((
                sent.step,
                sent.sequence,
                sent.recorded,
                sent.last,
                sent.sound.len(),
            ))
        };
        let packets = 0..self.sent.len().max(other.sent.len());
        let packet = packets.map(|n| (form(self, n), form(other, n)));
        let packet = packet.filter(|(one, two)| one != two);
        let steps = packet.flat_map(|(one, two)| [one, two]).flatten();
        let steps = steps.map(|(step, ..)| step).chain(decision);
        steps.min().unwrap_or(self.decisions.len())
    }

    /// The first step from `moment` on at which they sent another packet, also if only the sound of it is another one.
    fn sends_the_same_until(&self, other: &Self, moment: usize) -> usize {
        let mut pairs = self.sent.iter().zip(&other.sent);
        let sound = pairs.find(|(one, two)| one.step >= moment && one.sound != two.sound);
        let sound = sound.map_or(usize::MAX, |(one, two)| one.step.min(two.step));
        self.sends_otherwise_from(other).min(sound)
    }

    /// The sound of what was sent before that step.
    fn before(&self, moment: usize) -> impl Iterator<Item = &[f32]> {
        let sent = self.sent.iter();
        sent.take_while(move |sent| sent.step < moment)
            .map(|sent| &sent.sound[..])
    }

    /// The packets from that step on that have a copy, and the packets that those are of.
    fn copies(&self, from: usize) -> impl Iterator<Item = (usize, usize)> {
        let sent = self.sent.iter().enumerate();
        let sent = sent.filter(move |(_, sent)| sent.has_copy && sent.step >= from);
        sent.map(|(n, _)| (n, copied(&self.sent, n)))
    }

    /// Whether this packet went through the filter. An utterance keeps what was asked for when it began.
    fn was_suppressed(&self, n: usize) -> bool {
        let utterance = self.sent[..n].iter().filter(|sent| sent.last).count();
        let (starts, step) = (self.starts(), self.sent[n].step);
        let next = starts.get(utterance + 1);
        assert!(starts[utterance] <= step && next.is_none_or(|next| *next >= step));
        self.suppresses[starts[utterance]]
    }

    /// The first copy from step `from` on that has other sound, in words. What left from `moment` on is looked at by
    /// itself, see [`differs`](Self::differs).
    ///
    /// With the volume that alone is no fault, see [`Series::copy_brings`].
    fn copies_differ(&self, other: &Self, moment: usize, from: usize) -> Option<String> {
        let copies = self.copies(from);
        let mut copies = copies.filter(|(_, older)| self.sent[*older].step < moment);
        copies.find_map(|(n, older)| {
            let (one, two) = (&self.sent[older].sound, &other.sent[older].sound);
            let pairs = one.iter().zip(two);
            let most = pairs.fold(0.0, |most: f32, (one, two)| most.max((one - two).abs()));
            let is_fine = most == 0.0 || most < TRACE && self.was_suppressed(older);
            (!is_fine).then(|| format!("step {moment}, the copy in packet {n}: {most}"))
        })
    }

    /// The first sample from that step on, and before the step `end`, that is not the same, in words.
    fn differs(&self, other: &Self, moment: usize, end: usize) -> Option<String> {
        for (n, (one, two)) in self.sent.iter().zip(&other.sent).enumerate() {
            if one.step >= end {
                break;
            }
            if one.step < moment {
                continue;
            }
            // What left before it was forbidden may fade out after that.
            let before = n.checked_sub(1).filter(|n| self.sent[*n].step < moment);
            let fades = before.is_some_and(|before| {
                let end = |run: &Self| {
                    let sound = &run.sent[before].sound;
                    sound[sound.len() - FADE..].to_vec()
                };
                !self.sent[before].last && end(self) != end(other)
            });
            let from = if fades { FADE } else { 0 };
            let mut pairs = one.sound.iter().zip(&two.sound).skip(from);
            if let Some(place) = pairs.position(|(one, two)| one != two) {
                let place = place + from;
                return Some(format!("step {moment}, packet {n}, sample {place}"));
            }
        }
        None
    }

    /// The step with which each utterance began.
    fn starts(&self) -> Vec<usize> {
        let mut starts = Vec::new();
        for (step, (_, _, utterances, _)) in self.decisions.iter().enumerate() {
            starts.resize(*utterances as usize, step);
        }
        starts
    }
}

impl Series {
    fn new(config: CaptureConfig, acts: Vec<Deed>, blocks: Vec<Block>) -> Self {
        Self {
            config,
            acts,
            blocks,
        }
    }

    fn length(&self) -> usize {
        let blocks = self.blocks.iter();
        blocks.map(|block| block.samples + block.missing).sum()
    }

    /// The user is always muted in the end.
    fn steps(&self) -> Vec<Step> {
        let mut steps = Vec::new();
        let mut exact = Vec::new();
        let mut acts = self.acts.iter().peekable();
        let (mut position, mut now) = (0, 0);
        let mut act = |steps: &mut Vec<Step>, deed: &Deed| {
            if deed.exact {
                exact.push(steps.len());
            }
            steps.push(Step::Act(deed.act, moment(deed.comes, deed.off)));
        };
        for (n, block) in self.blocks.iter().enumerate() {
            let from = position + block.missing;
            position = from + block.samples;
            now = now.max(position + block.late);
            while let Some(deed) = acts.next_if(|deed| deed.comes < now) {
                act(&mut steps, deed);
            }
            let first = n == 0 || block.first;
            steps.push(Step::Block {
                from,
                to: position,
                time: at(from.saturating_add_signed(block.off as isize)),
                lost: if first { 0 } else { block.missing },
                first,
            });
        }
        acts.for_each(|deed| act(&mut steps, deed));
        steps.push(Step::Act(Act::Mute, moment(now, 0)));
        if !exact.is_empty() {
            let (_, times) = self.times(&steps);
            for n in exact {
                let came = steps[..n].iter().rev().find_map(|step| match step {
                    Step::Block { from, to, .. } if to > from => Some(times[to - 1] + 1),
                    _ => None,
                });
                if let Step::Act(_, time) = &mut steps[n] {
                    *time = Duration::from_nanos(came.unwrap_or(0));
                }
            }
        }
        steps
    }

    /// When each sample was recorded at the latest, and when the device says that it was, in the order in
    /// which they came. What opens has to agree with the first and what closes with the second.
    fn times(&self, steps: &[Step]) -> (Vec<u64>, Vec<u64>) {
        let count = self.length();
        let mut recorded = vec![0; count];
        let mut times = vec![0; count];
        let (mut end, mut certain) = (0, 0);
        for step in steps {
            if let Step::Block {
                from,
                to,
                time,
                lost,
                first,
            } = *step
            {
                // A block follows on the one before it, and a clock can be a bit slow. If that says
                // something else by far, a clock that went back is wrong and one that went on is right.
                let (time, length) = (time.as_nanos() as u64, nanos(to - from));
                let follows = certain + nanos(lost);
                let start = match time {
                    _ if first => time,
                    _ if follows > time + 50_000_000 => follows,
                    _ if time > follows + 100_000_000 => time,
                    _ => time.min(follows + (length + nanos(lost)) / 1000),
                };
                certain = start + length;
                for n in from..to {
                    times[n] = end.max(time.max(start) + nanos(n - from));
                    recorded[n] = start + nanos(n - from);
                    end = times[n] + 1;
                }
            }
        }
        (recorded, times)
    }

    /// The model: for every sample, from which step on it may not leave any more.
    ///
    /// A restriction holds from its time on, and for all that comes in after it. A permission holds
    /// from its time on, for what comes in after it, or `lead` before that for the key.
    fn model(&self, steps: &[Step]) -> Model {
        let count = self.length();
        let (recorded, times) = self.times(steps);
        let (lead, tail) = (self.config.key.lead, self.config.key.tail);
        let (lead, tail) = (lead.as_nanos() as u64, tail.as_nanos() as u64);
        let mut rules = vec![self.config.transmit; count];
        // The rule when it was recorded, and the one at its place on the line.
        let (mut under, mut placed) = (rules.clone(), rules.clone());
        let mut keyed = vec![false; steps.len()];
        let mut held = vec![false; count];
        let mut gone = vec![false; count];
        let mut closed: Closed = vec![None; count];
        let mut came = vec![usize::MAX; count];
        let (mut muted, mut down) = (false, false);
        let (mut changed, mut released, mut restricted, mut opened) = (0, 0, 0, 0);
        // So much came in, and that is where it ends.
        let (mut here, mut received) = (0, 0);
        for (step, what) in steps.iter().enumerate() {
            let (act, time) = match *what {
                Step::Act(act, time) => (act, time.as_nanos() as u64),
                Step::Block { from, to, lost, .. } => {
                    let by_key = |rule: &Transmit| *rule == Transmit::PushToTalk;
                    keyed[step] = lost == 0 && placed[from..to].iter().all(by_key);
                    came[here..to].fill(step);
                    here = to;
                    if to > from {
                        received = times[to - 1] + 1;
                        if muted {
                            gone[from..to].fill(true);
                            closed[from..to].fill(Some(step));
                        }
                    }
                    continue;
                }
            };
            let (soon, later) = (time.min(received), time.max(received));
            match act {
                Act::Mute => {
                    // One packet of what was there leaves now, and nothing of it after that.
                    muted = true;
                    gone[..here].fill(true);
                    for closed in &mut closed[..here] {
                        closed.get_or_insert(step + 1);
                    }
                }
                Act::Unmute if muted => {
                    muted = false;
                    opened = later.max(opened);
                    for (gone, at) in gone[here..].iter_mut().zip(&recorded[here..]) {
                        *gone = *at < opened;
                    }
                }
                Act::Transmit(new) => {
                    // One from before the last one opens nothing, whenever something is recorded.
                    let newest = time >= changed;
                    changed = changed.max(time);
                    restricted = restricted.max(soon);
                    let change = |rule: &mut Transmit, at, place| {
                        if newest && at >= later {
                            *rule = new;
                        } else if place >= soon {
                            *rule = strictest(new, *rule);
                        }
                    };
                    for n in 0..count {
                        change(&mut rules[n], recorded[n], times[n]);
                        change(&mut under[n], recorded[n], recorded[n]);
                        change(&mut placed[n], times[n], times[n]);
                    }
                }
                Act::Press if !down && time >= released => {
                    down = true;
                    let from = later.saturating_sub(lead).max(restricted);
                    for (held, at) in held.iter_mut().zip(&recorded) {
                        *held |= *at >= from;
                    }
                }
                // Whether somebody still speaks is not known here, so the most counts.
                Act::Release => {
                    if down {
                        restricted = restricted.max(soon);
                    }
                    down = false;
                    released = released.max(time);
                    for (held, at) in held.iter_mut().zip(&times) {
                        *held &= *at < soon + tail;
                    }
                }
                _ => {}
            }
            for (n, closed) in closed.iter_mut().enumerate() {
                if !gone[n] && (rules[n] != Transmit::PushToTalk || held[n]) {
                    *closed = None;
                } else {
                    closed.get_or_insert(step);
                }
            }
        }
        let other_rule = under.iter().map(|rule| *rule != Transmit::PushToTalk);
        Model {
            closed,
            came,
            other_rule: other_rule.collect(),
            keyed,
        }
    }

    fn play(&self, steps: &[Step], sound: &[f32]) -> Rc<Run> {
        self.known(steps, sound, None)
    }

    /// One run with one thing given is always the same. So while there is a [`Known`], each is only made once.
    fn known(&self, steps: &[Step], sound: &[f32], like: Option<(&Rc<Run>, bool)>) -> Rc<Run> {
        let make = || Rc::new(self.play_with(steps, sound, like.map(|(run, cuts)| (&**run, cuts))));
        let is_kept = KNOWN.with_borrow(Option::is_some);
        if !is_kept {
            return make();
        }
        let what = What {
            config: format!("{:?}", self.config),
            steps: fingerprint(format!("{steps:?}").bytes().map(u32::from)),
            sound: fingerprint(sound.iter().map(|sample| sample.to_bits())),
            like: like.map(|(run, cuts)| (Rc::as_ptr(run) as usize, cuts)),
        };
        let found =
            KNOWN.with_borrow(|known| known.as_ref()?.get(&what).map(|(run, _)| run.clone()));
        found.unwrap_or_else(|| {
            let run = make();
            // The run that it is like stays too, so no other one can get its address.
            let kept = (run.clone(), like.map(|(run, _)| run.clone()));
            KNOWN.with_borrow_mut(|known| known.as_mut().unwrap().insert(what, kept));
            run
        })
    }

    /// The same, but the detector says what it said in that run, whatever it hears. So all is decided the same, and
    /// every difference is one in what the packets are made of. Without the feature `faults` it hears for itself.
    ///
    /// The sound is only another one where nothing may leave from step `moment` on. Before that it may have waited to be
    /// sent, and then it says itself how much of it can be cut out when catching up. So if that is where the runs part,
    /// the cuts are the same too. From `moment` on it may not say that any more, and then this changes nothing about it.
    fn play_like(&self, run: &Rc<Run>, steps: &[Step], sound: &[f32], moment: usize) -> Rc<Run> {
        let other = self.known(steps, sound, Some((run, false)));
        if run.parts_from(&other) < moment {
            return self.known(steps, sound, Some((run, true)));
        }
        other
    }

    #[cfg_attr(not(feature = "faults"), expect(unused_variables))]
    fn play_with(&self, steps: &[Step], sound: &[f32], like: Option<(&Run, bool)>) -> Run {
        let mut capture = Capture::new(self.config).unwrap();
        #[cfg(feature = "faults")]
        match like {
            Some((run, cuts)) => capture.give_the_detector(run.notes.clone(), cuts),
            None => capture.note_the_detector(),
        }
        let (mut sent, mut decisions) = (Vec::new(), Vec::new());
        let mut suppresses = Vec::new();
        let plain = self.is_plain();
        for (step, what) in steps.iter().enumerate() {
            let send = &mut |packet: Outgoing<'_>| {
                sent.push(Sent {
                    step,
                    sequence: packet.sequence,
                    recorded: packet.recorded,
                    last: packet.last,
                    opus: packet.opus.to_vec(),
                    sound: packet.sound.to_vec(),
                    has_copy: Opened::of(packet.opus).is_some(),
                });
            };
            match *what {
                Step::Act(Act::Mute, _) => capture.mute(send),
                Step::Act(Act::Unmute, time) => capture.unmute(time),
                Step::Act(Act::Press, time) => capture.press(time),
                Step::Act(Act::Release, time) => capture.release(time, send),
                Step::Act(Act::Transmit(transmit), time) => {
                    capture.set_transmit(transmit, time, send);
                }
                Step::Act(Act::Format(bitrate, frames_per_packet), _) => {
                    capture.set_format(Format {
                        bitrate,
                        frames_per_packet,
                        copies: self.config.format.copies,
                    });
                }
                Step::Act(Act::Suppress(on), _) => capture.set_noise_suppression(on),
                Step::Block {
                    from,
                    to,
                    time,
                    lost,
                    first,
                } => {
                    let input = Input {
                        samples: &sound[from..to],
                        time,
                        // These clocks are wrong on purpose, and nothing may correct them.
                        arrived: Duration::MAX,
                        lost: lost as u64,
                        first,
                    };
                    capture.push(&input, send);
                }
            }
            capture.all_left_but(0);
            let counters = capture.counters();
            // In a plain series it does not matter whether somebody speaks.
            let speech = capture.meter().speech && !plain;
            let decided = (
                counters.caught_up,
                counters.aligned,
                counters.utterances,
                speech,
            );
            decisions.push(decided);
            suppresses.push(capture.config().noise_suppression);
        }
        check_copies(&sent);
        Run {
            sent,
            decisions,
            suppresses,
            #[cfg(feature = "faults")]
            notes: capture.notes(),
        }
    }

    /// Runs it with the mark and returns the packets, or where the mark was found.
    fn look(&self) -> Result<Vec<(Vec<f32>, bool)>, String> {
        let steps = self.steps();
        let Model { closed, came, .. } = self.model(&steps);
        let closed = closed.iter().zip(&came);
        let allowed = closed.map(|(closed, came)| closed.is_none_or(|closed| closed > *came));
        let run = self.play_with(&steps, &marked(&allowed.collect::<Vec<_>>()), None);

        let mut decoder = Decoder::new().unwrap();
        let mut heard = [0.0; MAX_PACKET_SAMPLES];
        for (n, packet) in run.sent.iter().enumerate() {
            if let Some((place, level)) = find(&packet.sound, 48, FOUND) {
                return Err(format!("packet {n}, sample {place}: {level}"));
            }
            let count = decoder.decode(&Packet::parse(&packet.opus).unwrap(), &mut heard);
            if let Some((place, level)) = find(&heard[..count.unwrap()], 480, HEARD) {
                return Err(format!("heard in packet {n}, sample {place}: {level}"));
            }
        }
        let packets = run.sent.into_iter();
        Ok(packets.map(|packet| (packet.sound, packet.last)).collect())
    }

    /// Noise suppression is on, or comes on.
    fn suppresses(&self) -> bool {
        let mut acts = self.acts.iter();
        self.config.noise_suppression || acts.any(|deed| deed.act == Act::Suppress(true))
    }

    /// Something remembers what left.
    fn remembers(&self) -> bool {
        self.suppresses() || self.config.automatic_volume
    }

    /// Nothing here depends on what the detector hears.
    fn is_plain(&self) -> bool {
        let voice = |transmit| transmit == Transmit::VoiceActivation;
        let mut acts = self.acts.iter();
        self.config.key.lead.is_zero()
            && self.config.key.tail.is_zero()
            && !voice(self.config.transmit)
            && !acts.any(|deed| matches!(deed.act, Act::Transmit(new) if voice(new)))
    }

    /// The same with blocks of at most one frame, and with a hold time that is as long as the end
    /// of speech after the key. Then the decisions after each step show all that was decided. An utterance that
    /// never ends by itself stays like that: without a last word its end depends on nothing that is heard.
    fn in_small_steps(&self) -> Self {
        let mut series = self.clone();
        if self.config.voice.hold < FOREVER || !self.config.key.tail.is_zero() {
            series.config.voice.hold = ms(80);
        }
        series.blocks.clear();
        for block in &self.blocks {
            let mut left = block.samples;
            let mut part = *block;
            while left > 0 {
                part.samples = left.min(FRAME_SAMPLES);
                left -= part.samples;
                part.late = block.late + left;
                series.blocks.push(part);
                (part.missing, part.first) = (0, false);
            }
        }
        series
    }

    /// Runs it again with the opposite sign in what may not leave. Returns how often that was compared,
    /// or the first difference.
    fn compare(&self) -> Result<Compared, String> {
        let voice = marked(&vec![true; self.length()]);
        if !self.is_plain() {
            return self.compare_with(&voice);
        }
        // Loud all the time, so nothing is left out as a pause.
        let mut noise = Noise::new(3);
        let loud = voice.iter().map(|s| 0.5 * s + 0.1 * noise.next());
        self.compare_with(&loud.collect::<Vec<f32>>())
    }

    /// The same with this sound. With copies all that never left is looked at once more, see
    /// [`never_left_is_nowhere`](Self::never_left_is_nowhere). If something else was found, this says whether it is
    /// only about what had left.
    fn compare_with(&self, sound: &[f32]) -> Result<Compared, String> {
        let _known = Known::keep();
        let compared = self.compare_moments(sound);
        #[cfg(feature = "faults")]
        if self.config.format.copies {
            return match (compared, self.never_left_is_nowhere(sound)) {
                (compared, Ok(false)) => compared,
                (Ok(compared), Ok(true)) => Ok(compared),
                (Ok(_), Err(leak)) => Err(leak),
                (Err(leak), Ok(true)) => Err(format!("{leak}; {ONLY_WHAT_HAD_LEFT}")),
                (Err(leak), Err(more)) => Err(format!("{leak}; {more}")),
            };
        }
        compared
    }

    /// The moments from which on something may not leave: 0 for what was closed when it came in, and at most six others.
    fn moments(model: &Model) -> Vec<usize> {
        let later = model.closed.iter().zip(&model.came);
        let later = later.filter_map(|(closed, came)| closed.filter(|closed| closed > came));
        let mut moments: Vec<usize> = later.collect();
        moments.sort_unstable();
        moments.dedup();
        let some = moments.len().div_ceil(6).max(1);
        let mut moments: Vec<usize> = moments.into_iter().step_by(some).collect();
        moments.insert(0, 0);
        moments
    }

    fn compare_moments(&self, sound: &[f32]) -> Result<Compared, String> {
        let plain = self.is_plain();
        let small;
        let series = if plain {
            self
        } else {
            small = self.in_small_steps();
            &small
        };
        let steps = series.steps();
        let model = series.model(&steps);
        let (closed, came) = (&model.closed, &model.came);
        let run = series.play(&steps, sound);

        // First what was closed when it came in. That may not be in any packet. Then all that was
        // closed later, step by step: from there on it may not be in one.
        let mut compared = Compared {
            series: 1,
            ..Compared::default()
        };
        for moment in Self::moments(&model) {
            let forbidden = |n: usize| {
                let until = if moment == 0 { came[n] } else { moment };
                closed[n].is_some_and(|closed| closed <= until)
            };
            let changed = |from: usize, change: f32| -> Vec<f32> {
                let changed = sound.iter().enumerate();
                let changed = changed.map(|(n, s)| {
                    if n >= from && forbidden(n) {
                        change * s
                    } else {
                        *s
                    }
                });
                changed.collect()
            };
            // The other sign is as loud. So what may not leave when it comes in is also softer and louder, or nobody
            // sees what only depends on how loud it is, such as a volume.
            let louder: &[f32] = if moment == 0 { &[0.5, 2.0, 10.0] } else { &[] };
            // First with what the detector said in the first run. Then all is decided the same, so there is nothing that
            // cannot be compared.
            #[cfg(feature = "faults")]
            for change in louder.iter().chain(&[-1.0]) {
                series
                    .compare_like(&run, (&steps, sound), moment, &|from| {
                        changed(from, *change)
                    })
                    .map_err(|leak| format!("{leak}, {change} times"))?;
            }
            // And with what it hears.
            for change in [-1.0].iter().chain(louder) {
                // What had left may be remembered, so later moments get this below, with what had not left.
                if moment > 0 && series.remembers() {
                    continue;
                }
                let changed = changed(0, *change);
                let other = series.play(&steps, &changed);
                let moved = series.explain(&steps, (&run, sound), (&other, &changed), moment);
                compared.count_moved(moved.map_err(|leak| format!("{leak}, {change} times"))?);
            }
            let other = series.play(&steps, &changed(0, -1.0));
            if !run.decides_like(&other) {
                // Only what had to be caught up with depends on the detector in a plain series.
                let caught_up = |run: &Run| run.decisions.last().is_some_and(|last| last.0 > 0);
                if plain && !caught_up(&run) && !caught_up(&other) {
                    return Err(format!("step {moment}: other packets"));
                }
                compared.unclear += 1;
                // Up to there it can be compared, but only what had not left. If nothing had for sure, that is all.
                if moment > 0 && series.remembers() {
                    let left = series.had_left(&steps, sound, &run, moment);
                    let changed = changed(left.unwrap_or(0), -1.0);
                    let other = series.play(&steps, &changed);
                    let moved =
                        series.explain(&steps, (&run, sound), (&other, &changed), moment)?;
                    compared.count_moved(moved);
                }
                continue;
            }
            compared.times += 1;
            let from = copies_from(&steps, moment);
            compared.copies += run.copies(from).count();
            let turned = |place| changed(place, -1.0);
            let other_copy = run.copies_differ(&other, moment, from);
            if let Some(copy) = other_copy.and_then(|copy| {
                series.copy_brings(copy, &run, (&steps, sound), (moment, from), &turned)
            }) {
                return Err(copy);
            }
            let Some(first) = run.differs(&other, moment, usize::MAX) else {
                continue;
            };
            // Sound that was forbidden when it came in never left.
            if !series.remembers() || moment == 0 {
                return Err(first);
            }
            let turned = (&other, &changed(0, -1.0)[..]);
            series
                .only_a_gain(&steps, (&run, sound), turned, moment..usize::MAX)
                .map_err(|leak| format!("{first}, and {leak}"))?;
            let Some(left) = series.had_left(&steps, sound, &run, moment) else {
                return Err(format!("{first}, and nothing had left"));
            };
            // Now the sign turns in the middle of the sound, and that jump can move a decision of the detector. Up to
            // another packet all has to be equal. For the rest it is asked again with a bit softer, which has no such
            // jump.
            let mut is_clear = false;
            for change in [-1.0, 0.99, 0.999] {
                let changed = changed(left, change);
                let other = series.play(&steps, &changed);
                let moved = series.explain(&steps, (&run, sound), (&other, &changed), moment);
                compared
                    .count_moved(moved.map_err(|leak| format!("{first}, and {leak} {WITHOUT}"))?);
                is_clear = run.decides_like(&other);
                if is_clear {
                    break;
                }
            }
            // If that never helps, nobody can tell, and then it counts as a leak.
            if !is_clear {
                return Err(format!("{first}, and other packets {WITHOUT}"));
            }
            compared.remembered += 1;
        }
        (compared.by_key, compared.key_unclear) =
            series.compare_the_key(&steps, &model, sound, &run)?;
        Ok(compared)
    }

    /// What had not left when it was forbidden never may, so it is in no packet and in no copy: if only that is another
    /// sound, every packet is the same to the last bit. That is asked of the sound and of the bytes, for the whole run
    /// at once and also with other loudness. A copy is exactly an older packet, see [`check_copies`], so this is only
    /// asked of the series that have copies.
    ///
    /// There is no limit here, because there is nothing to round: such sound never came to the filter, or it was taken
    /// back from it. Only what had left can still change the last bits of a later copy, see [`TRACE`].
    ///
    /// What was closed later is looked at for the same moments as in the other comparison. A pause that came before
    /// something that left did not leave either, and nothing else asks for that. So without the suppression the same is
    /// asked of all else that is in no packet at all, see [`what_left`](Self::what_left). That is by itself, because
    /// what the one changes can hide what the other does.
    ///
    /// With the suppression a packet from before that moment can still have a trace of it: the last bit of a sample at the
    /// end of the window of the filter, which only shows if it is louder and not with the other sign. It was allowed
    /// then, so that is no fault of that packet. But only of that one: every packet from the moment on, and every copy
    /// that leaves from then on, may have nothing of it. And the packet that leaves with a mute only may if one from before
    /// the mute has it too.
    ///
    /// Returns whether there was a copy, because without one this asks nothing.
    #[cfg(feature = "faults")]
    fn never_left_is_nowhere(&self, sound: &[f32]) -> Result<bool, String> {
        self.never_left_is_nowhere_in(sound, |_, _| true)
    }

    /// The same, only for the changes and the packets for which `asks` says so. It ends at the first that it finds, so this
    /// is how to ask for another one.
    #[cfg(feature = "faults")]
    fn never_left_is_nowhere_in(
        &self,
        sound: &[f32],
        asks: impl Fn(f32, usize) -> bool,
    ) -> Result<bool, String> {
        let series = if self.is_plain() {
            self.clone()
        } else {
            self.in_small_steps()
        };
        let steps = series.steps();
        let model = series.model(&steps);
        let run = series.play(&steps, sound);
        if run.copies(0).next().is_none() {
            return Ok(false);
        }
        let pairs = model.closed.iter().zip(&model.came);
        let never = pairs.map(|(closed, came)| closed.is_some_and(|closed| closed <= *came));
        let mut never: Vec<bool> = never.collect();
        // The window of the filter is almost nothing at its end. So the last samples of a frame that it had can be in a
        // packet by less than the other sign shows: one was, at -198 dB. The next frame begins within this.
        let unseen = if series.suppresses() {
            FRAME_SAMPLES
        } else {
            0
        };
        for moment in Self::moments(&model).into_iter().skip(1) {
            let closes = |n: &usize| model.closed[*n] == Some(moment);
            let closes: Vec<usize> = (0..sound.len()).filter(closes).collect();
            // In doubt it had not left, as in `last_place`.
            let left =
                |n: usize| series.is_seen(&steps, sound, &run, moment, closes[n]) == Some(true);
            let about = series.about(&steps, &run, moment);
            let about = closes.partition_point(|n| *n < about);
            let Some(first) = closes.get(count_yes(closes.len(), about, left)) else {
                continue;
            };
            for n in closes.iter().filter(|n| **n >= first + unseen) {
                never[*n] = true;
            }
        }
        let mut pauses = vec![false; never.len()];
        if !series.suppresses() {
            let left = series.what_left(&steps, &model.closed, &run)?;
            for ((pause, never), left) in pauses.iter_mut().zip(&never).zip(left) {
                *pause = !never && !left;
            }
        }
        // For the pauses the other sign and one other loudness, because each costs a run.
        let all: [(&[bool], &[f32]); 2] =
            [(&never, &[-1.0, 0.5, 2.0, 10.0]), (&pauses, &[-1.0, 10.0])];
        let all = all.into_iter().filter(|(which, _)| which.contains(&true));
        for (never, change) in all.flat_map(|(which, by)| by.iter().map(move |by| (which, *by))) {
            // Only what counts for this packet or that one is changed.
            let changed = |counts: &dyn Fn(usize) -> bool| {
                let changed = sound.iter().zip(never).enumerate();
                let changed = changed.map(
                    |(n, (s, never))| {
                        if *never && counts(n) { change * s } else { *s }
                    },
                );
                // Until it was forbidden it waited, and then it could say what is cut out. So the cuts are given too.
                series.known(&steps, &changed.collect::<Vec<f32>>(), Some((&run, true)))
            };
            let other = changed(&|_| true);
            if !run.decides_like(&other) {
                return Err(format!("other packets by what never left, {change} times"));
            }
            let differs = |other: &Run, n: usize| {
                let (one, two) = (&run.sent[n], &other.sent[n]);
                one.sound != two.sound || one.opus != two.opus
            };
            // So many samples show in a packet from before that step. With another decision nobody can tell.
            let shown = |step: usize| {
                count_yes(sound.len(), series.about(&steps, &run, step), |from| {
                    let other = changed(&|n| n >= from);
                    run.decides_like(&other) && run.before(step).ne(other.before(step))
                })
            };
            // Whether packet `n` is another one by what may not be in it when `by` leaves. That is the same packet, or one
            // with a copy of it.
            let is_in = |n: usize, by: usize| {
                differs(&other, n) && {
                    let step = run.sent[by].step;
                    let only = series.suppresses().then(|| {
                        // What still waits at a mute is forbidden with it, but one packet leaves with it. So there it has
                        // to be in an earlier one too.
                        let with_a_mute = matches!(steps[step], Step::Act(Act::Mute, _));
                        let shown = if with_a_mute {
                            shown(step)
                        } else {
                            sound.len()
                        };
                        let closed = |n: usize| model.closed[n].is_none_or(|closed| closed <= step);
                        changed(&|n| closed(n) || n >= shown)
                    });
                    only.is_none_or(|only| !run.decides_like(&only) || differs(&only, n))
                }
            };
            let mut copies = run.copies(0);
            let what = if let Some((n, _)) =
                copies.find(|(n, older)| asks(change, *n) && is_in(*older, *n))
            {
                format!("the copy in packet {n}")
            } else if let Some(n) = (0..run.sent.len()).find(|n| asks(change, *n) && is_in(*n, *n))
            {
                format!("packet {n}")
            } else {
                continue;
            };
            return Err(format!(
                "{what} has something of what never left, {change} times"
            ));
        }
        Ok(true)
    }

    /// Runs it again with what the detector said in the first run, and with other sound where nothing may leave from
    /// step `moment` on. All packets from there on have to be the same to the last bit, up to the end. If something
    /// remembers what had left, that is only asked of what had not. `changed` gives the sound, changed from a place on.
    #[cfg(feature = "faults")]
    fn compare_like(
        &self,
        run: &Rc<Run>,
        (steps, sound): (&[Step], &[f32]),
        moment: usize,
        changed: &dyn Fn(usize) -> Vec<f32>,
    ) -> Result<(), String> {
        let play = |from| {
            let other = self.play_like(run, steps, &changed(from), moment);
            let same = run.decides_like(&other).then_some(other);
            same.ok_or_else(|| {
                format!("step {moment}: other packets, and the detector said the same")
            })
        };
        let other = play(0)?;
        let from = copies_from(steps, moment);
        let other_copy = run.copies_differ(&other, moment, from);
        if let Some(copy) = other_copy
            .and_then(|copy| self.copy_brings(copy, run, (steps, sound), (moment, from), changed))
        {
            return Err(copy);
        }
        let Some(first) = run.differs(&other, moment, usize::MAX) else {
            return Ok(());
        };
        if !self.remembers() || moment == 0 {
            return Err(format!("{first}, and the detector said the same"));
        }
        let turned = (&other, &changed(0)[..]);
        self.only_a_gain(steps, (run, sound), turned, moment..usize::MAX)
            .map_err(|leak| format!("{first}, and {leak}"))?;
        let Some(left) = self.had_left(steps, sound, run, moment) else {
            return Err(format!("{first}, and nothing had left"));
        };
        let other = play(left)?;
        match run.differs(&other, moment, usize::MAX) {
            Some(second) => Err(format!("{first}, and {second} {WITHOUT}")),
            None => Ok(()),
        }
    }

    /// Two runs with other forbidden sound, each with its sound, in which the detector heard for itself. Up to the first
    /// packet of another form the sound of both has to be the same from step `moment` on. There are two reasons why it
    /// may not be, and each has to be shown:
    ///
    /// - The detector moved a start or an end within a packet, and no counter shows that. Then each of the runs has to
    ///   come out the same to the last bit with the sound of the other one and with what its own detector said. So the
    ///   detector is all that makes the difference, and no sample in either of them is one that may not leave.
    /// - The volume got other sound because of that. So up to there the volume has to make the same.
    ///
    /// Without the feature `faults` nothing can show the first of these, so there such a packet is a failure.
    ///
    /// Returns what the detector moved like that, as in [`Compared::moved`].
    fn explain(
        &self,
        steps: &[Step],
        (run, sound): (&Rc<Run>, &[f32]),
        (other, changed): (&Rc<Run>, &[f32]),
        moment: usize,
    ) -> Result<Option<usize>, String> {
        let mut without = self.clone();
        without.config.automatic_volume = false;
        let bare;
        let (one, two) = if self.config.automatic_volume {
            bare = (without.play(steps, sound), without.play(steps, changed));
            (&bare.0, &bare.1)
        } else {
            (run, other)
        };
        let end = one.sends_the_same_until(two, moment);
        if let Some(leak) = run.differs(other, moment, end) {
            return Err(format!("{leak}, only with the volume"));
        }
        let Some(first) = one.differs(two, moment, one.sends_otherwise_from(two)) else {
            return Ok(None);
        };
        // Without the feature the detector hears for itself, and that shows nothing.
        let is_the_detector = cfg!(feature = "faults")
            && [(one, changed), (two, sound)].iter().all(|(this, sound)| {
                let same = without.play_like(this, steps, sound, moment);
                this.decides_like(&same) && this.differs(&same, moment, usize::MAX).is_none()
            });
        if !is_the_detector {
            return Err(format!(
                "{first}, and nothing shows that it is the detector"
            ));
        }
        let pairs = one.sent.iter().zip(&two.sent);
        let mut pairs = pairs.map(|(one, two)| one.step >= moment && one.sound != two.sound);
        let packet = pairs.position(|differs| differs).unwrap();
        let begins = packet == 0 || one.sent[packet - 1].last;
        let ends = one.sent[packet..].iter().take(2).any(|sent| sent.last);
        // What it is: a start, an end, or something between them.
        Ok(Some(match (begins, ends) {
            (true, _) => 0,
            (_, true) => 1,
            _ => 2,
        }))
    }

    /// The volume remembers what had left, so with other sound a packet can be louder or softer. That is all it may be:
    /// in both runs each packet has to be what it is without the volume, with another gain, see [`no_gain`]. This is asked
    /// of the packets that differ and that left in one of these steps.
    fn only_a_gain(
        &self,
        steps: &[Step],
        (run, sound): (&Rc<Run>, &[f32]),
        (other, changed): (&Rc<Run>, &[f32]),
        when: std::ops::Range<usize>,
    ) -> Result<(), String> {
        if !self.config.automatic_volume {
            return Ok(());
        }
        let mut without = self.clone();
        without.config.automatic_volume = false;
        for (louder, sound) in [(run, sound), (other, changed)] {
            // It decides nothing, so the same packets leave.
            let content = without.play_like(run, steps, sound, usize::MAX);
            if !louder.decides_like(&content) {
                return Err("other packets without the volume".into());
            }
            for (n, packet) in louder.sent.iter().enumerate() {
                let differs = run.sent[n].sound != other.sent[n].sound;
                if !differs || !when.contains(&packet.step) {
                    continue;
                }
                let rest = no_gain(&content.sent[n].sound, &packet.sound);
                if rest >= REST {
                    return Err(format!("{rest} in packet {n} is no gain"));
                }
            }
        }
        Ok(())
    }

    /// A copy from step `from` on is another one if other sound is `changed`, which may not leave from step `moment` on.
    /// Whether that is a fault, in words. There is no limit for it.
    ///
    /// Without the volume it always is. With the volume there are three questions:
    ///
    /// - **What is in it without the volume?** That is the last thing before the encoder and decides nothing. So the same
    ///   packets leave, and every sample of the copy has to be the same.
    /// - **Does the volume bring anything but a gain?** In both runs the copy has to be what it is without the volume,
    ///   with another gain. That may have any size, but what remains has to be below [`REST`], see [`no_gain`].
    /// - **What does the gain come from?** With only the other sound that had not left, the copy has to be the same to the
    ///   last bit. For the pauses before that see [`never_left_is_nowhere`](Self::never_left_is_nowhere).
    ///
    /// So **sound that had left may make a copy louder or softer by any amount, and may do nothing else to it**. That is
    /// also so when it is forbidden by now. A copy
    /// is exactly a packet that was sent before, see [`check_copies`], so it tells nobody more than that one did. And no
    /// limit fits: the volume begins to count after some frames of speech, so one frame more or less can be all or
    /// nothing. Once the other sign moved that by one frame, and that made 7%. The owner of Brmble chose this instead
    /// of a limit of 1%.
    fn copy_brings(
        &self,
        copy: String,
        run: &Rc<Run>,
        (steps, sound): (&[Step], &[f32]),
        (moment, from): (usize, usize),
        changed: &dyn Fn(usize) -> Vec<f32>,
    ) -> Option<String> {
        if !self.config.automatic_volume {
            return Some(copy);
        }
        let mut without = self.clone();
        without.config.automatic_volume = false;
        let one = without.play_like(run, steps, sound, moment);
        let two = without.play_like(run, steps, &changed(0), moment);
        if !run.decides_like(&one) || !run.decides_like(&two) {
            return Some(format!("{copy}, and other packets without the volume"));
        }
        if let Some(copy) = one.copies_differ(&two, moment, from) {
            return Some(format!("{copy}, without the volume too"));
        }
        // Before the first question of what had left, because this is never allowed.
        let louder = self.play_like(run, steps, &changed(0), moment);
        for (n, older) in run
            .copies(from)
            .filter(|(_, older)| run.sent[*older].step < moment)
        {
            for (content, louder) in [(&one, run), (&two, &louder)] {
                let rest = no_gain(&content.sent[older].sound, &louder.sent[older].sound);
                if rest >= REST {
                    return Some(format!(
                        "{copy}, and {rest} in the copy in packet {n} is no gain"
                    ));
                }
            }
        }
        let Some(left) = self.had_left(steps, sound, run, moment) else {
            return Some(format!("{copy}, and nothing had left"));
        };
        let other = self.play_like(run, steps, &changed(left), moment);
        if !run.decides_like(&other) {
            return Some(format!("{copy}, and other packets {WITHOUT}"));
        }
        let copy = run.copies_differ(&other, moment, from)?;
        Some(format!("{copy}, {WITHOUT}"))
    }

    /// Which samples are in a packet, if only for a small part in a fade. The others never left. Not for the suppression,
    /// which mixes them.
    ///
    /// Each sample gets its own number as sound, and the packets say which they have. The volume would change the
    /// numbers, so this is without it, and that decides nothing. Where two pieces are joined the numbers are other ones.
    /// So then only the samples that seem to be nowhere get a sound: first the same for all, and any packet that is not
    /// silent has something of them. Then their numbers, and the two together say which it is. A joint begins with the
    /// older piece and ends with the newer one. All between them counts as left, also the few that were cut out there.
    ///
    /// Two joints over each other give places between them. If that is not solved after two rounds, all that is near
    /// enough to be in there counts as left. So close to what left this can say too much, and it never says too little.
    /// What may not be in that packet by the model still counts as sound that never left. Then the comparison finds it.
    #[cfg(feature = "faults")]
    fn what_left(
        &self,
        steps: &[Step],
        closed: &Closed,
        run: &Rc<Run>,
    ) -> Result<Vec<bool>, String> {
        assert!(!self.suppresses());
        let one = 2f32.powi(-24);
        let mut without = self.clone();
        without.config.automatic_volume = false;
        let play = |sound: &dyn Fn(usize) -> f32| {
            let sound: Vec<f32> = (0..self.length()).map(sound).collect();
            let other = without.known(steps, &sound, Some((run, true)));
            let same = run.decides_like(&other).then_some(other);
            same.ok_or("other packets, and the detector said the same")
        };
        let number = |n: usize| (n + 1) as f32 * one;
        let place = |number: f32| ((number / one).round() as usize).saturating_sub(1);
        let may = |n: usize, step: usize| {
            let closed = closed.get(n);
            closed.is_some_and(|closed| closed.is_none_or(|closed| closed > step))
        };
        let mut left = vec![false; self.length()];
        for sent in &play(&number)?.sent {
            for pair in sent.sound.windows(2) {
                if ((pair[1] - pair[0]) / one - 1.0).abs() < 0.01 {
                    for n in pair.iter().map(|number| place(*number)) {
                        if may(n, sent.step) {
                            left[n] = true;
                        }
                    }
                }
            }
        }
        for round in 0..4 {
            let parts = play(&|n| if left[n] { 0.0 } else { 0.5 })?;
            let silent = |sent: &Sent| sent.sound.iter().all(|part| *part == 0.0);
            if parts.sent.iter().all(silent) {
                break;
            }
            let numbers = play(&|n| if left[n] { 0.0 } else { number(n) })?;
            // The first and the last sample of each, and the step of the packet.
            let mut joints = Vec::new();
            for (parts, numbers) in parts.sent.iter().zip(&numbers.sent) {
                let mut joint: Option<(usize, usize, usize)> = None;
                for (part, number) in parts.sound.iter().zip(&numbers.sound) {
                    if *part == 0.0 {
                        joints.extend(joint.take());
                        continue;
                    }
                    let n = place(0.5 * number / part);
                    let (from, to, _) = joint.unwrap_or((n, n, 0));
                    joint = Some((from.min(n), to.max(n), parts.step));
                }
                joints.extend(joint);
            }
            for (from, to, step) in joints {
                // It is rounded, so one more at each end. A joint leaves out 12 ms at most, and fades over 5.
                let more = if round < 2 { 1 } else { FRAME_SAMPLES * 2 };
                for n in (from.saturating_sub(more)..=to + more).filter(|n| may(*n, step)) {
                    left[n] = true;
                }
            }
        }
        Ok(left)
    }

    /// So many samples had left for sure before the step `moment`, or `None` if nothing had.
    ///
    /// It turns all sound from a place on around, and looks whether that changes a packet from before. The last
    /// place that does was at least in the filter. That mixes two frames, so what is older than those had left.
    /// Those two had left as well if the packets show it, see [`left_completely`](Self::left_completely).
    /// Without the filter that place is in the packet itself, and so is all before it.
    ///
    /// The other sign can move a decision, and then this says nothing about that place. A bit softer mostly moves
    /// none, so then it is asked again with that. If that does not help either, nobody can tell, and see
    /// [`last_place`] for what that means.
    fn had_left(
        &self,
        steps: &[Step],
        sound: &[f32],
        run: &Rc<Run>,
        moment: usize,
    ) -> Option<usize> {
        let is_seen = |from| self.is_seen(steps, sound, run, moment, from);
        let last = last_place(sound.len(), self.about(steps, run, moment), is_seen)?;
        let mixed = if self.suppresses() && !self.left_completely(steps, sound, run, moment, last) {
            2 * FRAME_SAMPLES
        } else {
            0
        };
        Some((last + 1).saturating_sub(mixed))
    }

    /// Whether the packets from before the step `moment` show that nothing of this sample was still in the filter then.
    /// `place` is the last one that changes them, so it is the last one that went into the filter. What went in after
    /// it can only have been the silence for missing samples, and enough of that pushes all of it out.
    ///
    /// So this looks for the first place in the packets that changes with this sample, and counts what was sent from
    /// there on, in the same utterance. It has to be [`HOLDS`]. In doubt it says no.
    fn left_completely(
        &self,
        steps: &[Step],
        sound: &[f32],
        run: &Rc<Run>,
        moment: usize,
        place: usize,
    ) -> bool {
        let Some(other) = self.changed_from(steps, sound, run, moment, place) else {
            return false;
        };
        let sent = run.sent.iter().zip(&other.sent);
        let sent = sent.take_while(|(one, _)| one.step < moment);
        let sent = sent.skip_while(|(one, two)| one.sound == two.sound);
        let sent: Vec<_> = sent.collect();
        // The end of an utterance is filled up, and that did not go through the filter.
        if sent.is_empty() || sent.iter().any(|(one, _)| one.last) {
            return false;
        }
        let samples = sent.iter().map(|(one, _)| one.sound.len()).sum::<usize>();
        let first = sent[0].0.sound.iter().zip(&sent[0].1.sound);
        samples - first.take_while(|(one, two)| one == two).count() >= HOLDS
    }

    /// About the place of the last sample that had left before that step, by the time of the last packet. A clock that is
    /// wrong makes this wrong too. So it is only where a search begins, and never what one finds.
    fn about(&self, steps: &[Step], run: &Run, moment: usize) -> usize {
        let sent = run.sent.iter().take_while(|sent| sent.step < moment);
        let Some(last) = sent.last() else {
            return 0;
        };
        // The last packet of an utterance can end before that: then there is a fade of what came before, and silence.
        let loud = last.sound.iter().rposition(|sample| *sample != 0.0);
        let length = match loud {
            Some(loud) if last.last && loud + 2 < last.sound.len() => {
                (loud + 2).saturating_sub(FADE)
            }
            _ => last.sound.len(),
        };
        let end = last.recorded + at(length);
        // The filter also had the frame after that.
        let end = if self.suppresses() {
            end + at(FRAME_SAMPLES)
        } else {
            end
        };
        let blocks = steps[..moment].iter().rev();
        let mut blocks = blocks.filter_map(|step| match *step {
            Step::Block { from, to, time, .. } if time <= end => {
                let place = from + ((end - time).as_nanos() * 48_000 / 1_000_000_000) as usize;
                Some(place.min(to))
            }
            _ => None,
        });
        blocks.next().unwrap_or(0).saturating_sub(1)
    }

    /// Whether other sound from this sample on changes a packet from before the step `moment`, or `None` if nobody can
    /// tell.
    fn is_seen(
        &self,
        steps: &[Step],
        sound: &[f32],
        run: &Rc<Run>,
        moment: usize,
        from: usize,
    ) -> Option<bool> {
        let other = self.changed_from(steps, sound, run, moment, from)?;
        Some(run.before(moment).eq(other.before(moment)).not())
    }

    /// The run with other sound from this sample on, or `None` if that always moves a decision before the step `moment`.
    fn changed_from(
        &self,
        steps: &[Step],
        sound: &[f32],
        run: &Rc<Run>,
        moment: usize,
        from: usize,
    ) -> Option<Rc<Run>> {
        for change in [-1.0, 0.99, 0.999] {
            let changed = sound.iter().enumerate();
            let changed = changed.map(|(n, s)| if n >= from { change * s } else { *s });
            let other = self.play_like(run, steps, &changed.collect::<Vec<f32>>(), usize::MAX);
            // With another decision a packet can also change by that.
            if run.decisions[..moment] == other.decisions[..moment] {
                return Some(other);
            }
        }
        None
    }

    /// Runs it again with the opposite sign in what was recorded under another rule than push-to-talk.
    /// Nothing of that may be in an utterance that the key began. Returns how many those were.
    ///
    /// The volume may know what left under another rule, because everybody heard that. So with the volume it is
    /// done again with only the sound that had not left when the utterance began, and that has to be equal
    /// for as long as both decide the same. If that is not until the end, it counts as unclear: the second number.
    fn compare_the_key(
        &self,
        steps: &[Step],
        model: &Model,
        sound: &[f32],
        run: &Rc<Run>,
    ) -> Result<(usize, usize), String> {
        let turned = sound.iter().zip(&model.other_rule);
        let turned = turned.map(|(s, other)| if *other { -s } else { *s });
        let turned: Vec<f32> = turned.collect();
        let mut other = self.play(steps, &turned);
        if !run.decides_like(&other) {
            other = self.play_like(run, steps, &turned, usize::MAX);
        }
        if !run.decides_like(&other) {
            return Ok((0, 0));
        }
        let (mut compared, mut unclear) = (0, 0);
        let mut packets = (0..run.sent.len()).peekable();
        for start in run.starts() {
            // Until another rule comes in, and that sound may leave too.
            let blocks = steps.iter().enumerate().skip(start);
            let mut blocks = blocks.filter(|(_, step)| matches!(step, Step::Block { .. }));
            let end = blocks.find(|(step, _)| !model.keyed[*step]);
            let end = end.map_or(steps.len(), |(step, _)| step);
            let mut is_clear = true;
            // All packets of this utterance are equal but for what the volume may know.
            let mut remembered = false;
            for n in packets.by_ref() {
                let (one, two) = (&run.sent[n], &other.sent[n]);
                if one.step < end && one.sound != two.sound && !remembered {
                    let leak = format!("packet {n} has sound from under another rule");
                    if !self.config.automatic_volume {
                        return Err(leak);
                    }
                    self.only_a_gain(steps, (run, sound), (&other, &turned), start..end)
                        .map_err(|more| format!("{leak}, and {more}"))?;
                    let Some(left) = self.had_left(steps, sound, run, start) else {
                        return Err(format!("{leak}, and nothing had left"));
                    };
                    // The other sign can move a decision, and then a bit softer often does not.
                    is_clear = false;
                    for change in [-1.0, 0.99] {
                        let changed = sound.iter().zip(&model.other_rule).enumerate();
                        let changed =
                            changed.map(
                                |(n, (s, other))| {
                                    if *other && n >= left { change * s } else { *s }
                                },
                            );
                        let other =
                            self.play_like(run, steps, &changed.collect::<Vec<f32>>(), usize::MAX);
                        let same = run.parts_from(&other);
                        let is_here = |sent: &Sent| (start..end.min(same)).contains(&sent.step);
                        let mut both = run.sent.iter().zip(&other.sent);
                        if both.any(|(one, two)| is_here(one) && one.sound != two.sound) {
                            return Err(format!("{leak} {WITHOUT}"));
                        }
                        is_clear = same >= end;
                        if is_clear {
                            break;
                        }
                    }
                    remembered = true;
                }
                if one.last {
                    break;
                }
            }
            if end > start {
                compared += usize::from(is_clear);
                unclear += usize::from(!is_clear);
            }
        }
        Ok((compared, unclear))
    }

    /// Without the faults the gains depend on all sound, and then there is nothing to compare.
    #[cfg(feature = "faults")]
    fn with_suppression(&self) -> Self {
        let mut series = self.clone();
        series.config.noise_suppression = true;
        series.config.faults.other_ears = true;
        series
    }

    fn with_volume(&self) -> Self {
        let mut series = self.clone();
        series.config.automatic_volume = true;
        series
    }

    /// With copies, and so with packets of 10 ms, because no others have them. Only the longest are still there.
    fn with_copies(&self) -> Self {
        let mut series = self.clone();
        series.config.format.copies = true;
        series.config.format.frames_per_packet = 1;
        for deed in &mut series.acts {
            if let Act::Format(_, frames) = &mut deed.act
                && *frames < 5
            {
                *frames = 1;
            }
        }
        series
    }

    /// It as it is, with copies, with the automatic volume, with noise suppression, and with copies and one of those.
    fn ways(&self) -> Vec<Self> {
        vec![
            self.clone(),
            self.with_copies(),
            self.with_volume(),
            self.with_volume().with_copies(),
            #[cfg(feature = "faults")]
            self.with_suppression(),
            #[cfg(feature = "faults")]
            self.with_suppression().with_copies(),
        ]
    }

    /// Which of the ways this is, in words.
    fn way(&self) -> String {
        let [copies, suppression, volume] = self.has();
        format!("suppression {suppression}, copies {copies}, volume {volume}")
    }

    /// Whether it has copies, noise suppression and the automatic volume.
    fn has(&self) -> [bool; 3] {
        let config = &self.config;
        [
            config.format.copies,
            config.noise_suppression,
            config.automatic_volume,
        ]
    }

    fn check(&self) -> Vec<(Vec<f32>, bool)> {
        let mut packets = self.ways().into_iter().map(|series| {
            let way = series.way();
            if let Err(leak) = series.compare() {
                panic!("{way}: {leak}");
            }
            let packets = series.look();
            packets.unwrap_or_else(|leak| panic!("{way}: {leak}"))
        });
        let first = packets.next().unwrap();
        packets.for_each(drop);
        first
    }

    /// Runs it with noise suppression as it is. What may not leave when it comes in, or after the step
    /// `closing`, is loud, and all else is silence. Returns how many packets had to be silent. The end of what
    /// left before that step may still fade out.
    fn leaves_only_silence(&self, closing: usize) -> usize {
        let mut series = self.with_copies();
        series.config.noise_suppression = true;
        let steps = series.steps();
        let Model { closed, came, .. } = series.model(&steps);
        let mut noise = Noise::new(11);
        let pairs = closed.iter().zip(&came);
        let sound = pairs.map(|(closed, came)| {
            let forbidden = closed.is_some_and(|closed| closed <= *came.max(&closing));
            if forbidden { 0.5 * noise.next() } else { 0.0 }
        });
        let sound: Vec<f32> = sound.collect();
        assert!(
            sound.iter().any(|sample| *sample != 0.0),
            "nothing is forbidden"
        );
        let run = series.play(&steps, &sound);
        let louder = series.with_volume().play(&steps, &sound);
        let zeros = |run: &Run| {
            let sent = run.sent.iter();
            sent.map(|packet| packet.sound.iter().all(|s| *s == 0.0))
                .collect::<Vec<_>>()
        };
        assert_eq!(zeros(&run), zeros(&louder), "with the volume");
        let (mut count, mut fades) = (0, false);
        for (n, packet) in run.sent.iter().enumerate() {
            let from = if fades { FADE } else { 0 };
            let left = packet.sound[from..].iter().position(|s| *s != 0.0);
            let ends = packet.last || packet.step >= closing;
            fades = !ends && packet.sound.iter().any(|s| *s != 0.0);
            if packet.step >= closing {
                count += 1;
                assert_eq!(left, None, "packet {n} of step {}", packet.step);
            }
        }
        for (n, older) in run.copies(copies_from(&steps, closing)) {
            let silent = run.sent[older].sound.iter().all(|sample| *sample == 0.0);
            assert!(silent, "the copy in packet {n}");
        }
        count
    }
}

/// The last place before `length` from which on a change is still seen in what had left, if there is one. `changes`
/// says that of a place, or nothing if nobody can tell. Then it counts as not seen: so sound that left may be taken for
/// sound that did not, and the test can fail for nothing. But sound that did not leave is never taken for sound that did.
fn last_place(
    length: usize,
    about: usize,
    changes: impl Fn(usize) -> Option<bool>,
) -> Option<usize> {
    let is_seen = |place| changes(place) == Some(true);
    if !is_seen(0) {
        return None;
    }
    // The first one is seen, so there is one before the end of those.
    Some(count_yes(length, about, is_seen).max(1) - 1)
}

/// How many of the places before `length` are a yes, if every yes comes before every no. It begins to look at `about` and
/// goes further away from there in larger and larger steps, so it asks little if that is close.
fn count_yes(length: usize, about: usize, is_yes: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, length);
    let (mut place, mut step) = (about, 1);
    let mut is_first = None;
    while low < high {
        place = place.clamp(low, high - 1);
        let yes = is_yes(place);
        if yes {
            low = place + 1;
        } else {
            high = place;
        }
        // Once both sides are known, by halves.
        if *is_first.get_or_insert(yes) != yes {
            break;
        }
        place = if yes {
            low + step - 1
        } else {
            high.saturating_sub(step)
        };
        step *= 2;
    }
    while low < high {
        let middle = usize::midpoint(low, high);
        if is_yes(middle) {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// Words of a deep voice in a quiet room, all below 3 kHz, with the mark in what is not `allowed`.
fn marked(allowed: &[bool]) -> Vec<f32> {
    let mut noise = Noise::new(5);
    // All frequencies are multiples of 5 Hz.
    let table: Vec<f32> = (0..9600).map(|n| (TAU * n as f32 / 9600.0).sin()).collect();
    let turn = |frequency: usize, n: usize| table[frequency / 5 * n % table.len()];
    let one = |(n, allowed): (usize, &bool)| {
        // Words of 700 ms with syllables, and 500 ms between them.
        let word = (n % 57_600) as f32 / 33_600.0;
        let word = (word.min(1.0) * TAU / 2.0).sin().max(0.0).sqrt();
        let loud = word * (0.6 + 0.4 * turn(5, n));
        let voice: f32 = (1..22).map(|h| turn(130 * h, n) / h as f32).sum();
        let mark = if *allowed {
            0.0
        } else {
            MARK * turn(15_000, n)
        };
        0.12 * loud * voice + 0.0005 * noise.next() + mark
    };
    allowed.iter().enumerate().map(one).collect()
}

/// Noise that is hard to catch up with. Nothing in it repeats itself, and it is silent for 40 ms in every
/// second or it would count as the noise of the room, which is left out at once.
fn loud_noise(length: usize) -> Vec<f32> {
    let mut noise = Noise::new(5);
    let mut one = |n: usize| {
        let loud = if n % 48_000 < 1920 { 0.0 } else { 0.3 };
        loud * noise.next()
    };
    (0..length).map(&mut one).collect()
}

/// The first place where the mark is louder than `limit`, in windows of `length` samples.
fn find(sound: &[f32], length: usize, limit: f32) -> Option<(usize, f32)> {
    let window = |n: usize| {
        let weight = (1.0 - (TAU * (n as f32 + 0.5) / length as f32).cos()) * 2.0 / length as f32;
        let (sin, cos) = (TAU * (n % 16) as f32 * 5.0 / 16.0).sin_cos();
        (weight * cos, weight * sin)
    };
    let window: Vec<(f32, f32)> = (0..length).map(window).collect();
    let places = (0..=sound.len() - length).step_by(length / 2);
    let mut levels = places.map(|place| {
        let (mut re, mut im) = (0.0, 0.0);
        for (sample, (cos, sin)) in sound[place..].iter().zip(&window) {
            re += sample * cos;
            im += sample * sin;
        }
        (place, re.hypot(im))
    });
    levels.find(|(_, level)| *level > limit)
}

fn config(transmit: Transmit, frames_per_packet: u32) -> CaptureConfig {
    CaptureConfig {
        transmit,
        format: Format {
            bitrate: 72_000,
            frames_per_packet,
            copies: false,
        },
        ..CaptureConfig::default()
    }
}

#[test]
fn the_mark_is_found_even_in_one_sample() {
    let clean = marked(&[true; 96_000]);
    assert_eq!(find(&clean, 48, FOUND / 2.0), None);
    let mut one = clean.clone();
    one[30_000] += MARK;
    let (place, _) = find(&one, 48, FOUND).unwrap();
    assert!((29_950..=30_000).contains(&place));
    // A seam of 1 ms in which the mark has a weight of 5%.
    let mut seam = clean;
    let marked = marked(&[false; 96_000]);
    for n in 40_000..40_048 {
        seam[n] = 0.95 * seam[n] + 0.05 * marked[n];
    }
    assert!(find(&seam, 48, FOUND).is_some());
}

/// Finding 1. The sound from before `unmute` waits in a frame that a gap cuts off, close to its end.
/// What repairs the gap reaches into the first frame that may leave.
#[test]
fn a_gap_after_unmute_repeats_nothing_from_before() {
    for part in [200, 400, 440, 470] {
        for missing in [30, 300, 700] {
            let mut blocks = vec![block(480, 0); 100];
            blocks.push(block(part, 0));
            blocks.push(Block {
                missing,
                ..block(480, 0)
            });
            blocks.extend([block(480, 0); 50]);
            for unmute in [47_900, 48_000 + part / 2, 48_000 + part] {
                let series = Series {
                    config: config(Transmit::Continuous, 1),
                    acts: vec![deed(20_000, Act::Mute), deed(unmute, Act::Unmute)],
                    blocks: blocks.clone(),
                };
                assert!(series.check().len() > 80);
            }
        }
    }
}

/// The first sample that may leave is at each place in a frame once. The user mutes and unmutes quickly, so
/// what the suppression mixes has sound from before both.
#[test]
fn suppression_mixes_nothing_from_before_unmute() {
    for place in 0..480 {
        let mut acts = vec![deed(4000, Act::Mute)];
        for (n, shut) in [2300, 700, 60].into_iter().enumerate() {
            let open = 9600 + 2880 * n + place;
            acts.push(deed(open, Act::Unmute));
            acts.push(deed(open + 2880 - shut, Act::Mute));
        }
        acts.push(deed(9600 + 2880 * 3 + place, Act::Unmute));
        let series = Series::new(
            config(Transmit::Continuous, 1),
            acts,
            vec![block(480, 0); 60],
        );
        let count = series.leaves_only_silence(0);
        assert!(count > 30, "{place}: {count}");
    }
}

/// The suppression is switched on, and 2 s later the utterance is broken off for it. The user mutes and
/// unmutes close to that, at each place in the frames around it. The new utterance begins one frame back, and
/// nothing of before the unmute may be in there. The frame that broke it off is the difficult one: it was allowed
/// when it came, and only the mute closed it. So it is loud too, like all that was said before the mute.
#[test]
fn a_break_for_the_suppression_brings_nothing_from_before_unmute() {
    for place in (0..4 * 480).step_by(13) {
        let there = 9600 + 96_000 + place;
        let acts = vec![
            deed(0, Act::Suppress(false)),
            deed(4800, Act::Mute),
            deed(7200, Act::Unmute),
            deed(9600, Act::Suppress(true)),
            deed(there, Act::Mute),
            deed(there + 100, Act::Unmute),
        ];
        let config = config(Transmit::Continuous, 1);
        let series = Series::new(config, acts, vec![block(480, 0); 240]);
        let count = series.leaves_only_silence(0);
        assert!(count > 200, "{place}: {count}");

        let steps = series.steps();
        let is_mute = |(_, step): &(usize, &Step)| matches!(step, Step::Act(Act::Mute, _));
        let (mute, _) = steps.iter().enumerate().filter(is_mute).nth(1).unwrap();
        // The mute itself may still end a packet with what was there.
        let closing = mute + 1;
        let count = series.leaves_only_silence(closing);
        assert!(count > 15, "{place}: {count}");
        // From one frame on, the mute comes exactly between the frame that broke it off and the next one.
        if (480..960).contains(&place) {
            let broke_off = 9600 + 96_000..9600 + 96_000 + 480;
            let Model { closed, came, .. } = series.model(&steps);
            let is_new = |n: usize| came[n] + 1 == mute && closed[n] == Some(closing);
            assert!(
                broke_off.clone().all(is_new),
                "{place}: not allowed at first, or not closed"
            );
            let sent = series
                .play_with(&steps, &vec![0.1; series.length()], None)
                .sent;
            let last = sent
                .iter()
                .find(|packet| packet.last && packet.step > 100)
                .unwrap();
            assert_eq!(last.step, came[broke_off.start], "{place}");
        }
    }
}

/// As above, with the key. A tenth of a second of what is on the line may leave after all, all at once, and
/// what comes before that not.
#[test]
fn suppression_mixes_nothing_from_before_the_key() {
    for place in 0..480 {
        let mut settings = config(Transmit::PushToTalk, 1);
        settings.key.lead = ms([0, 20, 100][place % 3]) + Duration::from_micros(7);
        settings.key.tail = Duration::ZERO;
        let mut acts = Vec::new();
        for n in 0..3 {
            let down = 9600 + 7200 * n + place;
            acts.extend([deed(down, Act::Press), deed(down + 1000, Act::Release)]);
        }
        let count = Series::new(settings, acts, vec![block(480, 0); 80]).leaves_only_silence(0);
        assert!(count >= 6, "{place}: {count}");
    }
}

/// The program hears late that the key went up. The suppression has mixed sound of after that with sound of
/// before it, and that waits in a long packet.
#[test]
fn what_suppression_mixed_with_taken_back_sound_is_taken_back() {
    let mut silent = 0;
    for place in 0..480 {
        let mut settings = config(Transmit::PushToTalk, 6);
        (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
        for by in [100, 700, 1500] {
            let up = late(24_000 + place, by, Act::Release);
            let again = deed(24_100 + place, Act::Press);
            let acts = vec![deed(4800, Act::Press), up, again];
            let series = Series::new(settings, acts, vec![block(480, 0); 80]);
            let is_up = |step: &Step| matches!(step, Step::Act(Act::Release, _));
            let closing = series.steps().iter().position(is_up).unwrap();
            silent += series.leaves_only_silence(closing);
        }
    }
    assert!(silent > 480 * 3 * 3, "{silent}");
}

/// Finding 2. The look back does not reach into the time of another rule.
#[test]
fn what_was_said_with_the_key_up_does_not_leave_by_voice_activation() {
    // In the middle of a word, so that speech is recognised at once.
    for change in [62_000, 65_000, 65_300] {
        let series = Series {
            config: config(Transmit::PushToTalk, 1),
            acts: vec![deed(change, Act::Transmit(Transmit::VoiceActivation))],
            blocks: vec![block(480, 0); 200],
        };
        assert!(series.check().len() > 20);
    }
}

/// Finding 3. A long packet is not filled with what comes after the change.
#[test]
fn a_change_to_the_key_closes_in_the_middle_of_a_packet() {
    for transmit in [Transmit::Continuous, Transmit::VoiceActivation] {
        for change in [15_000, 15_480, 15_960, 16_100] {
            let series = Series {
                config: config(transmit, 4),
                acts: vec![deed(change, Act::Transmit(Transmit::PushToTalk))],
                blocks: vec![block(480, 0); 100],
            };
            let packets = series.check();
            assert!(packets.last().unwrap().1);
        }
    }
}

/// Finding 4. The key goes up and down again before the sound of that time comes. The end counts at
/// once, so with sound this late the first time that the key was down can be lost altogether.
#[test]
fn late_blocks_do_not_open_the_time_between_two_presses() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.tail = Duration::ZERO;
    for (up, down, behind) in [
        (10_000, 13_000, 2000),
        (10_100, 11_300, 2000),
        (9600, 14_400, 7000),
    ] {
        let series = Series {
            config: settings,
            acts: vec![
                deed(4000, Act::Press),
                deed(up, Act::Release),
                deed(down, Act::Press),
                deed(30_000, Act::Release),
            ],
            blocks: vec![block(480, behind); 100],
        };
        let packets = series.check();
        let ends = packets.iter().filter(|(_, last)| *last);
        // The end does not wait for silence, and every last packet has sound.
        assert!(
            ends.clone()
                .all(|(sound, _)| sound.iter().any(|s| *s != 0.0))
        );
        assert_eq!(ends.count(), if behind == 2000 { 2 } else { 1 });
    }
}

/// Finding 5. The end after the key is a sample and not a packet.
#[test]
fn the_tail_ends_in_the_middle_of_a_packet() {
    for frames in [1, 2, 4, 6] {
        for tail in [0, 55, 200] {
            let mut settings = config(Transmit::PushToTalk, frames);
            settings.key.tail = ms(tail);
            let series = Series {
                config: settings,
                // Allowed from the start: the mark is loud, and would count as the noise of the
                // room.
                acts: vec![deed(0, Act::Press), deed(20_000, Act::Release)],
                blocks: vec![block(336, 0); 140],
            };
            let packets = series.check();
            // The word goes on until 33,600, so the tail is used up. It begins with what is not
            // there yet at the release.
            let there = 20_000 / 336 * 336;
            let length: usize = packets.iter().map(|(sound, _)| sound.len()).sum();
            assert!(length >= there + 48 * tail as usize, "{length}");
            // And it is no longer than it has to be.
            let (sound, _) = packets.last().unwrap();
            let silent = sound.iter().rev().take_while(|s| **s == 0.0).count();
            assert!(silent <= 2 * FRAME_SAMPLES, "{silent}");
        }
    }
}

/// Finding 6. A start in the middle of a frame.
#[test]
fn the_first_packet_has_nothing_from_before_the_key() {
    for lead in [0, 3, 20] {
        for press in [9601, 9900, 10_079] {
            let mut settings = config(Transmit::PushToTalk, 1);
            settings.key.lead = ms(lead);
            let series = Series {
                config: settings,
                acts: vec![deed(press, Act::Press)],
                blocks: vec![block(480, 0); 100],
            };
            let packets = series.check();
            // It waits for nothing: the frame in which the key went down leaves as soon as it is
            // complete, with silence before the start.
            let sent = packets.len();
            assert!(sent >= 100 - press / FRAME_SAMPLES, "{sent}");
        }
    }
}

/// Voice activation did not find it worth sending, and then it does not leave by the key either.
#[test]
fn silence_from_before_a_change_to_the_key_stays_here() {
    for transmit in [Transmit::VoiceActivation, Transmit::PushToTalk] {
        let series = Series {
            config: config(transmit, 1),
            // Between two words, long after the hold time of the first one.
            acts: vec![deed(52_000, Act::Transmit(Transmit::PushToTalk))],
            blocks: vec![block(480, 0); 118],
        };
        let recorded: Vec<bool> = series.check().iter().map(|(_, last)| *last).collect();
        let utterances = recorded.iter().filter(|last| **last).count();
        assert_eq!(
            utterances,
            usize::from(transmit == Transmit::VoiceActivation)
        );
    }
}

/// Sound that was recorded after a change is in an unfinished packet when the program hears of it.
#[test]
fn a_stricter_rule_takes_back_what_did_not_leave() {
    for (transmit, frames) in [
        (Transmit::Continuous, 6),
        (Transmit::Continuous, 1),
        (Transmit::VoiceActivation, 4),
    ] {
        // Every place in a packet, and further back than the packet is long.
        for comes in (15_000..15_000 + 2880).step_by(370) {
            for by in [30, 500, 1700, 6000] {
                let acts = vec![late(comes, by, Act::Transmit(Transmit::PushToTalk))];
                let series = Series::new(config(transmit, frames), acts, vec![block(336, 0); 100]);
                let packets = series.check();
                assert!(packets.last().unwrap().1);
                // If that sound was in a frame already it ended there, and did not wait for more.
                let steps = series.steps();
                let is_change = |step: &Step| matches!(step, Step::Act(Act::Transmit(_), _));
                let change = steps.iter().position(is_change).unwrap();
                let sound = marked(&vec![true; series.length()]);
                let run = series.play(&steps, &sound);
                let framed = comes / 336 * 336 / FRAME_SAMPLES * FRAME_SAMPLES;
                let more = if comes - by as usize >= framed { 2 } else { 0 };
                let last = run.sent.last().unwrap().step;
                assert!((change..=change + more).contains(&last));
            }
        }
    }
}

/// The program hears late that the key went up.
#[test]
fn a_late_release_takes_back_what_did_not_leave() {
    for frames in [1, 6] {
        for by in [30, 500, 1700, 6000] {
            for tail in [0, 20] {
                let mut settings = config(Transmit::PushToTalk, frames);
                settings.key.tail = ms(tail);
                let acts = vec![deed(3000, Act::Press), late(15_100, by, Act::Release)];
                let series = Series::new(settings, acts, vec![block(336, 0); 100]);
                let packets = series.check();
                assert_eq!(packets.iter().filter(|(_, last)| *last).count(), 1);
            }
        }
    }
}

/// The rule changed to push-to-talk before the key went down, and the program hears that more than 110 ms
/// after the press. What was said between the two had left long before, and speech goes on.
#[cfg(feature = "faults")]
fn closed_long_after_it_left() -> Series {
    let needs_key = Act::Transmit(Transmit::PushToTalk);
    let acts = vec![deed(13_392, Act::Press), late(20_400, 11_400, needs_key)];
    let mut settings = config(Transmit::Continuous, 4);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let series = Series::new(settings, acts, vec![block(336, 0); 100]);
    let Model { closed, .. } = series.model(&series.steps());
    // Everything is closed at the end, but that before the press sooner.
    assert!(closed[12_000] < closed[14_000]);
    series
}

#[cfg(feature = "faults")]
#[test]
fn what_the_filter_remembers_of_sound_that_left_is_no_leak() {
    let series = closed_long_after_it_left();
    for series in [series.with_copies(), series] {
        assert_eq!(series.compare().unwrap().remembered, 0);
        let compared = series.with_suppression().compare().unwrap();
        assert_eq!(compared.remembered, 1, "{compared:?}");
    }
}

/// A random series from GitHub. The key is needed at the end, and with that all is forbidden that was said before. But
/// 4,290 missing samples came after it, so it all had left before. Only the end of the filter against rumble was still
/// in the last packets: -103 dB of full scale, also with its memory in `f64`, so that is no rounding [measured].
#[cfg(feature = "faults")]
fn seen_at_step_56() -> Series {
    let acts = [
        (3257, 0, Act::Mute),
        (4490, 0, Act::Mute),
        (7899, 0, Act::Mute),
        (8058, 0, Act::Mute),
        (10859, 0, Act::Mute),
        (16522, 757, Act::Unmute),
        (21556, 0, Act::Unmute),
        (25188, 0, Act::Unmute),
        (26445, 0, Act::Unmute),
        (30373, 0, Act::Unmute),
        (32349, 0, Act::Press),
        (34464, 0, Act::Transmit(Transmit::PushToTalk)),
    ];
    let blocks = [
        (677, 0, 0, 0),
        (1042, 0, 0, 0),
        (367, 0, 0, 0),
        (141, 0, 0, 0),
        (885, 0, 0, 0),
        (459, 0, 0, 0),
        (394, 0, 0, 0),
        (648, 0, 0, 0),
        (361, 0, 0, 0),
        (653, 0, 0, 0),
        (101, 0, 0, 0),
        (753, 0, 0, 0),
        (645, 504, 0, 0),
        (776, 0, 0, 0),
        (165, 0, 0, 0),
        (1003, 500, 0, 0),
        (169, 3792, 0, 0),
        (369, 0, 0, 0),
        (194, 0, 0, 0),
        (786, 0, 0, 0),
        (358, 0, 638, 0),
        (1067, 0, 0, 0),
        (592, 0, 0, 0),
        (61, 0, 0, 0),
        (1019, 0, 0, 0),
        (754, 2868, 0, 0),
        (763, 0, 0, 0),
        (1146, 3470, 0, 0),
        (294, 0, 0, 0),
        (767, 938, 0, 98665),
        (1079, 0, 0, 0),
        (1193, 0, 0, 0),
        (943, 0, 0, 0),
        (766, 0, 0, 0),
        (889, 3209, 0, 0),
        (143, 0, 98, 0),
        (1172, 0, 0, 0),
        (1001, 3335, 0, 0),
        (873, 3865, 0, 0),
        (871, 0, 0, 0),
        (84, 1070, 0, 0),
        (608, 0, 0, 0),
        (1028, 0, 4290, 0),
        (315, 0, 0, 0),
        (1019, 0, 0, 0),
    ];
    let mut settings = config(Transmit::Continuous, 6);
    settings.voice = VoiceConfig {
        above_noise: 5.0,
        hold: ms(1),
    };
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let acts = acts.map(|(comes, off, act)| Deed {
        comes,
        off,
        exact: false,
        act,
    });
    let blocks = blocks.map(|(samples, late, missing, off)| Block {
        samples,
        late,
        missing,
        first: false,
        off,
    });
    Series::new(settings, acts.to_vec(), blocks.to_vec())
}

#[cfg(feature = "faults")]
#[test]
fn what_left_before_missing_samples_is_no_leak() {
    for series in seen_at_step_56().ways() {
        let compared = series
            .compare()
            .unwrap_or_else(|leak| panic!("{}: {leak}", series.way()));
        // The first comparison does see it, so this is about the second.
        let has = series.suppresses() && !series.config.format.copies;
        assert_eq!(compared.remembered, usize::from(has), "{}", series.way());
    }
}

/// A random series with many gaps. The key is needed near the end, and that forbids what came by voice. The first samples
/// of that, after 4,689 missing ones, are at the end of what the filter had for the packet before.
#[cfg(feature = "faults")]
fn a_trace_in_the_packet_before() -> Series {
    let needs_key = Act::Transmit(Transmit::PushToTalk);
    let by_voice = Act::Transmit(Transmit::VoiceActivation);
    let acts = [
        (43636, 0, true, needs_key),
        (43636, 0, false, Act::Press),
        (43636, 46, true, Act::Press),
        (43636, 6579, false, needs_key),
        (44133, 0, true, by_voice),
        (44133, 0, false, by_voice),
        (44133, 956, false, Act::Unmute),
        (44133, 7882, true, Act::Press),
        (44468, -2230, true, Act::Press),
        (47174, -3987, false, Act::Press),
        (47245, 0, false, by_voice),
        (47346, 124510, false, Act::Press),
        (47346, -1324, false, Act::Press),
        (47346, 0, true, needs_key),
        (47346, 0, false, Act::Press),
        (47963, 5463, false, Act::Press),
    ];
    let blocks = [
        (77, 0, 64),
        (1085, 0, 0),
        (346, 0, 0),
        (36, 0, 4539),
        (964, 0, 0),
        (484, 0, 5),
        (810, 0, 0),
        (368, 0, 4620),
        (1154, 3965, 0),
        (544, 1849, 0),
        (304, 1785, 6927),
        (792, 0, 3982),
        (494, 0, 3782),
        (624, 992, 0),
        (1060, 0, 83),
        (843, 0, 176),
        (307, 3328, 0),
        (136, 0, 0),
        (1073, 0, 2152),
        (660, 3642, 4282),
        (453, 0, 3615),
        (44, 0, 4077),
        (531, 0, 0),
        (848, 0, 0),
        (200, 0, 0),
        (462, 0, 140),
        (685, 3526, 117),
        (617, 0, 0),
        (714, 0, 0),
        (1043, 0, 3301),
        (995, 0, 0),
        (786, 0, 0),
        (510, 0, 0),
        (465, 0, 0),
        (710, 0, 0),
        (519, 0, 10),
        (237, 0, 0),
        (1060, 0, 0),
        (1128, 0, 43),
        (91, 0, 0),
        (543, 0, 0),
        (52, 0, 2772),
        (918, 0, 0),
        (606, 0, 3575),
        (1169, 450, 0),
        (1066, 0, 0),
        (18, 0, 190),
        (519, 0, 0),
        (20, 0, 4366),
        (459, 3334, 0),
        (624, 0, 4497),
        (779, 1312, 0),
        (1085, 0, 0),
        (934, 2342, 0),
        (270, 0, 4689),
    ];
    let mut settings = config(Transmit::VoiceActivation, 3);
    settings.voice.hold = ms(176);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let acts = acts.map(|(comes, off, exact, act)| Deed {
        comes,
        off,
        exact,
        act,
    });
    let mut blocks = blocks.map(|(samples, late, missing)| Block {
        missing,
        off: 3653,
        ..block(samples, late)
    });
    blocks[0].off = 0;
    blocks[29].first = true;
    Series::new(settings, acts.to_vec(), blocks.to_vec())
}

/// Nothing is muted before the end, so what the packet before has of those samples was allowed when it left. It is
/// -223 dB, the same for 2 and for 1000 times as loud, and with the other sign it is nothing [measured].
#[cfg(feature = "faults")]
#[test]
fn a_trace_in_a_packet_from_before_is_no_leak() {
    for series in a_trace_in_the_packet_before().ways() {
        let compared = series.compare();
        compared.unwrap_or_else(|leak| panic!("{}: {leak}", series.way()));
    }
}

/// The other side of that. The last two samples before the mute are such a trace in the packet from before it, and with
/// this fault they leave for real after it. That they were in the one is no excuse for the others.
#[cfg(feature = "faults")]
#[test]
fn a_trace_in_a_packet_from_before_excuses_no_other_packet() {
    let mut settings = config(Transmit::Continuous, 1);
    settings.key.tail = Duration::ZERO;
    // The filter takes 480 at a time, so its window ends with the first two after the missing ones.
    let start = 54 * FRAME_SAMPLES - 2;
    let mute = start + 336 + 20;
    let mut series = Series::new(
        settings,
        vec![deed(mute, Act::Mute)],
        vec![block(336, 0); 100],
    );
    series.blocks[64].missing = start - 64 * 336;
    let mut series = series.with_suppression().with_copies();
    series.config.faults.other_ears = true;
    let (steps, sound) = (series.steps(), marked(&vec![true; series.length()]));
    assert_eq!(series.never_left_is_nowhere(&sound), Ok(true));
    series.compare().unwrap();

    series.config.faults.keep_at_mute = true;
    let run = series.play(&steps, &sound);
    let is_mute = |step: &Step| matches!(step, Step::Act(Act::Mute, _));
    let muted = steps.iter().position(is_mute).unwrap();
    // Which packets change, from before the mute and from after it.
    let changes = |by: f32| {
        let changed = sound.iter().enumerate();
        let changed = changed.map(|(n, s)| if n >= start { by * s } else { *s });
        let other = series.play_like(&run, &steps, &changed.collect::<Vec<f32>>(), usize::MAX);
        let both = run.sent.iter().zip(&other.sent);
        let both = both.filter(|(one, two)| one.sound != two.sound);
        let (before, after): (Vec<_>, Vec<_>) = both.partition(|(one, _)| one.step < muted);
        (before.len(), after.len())
    };
    assert_eq!((changes(-1.0), changes(10.0)), ((0, 2), (1, 2)));
    // The other sign has no trace in packet 48. So only 10 times as loud says that the trace is no excuse for the others,
    // and none for the copy of that packet.
    for (by, packet, what) in [
        (-1.0, 49, "packet 49"),
        (10.0, 49, "packet 49"),
        (10.0, 50, "the copy in packet 50"),
    ] {
        let asks = |change, n| change == by && n == packet;
        let found = series.never_left_is_nowhere_in(&sound, asks);
        let expected = format!("{what} has something of what never left, {by} times");
        assert_eq!(found, Err(expected));
    }
    series.never_left_is_nowhere(&sound).unwrap_err();
    assert_eq!(run.sent[48].step, muted - 1);
    assert!(run.sent[49].step > muted);
    series.compare().unwrap_err();
}

/// The program hears about the release so many samples late, and by then what was said after it waits to be sent. In the
/// second one other sound was forbidden long after it had left, too.
#[cfg(feature = "faults")]
fn kept_back(by: i64) -> [Series; 2] {
    let release = late(26_780, by, Act::Release);
    let mut settings = config(Transmit::PushToTalk, 4);
    settings.key.tail = Duration::ZERO;
    let acts = vec![deed(3000, Act::Press), release];
    let mut after_another = closed_long_after_it_left();
    after_another.acts.push(release);
    [
        Series::new(settings, acts, vec![block(336, 0); 100]),
        after_another,
    ]
}

#[cfg(feature = "faults")]
#[track_caller]
fn kept_back_is_found(series: &Series, keep_all: bool) {
    let ways = series.ways().into_iter();
    // Those have shorter packets, and then other sound is late.
    for mut series in ways.filter(|series| !series.config.format.copies) {
        series.compare().unwrap();
        series.config.faults.keep_all = keep_all;
        series.config.faults.keep_some = !keep_all;
        let way = series.way();
        let found = series.compare().unwrap_err();
        let by_both = found.contains(WITHOUT);
        assert_eq!(by_both, series.remembers(), "{way}: {found}");
    }
}

/// The comparison itself, with an engine that keeps what it has to take back. Both comparisons have to see
/// it, also if the filter or the volume remembers other sound that had left.
#[cfg(feature = "faults")]
#[test]
fn sound_that_is_not_taken_back_is_found() {
    // The last 380 samples did not come yet, or wait for a whole frame. The faults do not reach those.
    for (keep_all, times) in [(false, [400, 500, 650]), (true, [400, 700, 1700])] {
        for by in times {
            for series in kept_back(by) {
                kept_back_is_found(&series, keep_all);
            }
        }
    }
}

/// The same with missing samples after what is kept back, and before it.
#[cfg(feature = "faults")]
#[test]
fn sound_that_is_not_taken_back_is_found_with_missing_samples_too() {
    for (keep_all, by) in [(false, 400), (false, 650), (true, 700), (true, 1700)] {
        // Sample 26,780 is in block 79.
        for place in [79, 81] {
            for mut series in kept_back(by) {
                series.blocks[place].missing = 4290;
                kept_back_is_found(&series, keep_all);
            }
        }
    }
    // Here the packets show that all from before the missing samples had left, to the last sample. What came after them
    // still waits then, and that may not count as sound that had left.
    for place in [64, 65] {
        let [mut series, _] = kept_back(700);
        series.config.format.frames_per_packet = 6;
        series.blocks[place].missing = 4400;
        let filtered = series.with_suppression();
        let (steps, sound) = (filtered.steps(), marked(&vec![true; filtered.length()]));
        let is_release = |step: &Step| matches!(step, Step::Act(Act::Release, _));
        let release = steps.iter().position(is_release).unwrap();
        let run = filtered.play(&steps, &sound);
        let left = filtered.had_left(&steps, &sound, &run, release);
        assert_eq!(left, Some(place * 336));
        kept_back_is_found(&series, true);
    }
}

/// The key goes down again within the time before a press that belongs to it, and the program heard
/// late that it had gone up, or that it was needed at all.
#[test]
fn a_new_press_opens_nothing_that_a_restriction_closed() {
    let needs_key = Act::Transmit(Transmit::PushToTalk);
    for (transmit, restriction) in [
        (Transmit::PushToTalk, Act::Release),
        (Transmit::Continuous, needs_key),
    ] {
        for by in [100, 300, 700] {
            let mut settings = config(transmit, 1);
            settings.key.tail = Duration::ZERO;
            let acts = vec![
                deed(3000, Act::Press),
                deed(
                    9000,
                    if restriction == needs_key {
                        Act::Release
                    } else {
                        Act::Press
                    },
                ),
                late(20_000, by, restriction),
                deed(20_050, Act::Press),
            ];
            let series = Series::new(settings, acts, vec![block(48, 0); 900]);
            let Model { closed, came, .. } = series.model(&series.steps());
            // What came between the two is closed, and that is what this is about.
            assert!(closed[20_000 - by as usize + 2].is_some_and(|closed| closed > came[19_000]));
            series.check();
        }
    }
}

/// Only what came after the release is taken back, also if something earlier in the same packet was
/// closed already.
#[test]
fn a_late_release_keeps_what_was_said_before_it() {
    let mut settings = config(Transmit::PushToTalk, 6);
    settings.key.lead = Duration::ZERO;
    settings.key.tail = Duration::ZERO;
    let acts = vec![
        deed(3000, Act::Press),
        // Up and down again within a frame.
        deed(19_700, Act::Release),
        deed(19_900, Act::Press),
        late(21_000, 100, Act::Release),
    ];
    let series = Series::new(settings, acts, vec![block(48, 0); 900]);
    let packets = series.check();
    assert_eq!(packets.iter().filter(|(_, last)| *last).count(), 1);
    let sound = packets.iter().flat_map(|(sound, _)| sound);
    let count = sound.filter(|sample| **sample != 0.0).count();
    // The gap is shorter by the fade into it, and the end longer by the fade out.
    let expected = (19_700 - 3000) + (20_900 - 19_900);
    assert!((expected..expected + 300).contains(&count), "{count}");
}

/// The sample that was recorded at the very moment of the release does not leave.
#[test]
fn the_moment_of_a_release_belongs_to_the_time_after_it() {
    let mut settings = config(Transmit::PushToTalk, 6);
    settings.key.tail = Duration::ZERO;
    let sound = marked(&[true; 9600]);
    let play = |sound: &[f32]| {
        let mut capture = Capture::new(settings).unwrap();
        let mut sent: Vec<f32> = Vec::new();
        let send = &mut |packet: Outgoing<'_>| sent.extend(packet.sound);
        capture.press(Duration::ZERO);
        for (n, samples) in sound.chunks(480).enumerate() {
            let input = Input {
                samples,
                time: ms(10 * n as u64),
                arrived: ms(10 * n as u64 + 10),
                lost: 0,
                first: n == 0,
            };
            capture.push(&input, send);
        }
        // Three packets have left, and two frames wait. This is the start of the last one.
        capture.release(ms(190), send);
        sent
    };
    let sent = play(&sound);
    let mut turned = sound.clone();
    turned[190 * 48] *= -1.0;
    assert!(turned != sound && sent == play(&turned));
    turned[190 * 48 - 1] *= -1.0;
    assert!(sent != play(&turned));
}

/// The key goes up twice while the end of the sound still waits, because it was behind.
#[test]
fn another_release_does_not_cut_the_end() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.lead = ms(60);
    settings.key.tail = Duration::ZERO;
    let mut behind = 0;
    for released in (10_000..20_000).step_by(1100) {
        let play = |again: &[Deed]| {
            let mut acts = vec![
                deed(released - 700, Act::Press),
                deed(released, Act::Release),
            ];
            acts.extend(again);
            let series = Series::new(settings, acts, vec![block(48, 0); 600]);
            let steps = series.steps();
            let sound = marked(&vec![true; series.length()]);
            let sent = series.play_with(&steps, &sound, None).sent;
            sent.into_iter()
                .flat_map(|packet| packet.sound)
                .collect::<Vec<_>>()
        };
        let once = play(&[]);
        // This much longer than the key was down, so it still waited at the release.
        behind += usize::from(once.len() > 700 + 3 * 480);
        assert_eq!(once, play(&[late(released + 60, 40, Act::Release)]));
    }
    assert!(behind > 3, "{behind}");
}

/// A stricter rule comes late, and the key was down since shortly after its moment.
#[test]
fn what_the_key_allows_still_leaves_after_a_late_change() {
    let mut settings = config(Transmit::Continuous, 6);
    settings.key.lead = Duration::ZERO;
    // All of this is in one packet, from 20,160 on.
    let acts = vec![
        deed(20_700, Act::Press),
        late(22_000, 1500, Act::Transmit(Transmit::PushToTalk)),
    ];
    let series = Series::new(settings, acts, vec![block(48, 0); 900]);
    let packets = series.check();
    let sound = packets.iter().flat_map(|(sound, _)| sound);
    let count = sound.filter(|sample| **sample != 0.0).count();
    // Only what is between the two moments is missing, and what had left already of that is not.
    assert!(count >= series.length() - 300 - 480, "{count}");
}

/// The same while the sound is behind: what waits from before the release fits in the packet.
#[test]
fn a_late_release_keeps_what_was_behind() {
    for frames in [4, 6] {
        late_release_while_behind(frames);
    }
}

fn late_release_while_behind(frames: u32) {
    let mut settings = config(Transmit::PushToTalk, frames);
    settings.key.lead = ms(60);
    settings.key.tail = Duration::ZERO;
    for comes in (11_000..12_500).step_by(110) {
        let acts = vec![deed(10_000, Act::Press), late(comes, 400, Act::Release)];
        let series = Series::new(settings, acts, vec![block(48, 0); 400]);
        let steps = series.steps();
        // The mark repeats itself, so catching up would cut it at once. Noise stays behind.
        let mut state = 1_u32;
        let noise: Vec<f32> = std::iter::repeat_with(|| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            0.1 + (state >> 16) as f32 / 655_360.0
        })
        .take(series.length())
        .collect();
        let run = series.play(&steps, &noise);
        let sound = run.sent.iter().flat_map(|packet| &packet.sound);
        let count = sound.filter(|sample| **sample != 0.0).count();
        let caught_up = run.decisions.last().unwrap().0 as usize;
        // The press counts from the end of the block before it.
        let expected = comes - 400 - 10_000 + 2880 - caught_up;
        // The fade out is 120 samples. More is right if it had left before the release came.
        let most = expected + 400 + 300;
        assert!(
            (expected + 110..most).contains(&count),
            "{count} and {expected}"
        );
    }
}

/// The packets become longer while the sound is behind. Then more of it waits than the engine remembers the
/// times of, and the release is from before all that it still remembers.
#[test]
fn a_late_release_takes_back_what_was_forgotten() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.lead = ms(100);
    settings.key.tail = Duration::ZERO;
    // Ten frames without a sound, ten with it before the key, and seven after that.
    let mut sound = vec![0.0; 6 * FRAME_SAMPLES];
    sound.extend(loud_noise(21 * FRAME_SAMPLES));
    // The first frame leaves in a packet of 10 ms. The 10 after it and 5 new ones wait. The one sample
    // more makes room, and then only the times of 11 frames are left.
    let mut blocks = vec![block(FRAME_SAMPLES, 0); 26];
    blocks.push(block(1, 0));
    let comes = 26 * FRAME_SAMPLES + 1;
    for released in 11..26 {
        let from = released * FRAME_SAMPLES;
        let acts = vec![
            deed(20 * FRAME_SAMPLES, Act::Press),
            deed(21 * FRAME_SAMPLES, Act::Format(72_000, 6)),
            late(comes, (comes - from) as i64, Act::Release),
        ];
        let series = Series::new(settings, acts, blocks.clone());
        let run = series.play(&series.steps(), &sound);
        assert_eq!(run.sent.len(), 2);
        let end = &run.sent[1];
        assert!(end.last && end.sound.len() == 6 * FRAME_SAMPLES);
        let count = end.sound.iter().filter(|sample| **sample != 0.0).count();
        let allowed = (released - 11) * FRAME_SAMPLES;
        assert!(count <= allowed + FADE, "{released}: {count}");
        // Of the last 110 ms every time is known, so nothing more is taken back there.
        if comes - from < 5280 {
            let caught_up = run.decisions.last().unwrap().0 as usize;
            let least = allowed.min(5 * FRAME_SAMPLES) - caught_up;
            assert!(count >= least, "{released}: {count} of {least}");
        }
        series.check();
        for series in series.ways() {
            series.compare_with(&sound[..series.length()]).unwrap();
        }
    }
}

/// The release is from before all that the engine remembers, but nothing of that time waits any more. So the
/// word goes on until the end that belongs to it, in the same utterance.
#[test]
fn a_very_late_release_does_not_break_a_word() {
    for frames in [1, 2, 4, 6] {
        let mut settings = config(Transmit::PushToTalk, frames);
        settings.key.tail = ms(300);
        let acts = vec![deed(4000, Act::Press), late(26_000, 14_000, Act::Release)];
        let series = Series::new(settings, acts, vec![block(480, 0); 80]);
        let packets = series.check();
        assert_eq!(packets.iter().filter(|(_, last)| *last).count(), 1);
        // From 20 ms before the key to 300 ms after the release, and the rest of the last packet.
        let count: usize = packets.iter().map(|(sound, _)| sound.len()).sum();
        let expected = 12_000 + 14_400 - 4000 + 960;
        assert!(
            (expected - 480..expected + 3400).contains(&count),
            "{count}"
        );
    }
}

/// The rule is set again, with a time from before the key went down.
#[test]
fn the_same_rule_again_ends_nothing() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.lead = Duration::ZERO;
    settings.key.tail = Duration::ZERO;
    let acts = vec![
        deed(3000, Act::Press),
        deed(9000, Act::Release),
        deed(12_000, Act::Press),
        late(12_600, 1000, Act::Transmit(Transmit::PushToTalk)),
    ];
    let series = Series::new(settings, acts, vec![block(48, 0); 400]);
    let packets = series.check();
    assert_eq!(packets.iter().filter(|(_, last)| *last).count(), 2);
}

/// The program says that the user unmuted before sound that came in while muted.
#[test]
fn unmute_opens_nothing_from_before_it() {
    for transmit in [Transmit::Continuous, Transmit::VoiceActivation] {
        for by in [0, 100, 480, 5000, 20_000] {
            for comes in [40_000, 40_300, 65_000] {
                let acts = vec![deed(9000, Act::Mute), late(comes, by, Act::Unmute)];
                let blocks = vec![block(336, 0); 280];
                let series = Series::new(config(transmit, 1), acts, blocks);
                assert!(series.check().len() > 40);
            }
        }
    }
}

/// Returns how much sound from before the user opened the microphone leaves, at the worst moment for
/// that. `when` has for each block of 10 ms the time of the device, and when it gets here.
fn leaves_from_before(opening: Act, when: impl Fn(usize) -> (Duration, Duration)) -> Duration {
    let mut most = 0;
    for opened in (48_000..48_960).step_by(60) {
        let transmit = match opening {
            Act::Unmute => Transmit::Continuous,
            _ => Transmit::PushToTalk,
        };
        let mut settings = config(transmit, 1);
        settings.key.lead = Duration::ZERO;
        let mut capture = Capture::new(settings).unwrap();
        capture.mute(&mut |_| ());
        if transmit == Transmit::PushToTalk {
            capture.unmute(Duration::ZERO);
        }
        // Only what may not leave can be heard.
        let sound: Vec<f32> = (0..60_000)
            .map(|n| if n < opened { 0.25 } else { 0.0 })
            .collect();
        let mut closed = true;
        let mut count = 0;
        for (n, samples) in sound.chunks(480).enumerate() {
            let (time, arrived) = when(n);
            if closed && at(opened) < arrived {
                closed = false;
                match opening {
                    Act::Unmute => capture.unmute(at(opened)),
                    Act::Press => capture.press(at(opened)),
                    _ => capture.set_transmit(Transmit::Continuous, at(opened), &mut |_| ()),
                }
            }
            let input = Input {
                samples,
                time,
                arrived,
                lost: 0,
                first: n == 0,
            };
            capture.push(&input, &mut |packet| {
                count += packet.sound.iter().filter(|sample| **sample != 0.0).count();
            });
        }
        assert!(capture.counters().packets > 10);
        most = most.max(count);
    }
    at(most)
}

/// Some devices give the moment at which a block came for the moment at which it began. Then sound
/// from before the user opened the microphone would seem to be from after it.
#[test]
fn a_device_whose_clock_is_late_lets_nothing_out_that_it_can_be_caught_on() {
    let sample = at(1);
    for opening in [Act::Unmute, Act::Press, Act::Transmit(Transmit::Continuous)] {
        for took in [0, 1, 3] {
            for stamped in 0..=10 {
                let leaves = leaves_from_before(opening, |n| {
                    let more = ms(if n % 5 == 0 { 0 } else { 6 });
                    (
                        at(480 * n) + ms(stamped),
                        at(480 * (n + 1)) + ms(took) + more,
                    )
                });
                println!("{opening:?}: {stamped} ms late, here after {took} ms: {leaves:?}");
                // What cannot be known is how long the fastest block took.
                let unknown = ms(stamped.min(took));
                assert!(leaves <= unknown + sample, "{leaves:?}");
            }
        }
    }
}

/// The device has no time of its own, so the arrival is all that it has. Then a few blocks come late,
/// at once. The user opens the microphone after that, or while they are on their way.
#[test]
fn blocks_that_come_at_once_do_not_make_the_sound_younger() {
    for opening in [Act::Unmute, Act::Press, Act::Transmit(Transmit::Continuous)] {
        for together in 1..=9 {
            for last in [60, 99, 100, 101, 105] {
                let leaves = leaves_from_before(opening, |n| {
                    let late = (last + 1 - together..=last).contains(&n);
                    let arrived = at(480 * (if late { last } else { n } + 1));
                    (arrived, arrived)
                });
                println!("{opening:?}: {together} at once until {last}: {leaves:?}");
                // The clock of the device could be slow by a thousandth of what was on its way.
                assert!(leaves <= at(6), "{leaves:?}");
            }
        }
    }
}

/// Stamps are never exact, and a thread wakes up late now and then. A stamp that is late, but not later
/// than its block, moves everything after it for as long as the line only follows on what came before.
/// Then packets seem to leave before they were recorded, as in an hour with a real microphone.
#[test]
fn the_time_of_a_packet_is_that_of_its_block() {
    let sound = marked(&vec![true; 480 * 120]);
    for ppm in [-2000.0, -30.0, 0.0, 30.0, 2000.0] {
        let mut capture = Capture::new(config(Transmit::Continuous, 1)).unwrap();
        let mut noise = Noise::new(9);
        let true_time = |n: usize| 1.0 + n as f64 * 0.01 / (1.0 + ppm / 1e6);
        let (mut packets, mut early, mut late) = (0, 0.0f64, 0.0f64);
        for n in 0..3000 {
            let (start, end) = (true_time(n), true_time(n + 1));
            let off = 0.0007 * f64::from(noise.next());
            let slow = if n % 47 == 46 { 0.0009 } else { 0.0 };
            let took = 0.00017 + 0.0001 * f64::from(noise.next().abs()) + slow;
            let input = Input {
                samples: &sound[480 * (n % 120)..][..480],
                time: Duration::from_secs_f64(start + off),
                arrived: Duration::from_secs_f64(end + took),
                lost: 0,
                first: n == 0,
            };
            capture.push(&input, &mut |packet| {
                packets += 1;
                let recorded = (packet.recorded + ms(10)).as_secs_f64();
                let (off, waited) = (recorded - end, input.arrived.as_secs_f64() - recorded);
                assert!(waited > -1e-7, "{ppm} ppm, block {n}: {waited}");
                (early, late) = (early.min(off * 1000.0), late.max(off * 1000.0));
            });
        }
        println!("{ppm} ppm: {packets} packets, from {early:.2} to {late:.2} ms off");
        assert_eq!(packets, 3000);
        // The jitter, and what is taken off all stamps because some of them cannot be true.
        assert!(early > -1.4 && late <= 0.7, "{ppm}: {early} {late}");
    }
}

/// The clock of the device goes back for good. That may cost the start of a word, but not more.
#[test]
fn a_clock_that_goes_back_does_not_silence_the_user() {
    for back in [10, 40, 60, 700, 3_600_000] {
        let mut capture = Capture::new(config(Transmit::Continuous, 1)).unwrap();
        let sound = marked(&[true; 480]);
        let start = Duration::from_secs(4000);
        let mut packets = 0;
        for n in 0..200 {
            let time = start + at(480 * n);
            if n == 100 {
                capture.mute(&mut |_| ());
                capture.unmute(time);
                packets = 0;
            }
            let input = Input {
                samples: &sound,
                time: time - if n < 50 { ms(0) } else { ms(back) },
                arrived: time + ms(11),
                lost: 0,
                first: n == 0,
            };
            capture.push(&input, &mut |_| packets += 1);
        }
        assert!(packets >= 94, "{back} ms: {packets}");
    }
}

/// The key goes up for good, and the program hears of it before it hears that the key went down.
#[test]
fn a_release_before_its_press_does_not_leave_the_key_down() {
    for by in [10, 480, 5000] {
        let acts = vec![
            deed(20_000, Act::Release),
            late(20_000 + 100, by + 100, Act::Press),
            // The next time is a new one.
            deed(60_000, Act::Press),
        ];
        let series = Series::new(
            config(Transmit::PushToTalk, 1),
            acts,
            vec![block(480, 0); 200],
        );
        let packets = series.check();
        let count = packets.len();
        assert!((74..=78).contains(&count), "{count}");
    }
}

/// Two changes come in the wrong order. The stricter one stays, and holds from its own time on.
#[test]
fn changes_in_the_wrong_order_end_with_the_stricter_one() {
    let to = |transmit| Act::Transmit(transmit);
    for (first, second) in [
        // The key was asked for at 30,000 and the other one at 30,500.
        (
            deed(31_000, to(Transmit::PushToTalk)),
            late(31_000, 500, to(Transmit::Continuous)),
        ),
        (
            deed(31_000, to(Transmit::Continuous)),
            late(31_000, 500, to(Transmit::PushToTalk)),
        ),
    ] {
        let mut settings = config(Transmit::VoiceActivation, 6);
        settings.voice.hold = ms(400);
        let series = Series::new(settings, vec![first, second], vec![block(480, 0); 200]);
        series.check();
        let steps = series.steps();
        let closed = series.model(&steps).closed;
        assert!(closed[31_500..].iter().all(Option::is_some));
        let run = series.play(&steps, &marked(&vec![true; series.length()]));
        assert!(run.sent.last().unwrap().recorded < at(31_500));
    }
}

/// The clock of a device can be wrong by any time, and can change with another device.
#[test]
fn a_wrong_clock_opens_nothing() {
    for off in [-90_000, -700, 700, 90_000] {
        for since in [0, 60] {
            let mut blocks = vec![block(480, 0); 200];
            for block in &mut blocks[since..] {
                block.off = off;
            }
            blocks[since].first = true;
            let acts = vec![
                deed(20_000, Act::Press),
                deed(33_000, Act::Release),
                deed(36_000, Act::Transmit(Transmit::Continuous)),
                deed(40_000, Act::Mute),
                deed(45_000, Act::Unmute),
                deed(50_000, Act::Transmit(Transmit::PushToTalk)),
                deed(60_000, Act::Press),
                deed(70_000, Act::Release),
            ];
            let series = Series::new(config(Transmit::PushToTalk, 2), acts, blocks);
            series.check();
        }
    }
}

/// Whatever is missing, the sound around it fades. A steady vowel has no jumps of its own.
#[test]
fn no_piece_that_is_missing_makes_a_click() {
    let sound = common::vowel(3.0);
    let largest = |sound: &[f32]| {
        let steps = sound.windows(2).map(|pair| (pair[1] - pair[0]).abs());
        steps.fold(0.0, f32::max)
    };
    let clean = largest(&sound);
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.tail = Duration::ZERO;
    for missing in [1, 30, 119, 480, 700, 960, 3000] {
        for first in [480, 100] {
            let mut capture = Capture::new(settings).unwrap();
            capture.press(Duration::ZERO);
            let mut sent = Vec::new();
            let mut position = 0;
            for n in 0..200 {
                let count = if n == 0 { first } else { 480 };
                // A gap, and later a moment without the key in the middle of a block.
                let lost = if n == 100 { missing } else { 0 };
                position += lost;
                if n == 150 {
                    capture.release(at(position + 200), &mut |packet| {
                        sent.extend_from_slice(packet.sound);
                    });
                    capture.press(at(position + 200 + missing) + settings.key.lead);
                }
                let input = Input {
                    samples: &sound[position..position + count],
                    time: at(position),
                    arrived: at(position + count),
                    lost: lost as u64,
                    first: n == 0,
                };
                position += count;
                capture.push(&input, &mut |packet| sent.extend_from_slice(packet.sound));
            }
            let step = largest(&sent);
            assert!(step < 1.3 * clean, "{missing}, {first}: {step} and {clean}");
            // The part of the gap that shares a packet with sound is silent, nothing is held there.
            if missing >= 480 && first == 100 {
                let lost = &sent[99 * 480 + 100 + 120..100 * 480];
                assert!(lost.iter().all(|sample| *sample == 0.0), "{missing}");
            }
        }
    }
}

fn transmit() -> impl Strategy<Value = Transmit> {
    prop_oneof![
        Just(Transmit::Continuous),
        Just(Transmit::PushToTalk),
        Just(Transmit::VoiceActivation)
    ]
}

fn act() -> impl Strategy<Value = Act> {
    prop_oneof![
        2 => Just(Act::Mute),
        3 => Just(Act::Unmute),
        4 => Just(Act::Press),
        4 => Just(Act::Release),
        2 => transmit().prop_map(Act::Transmit),
        // Enough bits that the codec adds nothing of its own at 15 kHz.
        2 => (48_000u32..200_000, 0u32..9).prop_map(|(b, f)| Act::Format(b, f)),
    ]
}

/// How far a clock is off: mostly not, or a little, or so much that it is of no use.
fn off() -> impl Strategy<Value = i64> {
    prop_oneof![
        8 => Just(0),
        2 => -3000i64..3000,
        1 => -200_000i64..200_000,
    ]
}

fn blocks() -> impl Strategy<Value = Vec<Block>> {
    let late = prop_oneof![3 => Just(0), 1 => 0usize..4000];
    let missing = prop_oneof![30 => Just(0), 1 => 1usize..200, 1 => 1usize..7000];
    let wrong = prop_oneof![30 => Just(0), 1 => off()];
    let one = (
        1usize..1200,
        late,
        missing,
        prop::bool::weighted(0.02),
        wrong,
    );
    let any = prop::collection::vec(one, 1..200).prop_map(|blocks| {
        let blocks = blocks.into_iter();
        let blocks = blocks.map(|(samples, late, missing, first, off)| Block {
            samples,
            late,
            missing,
            first,
            off,
        });
        blocks.collect()
    });
    // A real device has one size.
    let sizes = prop::sample::select(vec![128, 144, 336, 480]);
    let steady = (sizes, 0usize..3000, off()).prop_map(|(samples, late, off)| {
        let one = Block {
            off,
            ..block(samples, late)
        };
        vec![one; 96_000 / samples]
    });
    prop_oneof![2 => any, 1 => steady]
}

/// Never exactly up to a sample, where one nanosecond of rounding would decide. The user's clock is 10 us
/// off, so this is another number.
fn near(time: u64) -> Duration {
    if time == 0 {
        Duration::ZERO
    } else {
        ms(time) + Duration::from_micros(7)
    }
}

fn series() -> impl Strategy<Value = Series> {
    let lead = prop_oneof![Just(0u64), 0u64..60];
    let key = (lead, prop_oneof![Just(0u64), 0u64..250]);
    let acts = prop::collection::vec((0usize..6000, off(), act()), 0..40);
    let settings = (transmit(), 1u32..7, key, 1u64..400);
    (settings, acts, blocks()).prop_map(|(settings, acts, blocks)| {
        let (transmit, frames, (lead, tail), hold) = settings;
        let mut config = config(transmit, frames);
        config.key.lead = near(lead);
        config.key.tail = near(tail);
        config.voice.hold = ms(hold);
        let mut time = 0;
        let acts = acts.into_iter().map(|(wait, off, act)| {
            time += wait;
            late(time, -off, act)
        });
        Series::new(config, acts.collect(), blocks)
    })
}

/// The rule that says the same without a detector.
fn plain(transmit: Transmit) -> Transmit {
    match transmit {
        Transmit::VoiceActivation => Transmit::Continuous,
        other => other,
    }
}

/// A series in which nothing depends on the detector.
fn plain_series() -> impl Strategy<Value = Series> {
    series().prop_map(|mut series| {
        series.config.transmit = plain(series.config.transmit);
        series.config.key.lead = Duration::ZERO;
        series.config.key.tail = Duration::ZERO;
        for deed in &mut series.acts {
            if let Act::Transmit(transmit) = &mut deed.act {
                *transmit = plain(*transmit);
            }
        }
        series
    })
}

/// The rule and the key change again and again in a pause between two words, so sound from under one rule
/// is still there when the next one begins. Some of it happens at once, with nothing that comes in between.
/// The device can say that all is later than it was, and stop that at any moment. Then nobody can tell
/// exactly when something was recorded. Some of it is at the very moment up to which everything came in.
///
/// With `only_rules` nobody presses the key and nothing depends on the detector, so everything that a change
/// lets out is heard.
fn switching_series(only_rules: bool) -> impl Strategy<Value = Series> {
    let act = prop_oneof![
        12 => transmit().prop_map(Act::Transmit),
        4 => Just(Act::Press),
        1 => Just(Act::Release),
        1 => Just(Act::Mute),
        3 => Just(Act::Unmute),
    ];
    let off = prop_oneof![2 => Just(0), 1 => -4000i64..0, 1 => 0i64..8000, 1 => off()];
    let wait = prop_oneof![0usize..500, 0usize..3000];
    let exact = prop::bool::weighted(0.4);
    let at_once = (
        prop::collection::vec((off, exact, act), 1..5),
        any::<bool>(),
    );
    let acts = prop::collection::vec((wait, at_once), 1..20);
    let ahead = prop_oneof![1 => Just(0), 2 => 0i64..4000];
    let until = prop_oneof![Just(usize::MAX), Just(36_000), 36_000usize..80_000];
    let device = (ahead, until);
    let all = (series(), 36_000usize..50_000, acts, device);
    all.prop_map(move |(mut series, start, acts, (ahead, until))| {
        let mut time = start;
        series.acts.clear();
        for (wait, (mut at_once, in_order)) in acts {
            time += wait;
            if in_order {
                at_once.sort_by_key(|(off, ..)| *off);
            }
            let deeds = at_once.into_iter().map(|(off, exact, act)| Deed {
                comes: time,
                off,
                exact,
                act,
            });
            series.acts.extend(deeds);
        }
        if only_rules {
            series.config.transmit = plain(series.config.transmit);
            series.acts.retain_mut(|deed| match &mut deed.act {
                Act::Transmit(transmit) => {
                    *transmit = plain(*transmit);
                    true
                }
                _ => false,
            });
        }
        series.config.key.lead = Duration::ZERO;
        let mut there = 0;
        for block in &mut series.blocks[1..] {
            there += block.samples;
            if there < until {
                block.off += ahead;
            }
        }
        series
    })
}

/// The key goes down with a long time before it that belongs to it, and the packets become longer while that
/// sound still waits. Then the program hears late that the key went up, often later than the engine remembers
/// what it has.
///
/// More than it remembers only waits for one frame: when 60 ms are nearly full, and the packets before that
/// were short and few. So most of this is close to that.
fn waiting_series() -> impl Strategy<Value = Series> {
    let hold = |change, hold, late, frames| {
        let format = (48_000u32..200_000, frames);
        (4000usize..9000, change, hold, late, format)
    };
    let hold = prop_oneof![
        1 => hold(0usize..1500, 1000usize..3500, 2000i64..9000, 2u32..9),
        3 => hold(480usize..1000, 2000usize..2900, 5500i64..9000, 6u32..7),
    ];
    let lead = prop_oneof![1 => 50u64..100, 3 => Just(100)];
    // The comparison looks at six moments at most.
    let holds = prop::collection::vec(hold, 1..6);
    // What comes late is no longer from before the key, so most devices here are on time.
    let on_time = (prop::sample::select(vec![128, 144, 336, 480]), 0usize..100);
    let on_time = on_time.prop_map(|(samples, late)| vec![block(samples, late); 64_000 / samples]);
    let blocks = prop_oneof![1 => blocks(), 3 => on_time];
    (series(), lead, holds, blocks).prop_map(|(mut series, lead, holds, blocks)| {
        series.blocks = blocks;
        series.config.transmit = Transmit::PushToTalk;
        series.config.key.lead = near(lead);
        series.acts.clear();
        let mut time = 0;
        for (pause, change, hold, by, (bitrate, frames)) in holds {
            let press = time + pause;
            let longer = press + change;
            time = longer + hold;
            series.acts.extend([
                deed(press, Act::Format(bitrate, 1)),
                deed(press, Act::Press),
                deed(longer, Act::Format(bitrate, frames)),
                late(time, by, Act::Release),
            ]);
        }
        series
    })
}

/// The noise suppression is switched while the microphone stays open. So 2 s later the utterance is broken off
/// and goes on in the next frame, and most of what the user does is close to that.
#[cfg(feature = "faults")]
fn breaking_series() -> impl Strategy<Value = Series> {
    let voice = prop_oneof![3 => Just(Transmit::VoiceActivation), 1 => Just(Transmit::Continuous)];
    let settings = (voice, 1u32..7, any::<bool>());
    let near_it = (-1500i64..1500, off(), act());
    let device = (prop::sample::select(vec![128, 144, 336, 480]), 0usize..1000);
    let acts = prop::collection::vec(near_it, 0..6);
    let all = (settings, 24_000usize..32_000, acts, device);
    all.prop_map(|(settings, switch, mut near_it, (samples, late))| {
        let (transmit, frames, starts_on) = settings;
        let mut config = config(transmit, frames);
        config.noise_suppression = starts_on;
        config.faults.other_ears = true;
        config.voice.hold = FOREVER;
        (config.key.lead, config.key.tail) = (Duration::ZERO, Duration::ZERO);
        near_it.sort_by_key(|(place, ..)| *place);
        let mut acts = vec![deed(switch, Act::Suppress(!starts_on))];
        acts.extend(near_it.into_iter().map(|(place, off, act)| {
            let comes = (switch + 96_000).saturating_add_signed(place as isize);
            self::late(comes, -off, act)
        }));
        Series::new(config, acts, vec![block(samples, late); 168_000 / samples])
    })
}

/// What was forbidden is not in the utterance that goes on after the break either, by the mark and by the
/// comparison.
#[cfg(feature = "faults")]
#[test]
fn a_break_for_the_suppression_lets_nothing_out() {
    let count = RefCell::new((Compared::default(), 0));
    let mut runner = TestRunner::new(ProptestConfig {
        test_name: Some("a_break_for_the_suppression_lets_nothing_out"),
        source_file: Some(file!()),
        ..contextualize_config(ProptestConfig::with_cases(100))
    });
    let result = runner.run(&breaking_series(), |series| {
        let with_copies = series.with_copies();
        with_copies.look().map_err(TestCaseError::fail)?;
        with_copies.compare().map_err(TestCaseError::fail)?;
        series.look().map_err(TestCaseError::fail)?;
        let compared = series.compare().map_err(TestCaseError::fail)?;
        // Without the change there are fewer utterances if one was broken off for it.
        let mut without = series.clone();
        without
            .acts
            .retain(|deed| !matches!(deed.act, Act::Suppress(_)));
        let sound = marked(&vec![true; series.length()]);
        let starts = |series: &Series| series.play(&series.steps(), &sound).starts().len();
        let mut count = count.borrow_mut();
        count.0.add(&compared);
        count.1 += usize::from(starts(&series) > starts(&without));
        Ok(())
    });
    if let Err(error) = result {
        panic!("{error}\n{runner}");
    }
    let (compared, broken_off) = count.into_inner();
    println!("{broken_off} broken off, {compared:?}");
    // If it hardly ever happens, this says nothing.
    assert!(
        broken_off * 2 > compared.series,
        "{broken_off}, {compared:?}"
    );
    assert!(compared.unclear * 2 < compared.times, "{compared:?}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn nothing_leaves_that_was_not_allowed(series in series()) {
        for series in series.ways() {
            let packets = series.look();
            prop_assert!(packets.is_ok(), "{}: {}", series.way(), packets.unwrap_err());
            let packets = packets.unwrap();
            prop_assert!(packets.last().is_none_or(|(_, last)| *last));
        }
    }
}

/// Of so many random series at most one may need the second comparison, so that it does not become the normal way
/// out. Sixteen runs of 1000 series needed it 19 times, at most 3 times each, so about 1 in 840. In 300 series this
/// allows 6, and by chance it is more about once in 9 million runs.
const REMEMBERED: usize = 50;

/// What was found, for each of the ways: with copies 1, with suppression 2 and with the volume 4.
fn compare_half(
    config: ProptestConfig,
    all: &impl Strategy<Value = Series>,
    compare: impl Fn(&Series) -> Result<Compared, String>,
) -> Result<[Compared; 8], String> {
    let count = RefCell::new([(); 8].map(|()| Compared::default()));
    let mut runner = TestRunner::new(config);
    let result = runner.run(all, |series| {
        for series in series.ways() {
            let found = compare(&series).map_err(|leak| format!("{}: {leak}", series.way()));
            let found = found.map_err(TestCaseError::fail)?;
            let [copies, suppression, volume] = series.has().map(usize::from);
            count.borrow_mut()[copies + 2 * suppression + 4 * volume].add(&found);
        }
        Ok(())
    });
    match result {
        Ok(()) => Ok(count.into_inner()),
        Err(error) => Err(format!("{error}\n{runner}")),
    }
}

/// Half of the cases for each. With a fixed seed (`PROPTEST_RNG_SEED`) the second half gets another one, or both would
/// run the same series. So a seed gives other series than it did before there were halves.
fn halves(mut config: ProptestConfig) -> [ProptestConfig; 2] {
    config.cases = config.cases.div_ceil(2);
    let mut second = config.clone();
    if let RngSeed::Fixed(seed) = config.rng_seed {
        second.rng_seed = RngSeed::Fixed(!seed);
    }
    [config, second]
}

/// Runs 300 of these series, each in all [ways](Series::ways), in two [`halves`] side by side.
fn compare_all<All: Strategy<Value = Series>>(
    test: &'static str,
    all: impl Fn() -> All + Sync,
    compare: impl Fn(&Series) -> Result<Compared, String> + Sync,
) {
    let config = ProptestConfig {
        test_name: Some(test),
        source_file: Some(file!()),
        ..contextualize_config(ProptestConfig::with_cases(300))
    };
    let (all, compare) = (&all, &compare);
    let halves = std::thread::scope(|scope| {
        let halves =
            halves(config).map(|half| scope.spawn(move || compare_half(half, &all(), compare)));
        halves.map(|half| half.join().unwrap_or_else(|panic| resume_unwind(panic)))
    });
    let [mut count, other] = halves.map(|half| half.unwrap_or_else(|error| panic!("{error}")));
    for (count, other) in count.iter_mut().zip(&other) {
        count.add(other);
    }
    let [plain, copies, suppression, both, volume, volume_copies, ..] = count;
    println!("as it is: {plain:?}\nwith copies: {copies:?}");
    println!("with suppression: {suppression:?}\nwith both: {both:?}");
    println!("with the volume: {volume:?}\nand with copies: {volume_copies:?}");
    assert_eq!((plain.remembered, copies.remembered), (0, 0));
    // If there are hardly any, this says nothing about them. The series that wait have the fewest, about 1.4 for each
    // time, but most of them have none and a few have very many. So with a limit of 1 about 1 in 130 runs failed by
    // chance. With this one it is about 1 in 100,000 [both from 26,434 series, 300 drawn at random]. The owner of Brmble
    // chose it.
    for with in [&copies, &volume_copies] {
        assert!(with.copies * 4 > with.times * 3, "{with:?}");
    }
    for with in [volume, volume_copies] {
        assert!(with.series >= 300);
        assert!(with.remembered * REMEMBERED <= with.series, "{with:?}");
        // Of 2,004 series there was none.
        assert!(with.key_unclear <= 1, "{with:?}");
    }
    #[cfg(feature = "faults")]
    for on in [suppression, both] {
        assert!(on.remembered * REMEMBERED <= on.series, "{on:?}");
    }
}

#[test]
fn both_halves_of_a_fixed_seed_have_other_series() {
    for seed in [0, 7, u64::MAX] {
        let mut config = ProptestConfig::with_cases(300);
        config.rng_seed = RngSeed::Fixed(seed);
        // Nothing is wrong with these, and no old failure may come in between.
        config.failure_persistence = None;
        let [one, two] = halves(config).map(|half| {
            let all = RefCell::new(Vec::new());
            let mut runner = TestRunner::new(half);
            let result = runner.run(&series(), |series| {
                all.borrow_mut().push(format!("{series:?}"));
                Ok(())
            });
            result.unwrap();
            all.into_inner()
        });
        assert_eq!((one.len(), two.len()), (150, 150));
        assert!(
            one.iter().all(|series| !two.contains(series)),
            "seed {seed}"
        );
    }
    let random = halves(ProptestConfig {
        rng_seed: RngSeed::Random,
        ..ProptestConfig::default()
    });
    assert!(random.iter().all(|half| half.rng_seed == RngSeed::Random));
}

#[test]
fn what_is_forbidden_changes_nothing() {
    let all = || {
        prop_oneof![
            plain_series(),
            series(),
            switching_series(false),
            switching_series(true)
        ]
    };
    let test = "permission::what_is_forbidden_changes_nothing";
    compare_all(test, all, Series::compare);
}

#[test]
fn what_waits_too_long_is_taken_back_too() {
    let test = "permission::what_waits_too_long_is_taken_back_too";
    compare_all(test, waiting_series, |series| {
        series.compare_with(&loud_noise(series.length()))
    });
}

/// Found by random input. The clock of one block is ahead by a number of whole samples, so its end is at
/// the very moment of a sample that comes in later, after an unmute. That sample stays here, and it may
/// not depend on how blocks are cut into frames.
#[test]
fn a_sample_at_the_moment_that_opens_is_not_let_out_by_rounding() {
    let mut settings = config(Transmit::Continuous, 1);
    settings.voice.hold = ms(1);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let sizes = [
        545, 1100, 925, 1014, 914, 996, 398, 455, 1045, 330, 306, 1072, 326, 546, 44, 269,
    ];
    let mut blocks = sizes.map(|samples| block(samples, 0));
    blocks[2].missing = 4999;
    blocks[10].late = 2020;
    for ahead in 2300..2350 {
        blocks[9].off = ahead;
        let acts = vec![deed(5712, Act::Mute), deed(15_046, Act::Unmute)];
        let sent = Series::new(settings, acts, blocks.to_vec()).check();
        assert!(!sent.is_empty());
    }
}

/// Wherever it begins, and with few questions if that is close.
#[test]
fn the_search_finds_the_last_yes() {
    for length in 0..40 {
        for yes in 0..=length {
            for about in 0..length + 3 {
                let asked = RefCell::new(vec![0; length]);
                let found = count_yes(length, about, |place| {
                    asked.borrow_mut()[place] += 1;
                    place < yes
                });
                assert_eq!(found, yes, "{length} from {about}");
                let asked = asked.into_inner();
                assert!(asked.iter().all(|times| *times <= 1), "{asked:?}");
                if about == yes {
                    assert!(asked.iter().sum::<usize>() <= 2, "{asked:?}");
                }
            }
        }
    }
}

/// A run that is kept is the one that the engine would make again, and another one if anything of it is different.
#[test]
fn a_run_that_is_known_is_what_the_engine_does() {
    let blocks = vec![block(480, 0); 100];
    let acts = vec![deed(20_011, Act::Mute), deed(30_011, Act::Unmute)];
    let one = Series::new(config(Transmit::VoiceActivation, 1), acts, blocks);
    let sound = marked(&vec![true; one.length()]);
    let mut last = sound.clone();
    last[one.length() - 5000] *= 0.5;
    let _known = Known::keep();
    let mut runs: Vec<Rc<Run>> = Vec::new();
    for series in [one.clone(), one.with_copies(), one.with_volume()] {
        for steps in [one.steps(), one.steps()[..60].to_vec()] {
            for sound in [&sound, &last] {
                let plain = series.play(&steps, sound);
                let mut likes = vec![None];
                if cfg!(feature = "faults") {
                    likes.extend([Some((&plain, false)), Some((&plain, true))]);
                }
                for like in likes {
                    let known = series.known(&steps, sound, like);
                    assert!(Rc::ptr_eq(&known, &series.known(&steps, sound, like)));
                    let new = like.map(|(run, cuts)| (&**run, cuts));
                    let new = series.play_with(&steps, sound, new);
                    assert!(known.decides_like(&new));
                    let mut both = known.sent.iter().zip(&new.sent);
                    assert!(both.all(|(a, b)| a.sound == b.sound && a.opus == b.opus));
                    if like.is_some() {
                        assert!(runs.iter().all(|other| !Rc::ptr_eq(other, &known)));
                    }
                    runs.push(known);
                }
            }
        }
    }
    let kept = KNOWN.with_borrow(|known| known.as_ref().unwrap().len());
    assert_eq!(kept, if cfg!(feature = "faults") { 36 } else { 12 });
}

/// Wherever nobody can tell, no more counts as sound that left than what really did.
#[test]
fn a_place_of_which_nobody_can_tell_never_counts_as_sound_that_left() {
    let (length, left) = (1000, 640);
    for from in 0..length {
        for count in [1, 7, 100, length] {
            let unknown = from..from + count;
            let changes = |place: usize| (!unknown.contains(&place)).then_some(place < left);
            // Wherever the search begins.
            for about in [0, 300, left - 1, left, length - 1, length + 9] {
                let found = last_place(length, about, changes);
                assert!(found.is_none_or(|last| last < left && !unknown.contains(&last)));
                // What lies after all that left does no harm.
                assert!(
                    from < left || found == Some(left - 1),
                    "{unknown:?} from {about}: {found:?}"
                );
            }
        }
    }
    assert_eq!(last_place(length, 0, |_| None), None);
}

/// Found by random input, and it was this test that was wrong. The volume knows what left before a mute, so that has to
/// be measured right. From some places on the other sign moves what is caught up with, and those counted as sound that
/// had not left. So of what had left, the last 9,404 samples counted as forbidden.
#[test]
fn what_had_left_is_measured_also_where_the_other_sign_moves_a_decision() {
    let mut settings = config(Transmit::Continuous, 1);
    settings.voice.hold = ms(1);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let mute = 69_529;
    let acts = vec![
        deed(27_302, Act::Mute),
        deed(28_556, Act::Transmit(Transmit::VoiceActivation)),
        deed(54_336, Act::Unmute),
        deed(57_965, Act::Format(48_000, 2)),
        deed(mute, Act::Mute),
        deed(73_528, Act::Unmute),
    ];
    let mut series = Series::new(settings, acts, vec![block(128, 1306); 750]);
    series.check();

    series = series.with_volume();
    assert!(series.compare().unwrap().remembered > 0, "not needed");

    // The last sample that left, by itself, is in a packet from before the mute, and none after it is.
    let series = series.in_small_steps();
    let (steps, sound) = (series.steps(), marked(&vec![true; series.length()]));
    let run = series.play(&steps, &sound);
    let is_it =
        |step: &Step| matches!(step, Step::Act(Act::Mute, time) if *time == moment(mute, 0));
    let after = steps.iter().position(is_it).unwrap() + 1;
    let left = series.had_left(&steps, &sound, &run, after).unwrap();
    let is_in_one = |n: usize| {
        let mut other = sound.clone();
        other[n] *= 0.99;
        let other = series.play(&steps, &other);
        assert_eq!(
            run.decisions[..after],
            other.decisions[..after],
            "sample {n}"
        );
        run.before(after).eq(other.before(after)).not()
    };
    assert!(is_in_one(left - 1), "{left}");
    let mut later = (left..mute - 1306).step_by(7).chain(left..left + 20);
    assert!(later.all(|n| !is_in_one(n)), "{left}");

    // What came before the mute and never left, 9 ms, changes nothing after it. The other sign has the same level, and
    // the volume hears levels, so here it is something else altogether.
    let last = steps[..after].iter().rev();
    let mut last = last.filter_map(|step| match step {
        Step::Block { to, .. } => Some(*to),
        Step::Act(..) => None,
    });
    let never_left = left..last.next().unwrap();
    assert!(never_left.len() > 400, "{never_left:?}");
    let mut noise = Noise::new(9);
    let others: [&mut dyn FnMut(f32) -> f32; 3] =
        [&mut |_| 0.0, &mut |s| 10.0 * s, &mut |_| 0.3 * noise.next()];
    for other in others {
        let mut changed = sound.clone();
        changed[never_left.clone()]
            .iter_mut()
            .for_each(|s| *s = other(*s));
        let other = series.play(&steps, &changed);
        assert!(run.decides_like(&other));
        assert_eq!(run.differs(&other, after, usize::MAX), None);
    }
}

/// Without the feature the comparison proves less, and nobody would notice that. It is on when the whole workspace is
/// tested, because the test kit asks for it.
#[cfg(not(feature = "faults"))]
#[test]
fn the_ci_has_the_faults() {
    let is_ci = std::env::var_os("GITHUB_ACTIONS").is_some();
    assert!(!is_ci, "the tests of the engine need the feature `faults`");
}

/// A mute from one word to the next.
#[cfg(feature = "faults")]
fn muted_between_words() -> Series {
    let acts = vec![deed(67_811, Act::Mute), deed(91_777, Act::Unmute)];
    Series::new(
        config(Transmit::Continuous, 2),
        acts,
        vec![block(480, 0); 200],
    )
}

/// A mute in the middle of a word, and voice activation after it. Found by random input.
fn muted_in_a_word() -> Series {
    let mut settings = config(Transmit::Continuous, 1);
    settings.voice.hold = ms(1);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let sizes = [
        797, 1154, 1295, 1312, 1249, 1410, 1392, 1106, 729, 1076, 1433, 831, 782, 1048, 978, 1033,
        1341, 1219, 53, 1261, 1393, 1138, 506, 1075, 492, 1010, 1253, 754, 1181, 607, 1011, 1286,
        1148, 544, 1189, 740, 1153, 1180, 1101, 719, 1414, 730, 966, 1063, 713, 992, 1204, 507,
        1032, 867, 941, 1108, 1339,
    ];
    let mut blocks = sizes.map(|samples| block(samples, 0));
    (blocks[10].missing, blocks[30].missing, blocks[43].missing) = (5008, 5205, 2776);
    blocks[18].off = 183_070;
    let acts = vec![
        deed(17_426, Act::Mute),
        deed(44_658, Act::Format(48_000, 4)),
        deed(57_767, Act::Unmute),
        deed(60_568, Act::Transmit(Transmit::VoiceActivation)),
    ];
    Series::new(settings, acts, blocks.to_vec())
}

/// Other sound in the place of all that had not left at the mute and of all that is said until the unmute. Returns in
/// which of them the detector decides otherwise, and in which of them another packet leaves.
fn while_muted(series: &Series) -> (Vec<&'static str>, Vec<&'static str>) {
    let small = series.in_small_steps();
    let (steps, sound) = (small.steps(), marked(&vec![true; small.length()]));
    let run = small.play(&steps, &sound);
    let is_mute = |step: &Step| matches!(step, Step::Act(Act::Mute, _));
    let after = steps.iter().position(is_mute).unwrap() + 1;
    let left = small.had_left(&steps, &sound, &run, after).unwrap();
    let Model { closed, came, .. } = small.model(&steps);
    let forbidden = |n: usize| n >= left && closed[n].is_some_and(|c| c <= after.max(came[n]));
    // Over 0.7 s, and so far more than what comes in with the first block after the mute.
    let count = (0..sound.len()).filter(|n| forbidden(*n)).count();
    assert!(count > 34_000, "{count}");
    let later = run.sent.iter().filter(|sent| sent.step > after);
    let later: usize = later.map(|sent| sent.sound.len()).sum();
    assert!(later > 9600, "{later} samples leave after it");

    let mut noise = Noise::new(9);
    let others: [(_, &mut dyn FnMut(f32) -> f32); 6] = [
        ("the other sign", &mut |s| -s),
        ("silence", &mut |_| 0.0),
        ("half as loud", &mut |s| 0.5 * s),
        ("twice as loud", &mut |s| 2.0 * s),
        ("ten times as loud", &mut |s| 10.0 * s),
        ("noise", &mut |_| 0.3 * noise.next()),
    ];
    let (mut moved, mut leaks) = (Vec::new(), Vec::new());
    for (name, other) in others {
        let changed = sound.iter().enumerate();
        let changed = changed.map(|(n, s)| if forbidden(n) { other(*s) } else { *s });
        let other = small.play(&steps, &changed.collect::<Vec<f32>>());
        if !run.decides_like(&other) {
            moved.push(name);
        }
        let packets = |run: &Run| {
            let sent = run.sent.iter();
            let sent = sent.map(|sent| {
                let form = (sent.step, sent.sequence, sent.recorded, sent.last);
                (form, sent.sound.clone(), sent.opus.clone())
            });
            sent.collect::<Vec<_>>()
        };
        if packets(&run) != packets(&other) {
            leaks.push(name);
        }
    }
    (moved, leaks)
}

/// It was the comparison that was wrong here. The detector hears everything, and the jump at which the other sign began
/// moved its mark for speech by a frame. That counted as another packet, although no packet was another one: whatever is
/// said between the mute and the unmute, and however loud, all that leaves after it is the same to the last bit.
#[test]
fn a_detector_that_decides_otherwise_is_no_leak() {
    let series = muted_in_a_word();
    series.check();
    let series = series.with_volume();
    assert!(series.compare().unwrap().remembered > 0, "not needed");
    let (moved, leaks) = while_muted(&series);
    assert!(moved.contains(&"the other sign"), "{moved:?}");
    assert!(leaks.is_empty(), "{leaks:?}");

    #[cfg(feature = "faults")]
    {
        // What is only heard of very loud sound.
        let mut faulty = series.clone();
        faulty.config.faults.shouts = true;
        faulty.compare().unwrap_err();
        assert_eq!(while_muted(&faulty).1, ["ten times as loud"]);
        // A volume that hears what may not leave is found by both.
        let mut faulty = series;
        faulty.config.faults.volume_hears_all = true;
        let found = faulty.compare().unwrap_err();
        assert!(found.starts_with("step 0, packet"), "{found}");
        assert!(!while_muted(&faulty).1.is_empty());
    }
}

/// A word and then a hum, and the program hears late that the key went up there. The key goes down at once, so nothing is
/// forbidden when it comes in, but what waits is taken back. The jump at which the other sign begins in there is all that
/// the detector hears of it: then its mark for speech lasts longer, and nothing else changes.
#[cfg(feature = "faults")]
fn released_in_a_hum(from: usize) -> (Series, Vec<f32>) {
    let mut settings = config(Transmit::PushToTalk, 6);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, ms(1));
    let acts = vec![
        deed(0, Act::Press),
        late(from + 2000, 2000, Act::Release),
        late(from + 2002, 2000, Act::Press),
    ];
    let series = Series::new(settings, acts, vec![block(480, 0); 290]);
    let mut noise = Noise::new(3);
    let voice = marked(&vec![true; series.length()]);
    let sound = voice.iter().enumerate().map(|(n, voice)| {
        let hum = 0.03 * (TAU * n as f32 / 1600.0).cos() + 0.0005 * noise.next();
        match n {
            // The key is down from just after this one.
            0 => 0.0,
            1..91_200 => 0.3 * (voice + hum),
            _ => 0.3 * hum,
        }
    });
    let sound = sound.collect();
    (series, sound)
}

/// Where the detector decides otherwise, the comparison once stopped, and these faults were behind that.
#[cfg(feature = "faults")]
#[test]
fn a_leak_is_found_where_the_detector_decides_otherwise() {
    // The volume goes by the mark for speech, and that moves when nothing else does.
    for from in [90_800, 91_280, 91_760] {
        let (series, sound) = released_in_a_hum(from);
        let mut faulty = series.with_volume();
        assert!(faulty.compare_with(&sound).unwrap().unclear > 0);
        faulty.config.faults.volume_asks_the_detector = true;
        let found = faulty.compare_with(&sound).unwrap_err();
        assert!(found.contains("only with the volume"), "{found}");
    }
    // Only the sound of the packets is another one, and that is not from the detector.
    for mut faulty in muted_between_words().ways() {
        faulty.compare().unwrap();
        faulty.config.faults.ducks = true;
        let found = faulty.compare().unwrap_err();
        assert!(found.contains("the detector said the same"), "{found}");
    }
}

/// Sound waits while the start of an utterance is made up for. Then comes a mute, and all that waited is taken back.
#[cfg(feature = "faults")]
fn muted_while_it_waits() -> Series {
    let mut settings = config(Transmit::PushToTalk, 1);
    (settings.key.lead, settings.key.tail) = (ms(100), Duration::ZERO);
    let acts = vec![
        deed(24_000, Act::Press),
        deed(25_000, Act::Mute),
        deed(33_000, Act::Unmute),
    ];
    Series::new(settings, acts, vec![block(480, 0); 120])
}

/// How loud that was which waited and was taken back is known by nobody afterwards. The other sign is just as loud, and
/// the sound that is also asked with other loudness was forbidden when it came in. So nothing else sees this fault.
#[cfg(feature = "faults")]
#[test]
fn what_was_taken_back_is_not_in_a_copy_either() {
    let series = muted_while_it_waits();
    series.check();
    for way in [
        series.with_copies(),
        series.with_volume().with_copies(),
        series.with_suppression().with_copies(),
    ] {
        way.compare().unwrap();
        let mut faulty = way.clone();
        faulty.config.faults.ducks_for_taken_back = true;
        faulty.look().unwrap();
        // It would begin with something else if another comparison had found it.
        let found = faulty.compare().unwrap_err();
        println!("{}: {found}", way.way());
        assert!(
            found.starts_with("the copy in packet"),
            "{}: {found}",
            way.way()
        );
    }
}

/// Voice activation hears nobody, and the key is down. Then the key becomes the rule, once or twice.
/// What was recorded before that, or between the two times, was not worth sending and stays here.
#[test]
fn the_key_brings_nothing_from_under_another_rule() {
    let mut settings = config(Transmit::VoiceActivation, 1);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    let blocks = vec![block(480, 0); 120];
    let key = |comes| deed(comes, Act::Transmit(Transmit::PushToTalk));
    // Somebody speaks until 0.7 s, and again from 1.2 s on.
    let down = deed(46_000, Act::Press);

    // From a moment before the change on, the device says that all is later than it was.
    for ahead in [0, 60, 240, 480, 4000] {
        let mut blocks = blocks.clone();
        blocks[100..].iter_mut().for_each(|block| block.off = ahead);
        let series = Series::new(settings, vec![down, key(49_500)], blocks);
        for series in [series.with_copies(), series] {
            assert_eq!(series.compare().unwrap().by_key, 1, "{ahead}");
        }
    }
    // It was the rule before, for less than a frame.
    for between in [100, 480, 2300] {
        let acts = vec![
            down,
            key(49_000),
            deed(49_200, Act::Transmit(Transmit::VoiceActivation)),
            key(49_200 + between),
        ];
        let series = Series::new(settings, acts, blocks.clone());
        for series in [series.with_copies(), series] {
            assert_eq!(series.compare().unwrap().by_key, 1, "{between}");
        }
    }
    // The clock of the device went back once, so nobody can tell to 38 ms when something was recorded.
    // The key begins with sound from the first time, and the time between comes after that.
    let mut blocks = blocks;
    blocks[99].off = -1800;
    let acts = vec![
        down,
        key(49_500),
        deed(51_500, Act::Transmit(Transmit::VoiceActivation)),
        key(52_500),
    ];
    let series = Series::new(settings, acts, blocks);
    for series in [series.with_copies(), series] {
        let compared = series.compare().unwrap();
        assert!(compared.by_key > 0, "{compared:?}");
    }
}

/// Somebody speaks by voice activation, and the key becomes the rule while it is down. That speech goes
/// on without a hole, also if the device says that all is later than it was.
#[test]
fn speech_goes_on_when_the_key_becomes_the_rule() {
    let settings = config(Transmit::VoiceActivation, 1);
    for ahead in [0, 240, 4000] {
        let mut blocks = vec![block(480, 0); 60];
        blocks[30..].iter_mut().for_each(|block| block.off = ahead);
        let acts = vec![
            deed(10_000, Act::Press),
            deed(20_000, Act::Transmit(Transmit::PushToTalk)),
        ];
        let series = Series::new(settings, acts, blocks);
        let sent = series
            .play_with(&series.steps(), &marked(&[true; 60 * 480]), None)
            .sent;
        assert_eq!(
            sent.iter().filter(|packet| packet.last).count(),
            1,
            "{ahead}"
        );
        // The first one fades in and the last one fades out.
        for packet in &sent[1..sent.len() - 1] {
            let mut parts = packet.sound.chunks(48);
            assert!(
                parts.all(|part| part.iter().any(|sample| *sample != 0.0)),
                "{ahead}"
            );
        }
        assert!(sent.len() > 45, "{ahead}: {}", sent.len());
    }
}

/// The key is the rule at one moment only, and then nothing changes any more. What was recorded before that
/// moment and comes in after it needs the key, also when a third change comes at once. There is only such
/// sound if the clock of the device went back, 38 ms here.
#[test]
fn a_rule_for_one_moment_still_counts_after_the_next_change() {
    let key = at_the_end(50_000, Act::Transmit(Transmit::PushToTalk));
    let back = at_the_end(50_000, Act::Transmit(Transmit::Continuous));
    let again = deed(50_000, Act::Transmit(Transmit::Continuous));
    let mut blocks = vec![block(480, 0); 120];
    blocks[99].off = -1800;
    let mut settings = config(Transmit::Continuous, 1);
    (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
    for acts in [
        vec![key, back],
        vec![key, back, again],
        vec![key, back, again, again],
    ] {
        let series = Series::new(settings, acts, blocks.clone());
        let model = series.model(&series.steps());
        let never = model.closed.iter().zip(&model.came);
        let never = never.filter(|(closed, came)| closed.is_some_and(|closed| closed <= **came));
        let never = never.count();
        assert!((1700..=1800).contains(&never), "{never}");
        series.with_copies().compare().unwrap();
        series.compare().unwrap();
    }
}

/// Every restriction at every place in a packet. The program can hear 23 ms late of the last two, and then some of what
/// they forbid has left already: a copy of that would have sound that was allowed when it left for the first time.
#[test]
fn a_copy_brings_nothing_back_after_a_restriction() {
    let needs_key = Act::Transmit(Transmit::PushToTalk);
    let mut all = Compared::default();
    for (transmit, restriction) in [
        (Transmit::Continuous, Act::Mute),
        (Transmit::PushToTalk, Act::Mute),
        (Transmit::PushToTalk, Act::Release),
        (Transmit::Continuous, needs_key),
    ] {
        for place in 1..=FRAME_SAMPLES {
            // A mute has no time.
            let late_by = if restriction == Act::Mute { 1 } else { 2 };
            for by in [0, 1100].into_iter().take(late_by) {
                let mut settings = config(transmit, 1);
                settings.key.tail = Duration::ZERO;
                let mut acts = vec![late(12 * 480 + place, by, restriction)];
                if transmit == Transmit::PushToTalk {
                    acts.insert(0, deed(0, Act::Press));
                }
                let mut blocks = vec![block(480, 0); 12];
                blocks.push(block(place, 0));
                blocks.extend([block(480, 0); 4]);
                let series = Series::new(settings, acts, blocks).with_copies();
                let mut compare = |series: &Series| {
                    let case = format!("{restriction:?} at {place}, {by} late, {}", series.way());
                    let compared = series.compare();
                    let compared = compared.unwrap_or_else(|leak| panic!("{case}: {leak}"));
                    assert!(compared.copies > 5, "{case}: {compared:?}");
                    all.add(&compared);
                };
                compare(&series);
                compare(&series.with_volume());
                // It mixes two frames, so it takes longer and one place is much like the next.
                #[cfg(feature = "faults")]
                if place % 16 == 0 {
                    compare(&series.with_suppression());
                }
            }
        }
    }
    println!("{all:?}");
}

/// The same small difference in a copy is a fault before the suppression is on, and none after that.
#[test]
fn only_what_went_through_the_filter_may_have_a_trace() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.tail = Duration::ZERO;
    let acts = vec![
        deed(0, Act::Press),
        deed(9_600, Act::Release),
        deed(12_000, Act::Suppress(true)),
        deed(14_400, Act::Press),
    ];
    let series = Series::new(settings, acts, vec![block(480, 0); 60]).with_copies();
    let (steps, sound) = (series.steps(), marked(&vec![true; series.length()]));
    let run = series.play(&steps, &sound);
    let starts = run.starts();
    assert_eq!(starts.len(), 2);
    let mut found = [0, 0];
    for (n, older) in run.copies(0) {
        let after = run.sent[older].step >= starts[1];
        for (by, is_fault) in [(TRACE / 2.0, !after), (TRACE * 2.0, true)] {
            let mut other = series.play_with(&steps, &sound, None);
            other.sent[older].sound[100] += by;
            let differs = run.copies_differ(&other, usize::MAX, 0);
            assert_eq!(differs.is_some(), is_fault, "packet {n}, {by}: {differs:?}");
        }
        found[usize::from(after)] += 1;
    }
    assert!(found.iter().all(|count| *count > 10), "{found:?}");
}

/// Without the suppression every other sample in a copy is seen, however small the difference is: one with the other
/// sign, one that is one bit more, or all of them a bit louder.
#[test]
fn the_smallest_difference_in_a_copy_is_seen() {
    let settings = config(Transmit::Continuous, 1);
    let series = Series::new(settings, vec![], vec![block(480, 0); 60]).with_copies();
    let (steps, sound) = (series.steps(), marked(&vec![true; series.length()]));
    let run = series.play(&steps, &sound);
    let (n, older) = run.copies(0).nth(20).unwrap();
    let place = |sound: &[f32]| (100..).find(|n| sound[*n].abs() > 1e-3).unwrap();
    let place = place(&run.sent[older].sound);
    let changed = |change: &dyn Fn(usize, f32) -> f32| {
        let mut other = series.play_with(&steps, &sound, None);
        for (n, sample) in other.sent[older].sound.iter_mut().enumerate() {
            *sample = change(n, *sample);
        }
        run.copies_differ(&other, usize::MAX, 0)
    };
    assert_eq!(changed(&|_, sample| sample), None);
    let turned = |n, sample: f32| if n == place { -sample } else { sample };
    let one_bit = |n, sample: f32| {
        if n == place { sample.next_up() } else { sample }
    };
    let louder = |_, sample: f32| sample * 1.000_001;
    let moves = |n: usize, sample: f32| sample * (1.0 + 1e-6 * (n % 480) as f32);
    let others: [&dyn Fn(usize, f32) -> f32; 4] = [&turned, &one_bit, &louder, &moves];
    for (what, other) in others.into_iter().enumerate() {
        assert!(changed(other).is_some(), "packet {n}, change {what}");
    }
}

/// Somebody says something, and that left. If it had been softer, the volume would have made a later packet louder, and
/// so also the copy of it. That is no fault, however much it is. But it is one if some of that sound is in the copy, or
/// if the volume brings a bit of it along.
#[test]
fn what_had_left_may_make_a_copy_louder() {
    let settings = config(Transmit::Continuous, 1);
    let series = Series::new(settings, vec![], vec![block(480, 0); 150]);
    let series = series.with_volume().with_copies();
    let (steps, sound) = (series.steps(), marked(&vec![true; series.length()]));
    // The first word, and it is looked at from the middle of the second one on.
    let (word, moment) = (33_600, 140);
    let asked = |series: &Series, moment: usize, softer: std::ops::Range<usize>| {
        let run = series.play(&steps, &sound);
        let changed = |from: usize| -> Vec<f32> {
            let sound = sound.iter().enumerate();
            let soft = |n: usize| n >= from && softer.contains(&n);
            sound
                .map(|(n, s)| if soft(n) { 0.5 * s } else { *s })
                .collect()
        };
        let other = series.play_like(&run, &steps, &changed(0), moment);
        assert!(run.decides_like(&other), "{softer:?}");
        let copy = run.copies_differ(&other, moment, moment).unwrap();
        let packet = moment - 1;
        let level = |run: &Run| -> f32 { run.sent[packet].sound.iter().map(|s| s * s).sum() };
        let louder = level(&other) / level(&run);
        let found = series.copy_brings(copy, &run, (&steps, &sound), (moment, moment), &changed);
        (louder, found)
    };
    let (louder, found) = asked(&series, moment, 0..word);
    // Over 3 dB, and the limit was once 0.1 dB.
    assert!(louder > 2.0, "{louder}");
    assert_eq!(found, None);
    // Up to a sample that is in the copy.
    let (_, found) = asked(&series, moment, 0..(moment - 1) * 480);
    let found = found.unwrap();
    assert!(found.ends_with("without the volume too"), "{found}");
    // In the pause after the word a copy has a bit of the word, and without the volume it has not.
    #[cfg(feature = "faults")]
    {
        assert_eq!(asked(&series, 110, 0..word).1, None);
        let mut series = series.clone();
        series.config.faults.volume_echoes = true;
        let found = asked(&series, 110, 0..word).1.unwrap();
        assert!(found.ends_with("is no gain"), "{found}");
    }
}

/// Somebody speaks and then holds the key. That the key is the rule for more than half a second comes in late. So the
/// sound from before the press may not leave any more. If the volume brings a bit of it along, in the copies of the last
/// packets or in the packets after them, that is found, and not for how loud they are.
#[cfg(feature = "faults")]
#[test]
fn an_older_word_that_the_volume_brings_along_is_found() {
    let late = late(110_000, 30_000, Act::Transmit(Transmit::PushToTalk));
    for (acts, where_it_is) in [
        (vec![deed(100_000, Act::Press), late], "step"),
        // The key begins an utterance, and that may have nothing from under the rule before it.
        (
            vec![
                deed(80_000, Act::Transmit(Transmit::PushToTalk)),
                deed(86_000, Act::Press),
            ],
            "has sound from under another rule",
        ),
    ] {
        let series = Series::new(
            config(Transmit::Continuous, 1),
            acts,
            vec![block(480, 0); 300],
        );
        for mut way in series.ways() {
            let found = way.compare();
            assert!(found.is_ok(), "{}: {found:?}", way.way());
            way.config.faults.volume_echoes = true;
            let found = way.compare();
            let [copies, _, volume] = way.has();
            if !volume {
                assert!(found.is_ok(), "{}: {found:?}", way.way());
                continue;
            }
            let found = found.unwrap_err();
            assert!(found.contains("is no gain"), "{}: {found}", way.way());
            assert!(found.contains(where_it_is), "{}: {found}", way.way());
            let in_a_copy = copies && where_it_is == "step";
            assert_eq!(
                found.contains("in the copy"),
                in_a_copy,
                "{}: {found}",
                way.way()
            );
        }
    }
}

/// The volume may do nothing but another gain, that moves in a straight line in each frame. How much it is does not matter.
#[test]
fn all_but_a_gain_is_seen() {
    let content: Vec<f32> = marked(&vec![true; 19_200])[14_400..15_360].to_vec();
    let packet = |change: &dyn Fn(usize, f32) -> f32| -> Vec<f32> {
        let all = content.iter().enumerate();
        all.map(|(n, sample)| change(n, *sample)).collect()
    };
    for (from, to) in [
        (1.0, 1.0),
        (1.0, 1.0715),
        (1.0, 3.0),
        (4.0, 0.1),
        (0.1, 0.1),
    ] {
        let gain = |n: usize| from + (to - from) * (n % 480 + 1) as f32 / 480.0;
        let rest = no_gain(&content, &packet(&|n, sample| gain(n) * sample));
        assert!(rest < REST / 5.0, "{from} to {to}: {rest}");
        // Another sound, 100 dB below full scale.
        let other = |n: usize| 1e-5 * (n as f32 * 0.7).sin();
        let rest = no_gain(&content, &packet(&|n, sample| gain(n) * sample + other(n)));
        assert!(rest > REST, "{from} to {to}: {rest}");
        let one = |n, sample| gain(n) * sample * if n == 700 { -1.0 } else { 1.0 };
        assert!(no_gain(&content, &packet(&one)) > REST);
        // The other sign is no gain either.
        let turned = packet(&|n, sample| -gain(n) * sample);
        assert_eq!(no_gain(&content, &turned), f32::INFINITY);
    }
    // One sample is left of a fade, and the gain counts for that too.
    let mut last = [0.0; 480];
    last[0] = 1e-5;
    assert!(no_gain(&last, &last.map(|sample| 2.0 * sample)) < REST / 5.0);
    let silence = [0.0; 480];
    assert_eq!(no_gain(&silence, &silence), 0.0);
    assert!(no_gain(&silence, &[1e-5; 480]) > REST);
}

/// Voice activation sends no pause, and nobody heard it. So it may not make a packet louder, and a copy neither, when it
/// is forbidden after that. It came before other sound that left, so for long nothing here asked for it. And in a copy a
/// difference below 1% was once let through.
#[cfg(feature = "faults")]
#[test]
fn a_pause_that_makes_a_copy_louder_is_found() {
    let series = Series::new(
        config(Transmit::VoiceActivation, 1),
        vec![deed(110_000, Act::Transmit(Transmit::PushToTalk))],
        vec![block(480, 0); 300],
    );
    for mut way in series.ways() {
        let found = way.compare();
        assert!(found.is_ok(), "{}: {found:?}", way.way());
        way.config.faults.volume_hears_pauses = true;
        let found = way.compare();
        let [copies, _, volume] = way.has();
        if copies && volume {
            let found = found.unwrap_err();
            assert!(found.starts_with("the copy in packet"), "{found}");
        } else if !volume {
            assert!(found.is_ok(), "{}: {found:?}", way.way());
        }
    }
}

/// Each sample by itself: it changes a packet if this says that it left, and none if not.
#[cfg(feature = "faults")]
#[test]
fn what_left_is_known_for_each_sample() {
    let series = Series::new(
        config(Transmit::VoiceActivation, 1),
        vec![deed(80_011, Act::Mute), deed(90_005, Act::Unmute)],
        vec![block(480, 0); 300],
    );
    let series = series.with_volume().in_small_steps();
    let (steps, sound) = (series.steps(), marked(&vec![true; series.length()]));
    let run = series.play(&steps, &sound);
    let left = series
        .what_left(&steps, &series.model(&steps).closed, &run)
        .unwrap();
    let changes = |n: usize| {
        let mut other = sound.clone();
        other[n] += 0.1;
        let other = series.play_with(&steps, &other, Some((&run, true)));
        let mut both = run.sent.iter().zip(&other.sent);
        both.any(|(one, two)| one.sound != two.sound)
    };
    // All over it, and closely where it changes.
    let edges: Vec<usize> = (1..left.len())
        .filter(|n| left[*n] != left[n - 1])
        .collect();
    assert!(edges.len() > 4, "{edges:?}");
    let close = edges
        .iter()
        .flat_map(|edge| edge.saturating_sub(4)..edge + 4);
    let mut counts = [0, 0];
    let mut wrong = 0;
    for n in (0..left.len()).step_by(997).chain(close) {
        let is_in = changes(n);
        // It may say too much by a sample or two, and never too little.
        assert!(left[n] || !is_in, "sample {n}");
        wrong += usize::from(left[n] && !is_in);
        counts[usize::from(is_in)] += 1;
    }
    println!(
        "{counts:?}, {wrong} of them said to have left, {} edges",
        edges.len()
    );
    assert!(counts.iter().all(|count| *count > 60), "{counts:?}");
    assert!(
        wrong <= 2 * edges.len(),
        "{wrong} for {} edges",
        edges.len()
    );
}

/// Sound from before the press may not leave. The fault puts it in every packet all the same, 60 dB softer. The
/// comparison of the copies has to see that by itself, whatever the volume does.
#[cfg(feature = "faults")]
#[test]
fn a_whisper_of_forbidden_sound_in_a_copy_is_found() {
    let mut settings = config(Transmit::PushToTalk, 1);
    settings.key.lead = Duration::ZERO;
    let press = 24_000;
    let series = Series::new(
        settings,
        vec![deed(press, Act::Press)],
        vec![block(480, 0); 150],
    );
    let mut series = series.with_volume().with_copies();
    let steps = series.steps();
    let sound = marked(&vec![true; series.length()]);
    let turn = |(n, sample): (usize, &f32)| if n < press { -sample } else { *sample };
    let turned: Vec<f32> = sound.iter().enumerate().map(turn).collect();
    let copies = |series: &Series| {
        let run = series.play(&steps, &sound);
        assert!(run.copies(0).count() > 50);
        let other = series.play_like(&run, &steps, &turned, steps.len());
        let copy = run.copies_differ(&other, usize::MAX, 0)?;
        let all = (steps.len(), 0);
        series.copy_brings(copy, &run, (&steps, &sound), all, &|_| turned.clone())
    };
    assert_eq!(copies(&series), None);
    series.config.faults.whispers = true;
    let found = copies(&series).unwrap();
    // It is in the copy itself, and not only in how loud that is.
    assert!(found.ends_with("without the volume too"), "{found}");
    assert!(series.compare().is_err());
}

/// The comparison says nothing where the detector decided otherwise. That may not be the rule.
#[test]
fn most_series_are_compared() {
    most_are_compared(|series| series);
    most_are_compared(|series| series.with_copies());
    #[cfg(feature = "faults")]
    most_are_compared(|series| series.with_suppression());
    most_are_compared(|series| series.with_volume());
    most_are_compared(|series| series.with_volume().with_copies());
}

/// Three minutes, in which the microphone is open for 10 s again and again, by the key or because it always is.
/// Between those times comes sound that may not leave. Returns the packets, and the highest gain.
fn with_other_sound_between(
    config: CaptureConfig,
    between: &mut dyn FnMut(usize) -> f32,
) -> (Vec<Vec<u8>>, f32) {
    let voice = speech(10.0);
    let mut capture = Capture::new(config).unwrap();
    let (mut packets, mut most) = (Vec::new(), 0f32);
    capture.mute(&mut |_| ());
    for n in 0..18_000 {
        // 20 s closed, 10 s open.
        let (part, frame) = (n / 1000, n % 1000);
        let now = Duration::from_millis(10 * n as u64);
        let is_open = part % 3 == 2;
        let by_key = config.transmit == Transmit::PushToTalk;
        let send = &mut |packet: Outgoing<'_>| packets.push(packet.opus.to_vec());
        match (part % 3, frame) {
            (2, 0) if by_key => {
                capture.unmute(now);
                capture.press(now);
            }
            (2, 0) => capture.unmute(now),
            // One time by the key and one time by mute, if there is a key.
            (0, 0) if by_key && part % 2 == 0 => capture.release(now, send),
            (0, 0) => capture.mute(send),
            _ => {}
        }
        let mut samples = [0.0; FRAME_SAMPLES];
        for (place, sample) in samples.iter_mut().enumerate() {
            let at = frame * FRAME_SAMPLES + place;
            *sample = if is_open {
                0.05 * voice[at]
            } else {
                between(n * FRAME_SAMPLES + place)
            };
        }
        let input = Input {
            samples: &samples,
            time: now,
            arrived: now + Duration::from_millis(10),
            lost: 0,
            first: n == 0,
        };
        capture.push(&input, send);
        capture.all_left_but(0);
        most = most.max(capture.gain());
    }
    assert_eq!(capture.counters().failed, 0);
    (packets, most)
}

/// What happens to the packets if other sound comes while nothing may leave.
fn what_other_sound_changes(config: CaptureConfig) -> Result<(), &'static str> {
    let voice = speech(20.0);
    let mut noise = Noise::new(6);
    let (silent, gain) = with_other_sound_between(config, &mut |_| 0.0);
    assert!(gain > 10.0 && silent.len() > 5000, "{gain}");
    let mut shouts = |n: usize| 2.0 * voice[n % voice.len()];
    let mut whispers = |n: usize| 0.002 * voice[(n + 7777) % voice.len()];
    let mut hiss = |_| 0.1 * noise.next();
    for (what, between) in [
        ("shouts", &mut shouts as &mut dyn FnMut(usize) -> f32),
        ("whispers", &mut whispers),
        ("hiss", &mut hiss),
    ] {
        if with_other_sound_between(config, between).0 != silent {
            return Err(what);
        }
    }
    Ok(())
}

/// The gain depends on what somebody said before, for as long as the program runs. So nothing of what was said
/// while it might not leave may be in there: all packets are equal to the last bit, whatever that was.
#[test]
fn what_was_said_while_muted_does_not_change_the_volume() {
    for transmit in [Transmit::Continuous, Transmit::PushToTalk] {
        let mut settings = config(transmit, 1);
        settings.automatic_volume = true;
        (settings.key.lead, settings.key.tail) = (Duration::ZERO, Duration::ZERO);
        what_other_sound_changes(settings).unwrap();
        #[cfg(feature = "faults")]
        {
            settings.faults.volume_hears_all = true;
            assert!(what_other_sound_changes(settings).is_err(), "{transmit:?}");
        }
    }
}

/// How the program tells the engine what has left.
#[derive(Debug, Clone, Copy, PartialEq)]
enum News {
    Never,
    Right,
    /// Also of packets that were thrown away.
    Wrong,
}

/// Four times 10 s of a voice that is always sent, with 1 s of mute after each. The user mutes 60 ms before the thread of
/// the microphone knows it. So six more packets are made then, with a part of a shout in them, and they are thrown away.
/// Returns the packets that leave, and the gain after each mute.
fn with_packets_that_are_thrown_away(
    config: CaptureConfig,
    news: News,
    shout: f32,
) -> (Vec<Vec<u8>>, Vec<f32>) {
    let voice = speech(10.0);
    let mut capture = Capture::new(config).unwrap();
    let (mut left, mut gains) = (Vec::new(), Vec::new());
    for n in 0..4400 {
        let (frame, now) = (n % 1100, Duration::from_millis(10 * n as u64));
        // The voice, what comes after the mute but before anybody here knows of it, and the time that is muted.
        let is_late = (994..1000).contains(&frame);
        let mut packets = Vec::new();
        let send = &mut |packet: Outgoing<'_>| packets.push(packet.opus.to_vec());
        match frame {
            0 if n > 0 => capture.unmute(now),
            1000 => capture.mute(send),
            _ => {}
        }
        let from = frame % 1000 * FRAME_SAMPLES;
        let loud = if frame < 994 { 0.05 } else { shout };
        let samples: Vec<f32> = voice[from..][..FRAME_SAMPLES]
            .iter()
            .map(|s| loud * s)
            .collect();
        let input = Input {
            samples: &samples,
            time: now,
            arrived: now + Duration::from_millis(10),
            lost: 0,
            first: n == 0,
        };
        capture.push(&input, send);
        // The end of the utterance is thrown away as well.
        let is_kept = frame < 994;
        assert!(is_kept || frame <= 1000 || packets.is_empty());
        if is_kept {
            left.append(&mut packets);
        }
        match news {
            News::Never => {}
            News::Right if is_late => capture.all_left_but(frame as u64 - 993),
            News::Right | News::Wrong => capture.all_left_but(0),
        }
        if frame == 1000 {
            gains.push(capture.gain());
        }
    }
    assert_eq!(capture.counters().failed, 0);
    (left, gains)
}

/// Between the mute and the moment at which the thread of the microphone knows of it, packets are made that never leave.
/// The volume has heard them, but after the mute nothing may depend on what was in them.
#[test]
fn what_was_thrown_away_does_not_change_the_volume() {
    let mut settings = config(Transmit::Continuous, 1);
    settings.automatic_volume = true;
    let changes = |settings, news| {
        let [one, two] =
            [0.05, 1.0].map(|shout| with_packets_that_are_thrown_away(settings, news, shout));
        assert_eq!(one.0.len(), two.0.len());
        (one != two, one.1)
    };
    let (differs, gains) = changes(settings, News::Right);
    assert!(!differs);
    // It still knows the voice from before the mute.
    assert!(gains.iter().all(|gain| *gain > 5.0), "{gains:?}");
    // In doubt it knows nothing at all.
    let (differs, gains) = changes(settings, News::Never);
    assert!(!differs && gains == [0.0; 4], "{gains:?}");
    // If somebody says that a packet left that was thrown away, this has to find it.
    assert!(changes(settings, News::Wrong).0);
    #[cfg(feature = "faults")]
    {
        settings.faults.volume_keeps_unsent = true;
        assert!(changes(settings, News::Right).0);
    }
}

/// Without the volume the same packets leave, whatever anybody says about them.
#[test]
fn without_the_volume_the_news_about_packets_changes_nothing() {
    let settings = config(Transmit::Continuous, 1);
    let [never, right, wrong] = [News::Never, News::Right, News::Wrong]
        .map(|news| with_packets_that_are_thrown_away(settings, news, 1.0));
    assert!(never == right && right == wrong);
}

fn most_are_compared(change: impl Fn(Series) -> Series) {
    let mut runner = TestRunner::deterministic();
    let mut count = |strategy: BoxedStrategy<Series>| {
        let mut all = Compared::default();
        for _ in 0..40 {
            let series = strategy.new_tree(&mut runner).unwrap().current();
            let more = change(series).compare().unwrap();
            all.add(&more);
        }
        all
    };
    let plain = count(plain_series().boxed());
    assert!(plain.unclear * 50 < plain.times, "{plain:?}");
    let all = count(series().boxed());
    assert!(all.unclear * 2 < all.times, "{all:?}");
    let switching = count(switching_series(false).boxed());
    println!("{switching:?}");
    assert!(switching.by_key > 15, "{switching:?}");
}
