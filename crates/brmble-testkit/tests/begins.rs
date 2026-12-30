//! Where the program begins again after an unmute while somebody speaks. The judge in `harness/mute` has the same rule once
//! more, in `mute_begins.py`, and goes by it in one case: if speech is lost after an unmute because the voice is soft there.
//!
//! So [begins.txt](begins.txt) has what the program really does, and both sides are held against it: the engine here, and
//! the judge in `harness/tests/test_mute_begins.py`, which makes the same sound. If this fails, the rule of the program has
//! changed, and what the owner decided was about the old one. To make it again: `BRMBLE_WRITE_BEGINS=1 cargo test -p
//! brmble-testkit --test begins`.

use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

use brmble_engine::capture::{Capture, CaptureConfig, Input, Outgoing};

const BLOCK: usize = 480;
const WARM: usize = 300; // blocks of silence before the sound, as the talker waits for it
const SECONDS: usize = 240;

/// The same row of numbers on both sides.
struct Numbers(u32);

impl Numbers {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        self.0 >> 8
    }

    /// From `low` on, and below `high`.
    fn between(&mut self, low: u32, high: u32) -> usize {
        (low + self.next() % (high - low)) as usize
    }
}

/// Pieces of a hum and of noise, each with another level. Every sample is exact in both languages.
fn sound(numbers: &mut Numbers) -> Vec<f32> {
    let mut sound = Vec::new();
    while sound.len() < SECONDS * 48_000 {
        let length = numbers.between(960, 12_000);
        let softer = f32::from(1_u16 << numbers.between(2, 11));
        let hums = numbers.between(0, 4) > 0;
        let period = numbers.between(160, 480);
        for n in 0..length {
            let sample = if hums {
                (n % period) as f32 / 512.0 - 0.25
            } else {
                numbers.next() as f32 / 8_388_608.0 - 1.0
            };
            sound.push(sample / softer);
        }
    }
    sound.truncate(SECONDS * 48_000);
    sound
}

/// For each unmute: its sample, that of the mute after it, and how many samples of the sound after it did not leave.
///
/// Then the same unmutes once more, each with a mute within a block of the moment at which the program began to send. So the
/// one or the other comes first, and a rule that decides a block too early or too late differs.
fn table() -> String {
    let mut numbers = Numbers(7);
    let sound = sound(&mut numbers);
    let mut unmutes = Vec::new();
    let mut at = 48_000;
    while at + 48_000 < sound.len() {
        let until = at + numbers.between(24_000, 36_000);
        unmutes.push((at, until));
        at = until + numbers.between(4_800, 24_000);
    }
    let mut table = String::from("unmute mute lost\n");
    let left = first_packets(&sound, &unmutes);
    write_rows(&mut table, &unmutes, &left);
    let near = |((at, _), left): (&(usize, usize), &Option<Left>)| {
        let until = left.as_ref()?.end + numbers.between(0, 961) - BLOCK;
        Some((*at, until.max(at + 1)))
    };
    let unmutes: Vec<_> = unmutes.iter().zip(&left).filter_map(near).collect();
    table.push('\n');
    write_rows(&mut table, &unmutes, &first_packets(&sound, &unmutes));
    table
}

/// The first packet after an unmute, in samples of the sound.
struct Left {
    /// Of its first sample, or 0 if that is from before the sound.
    first: usize,
    /// The end of the block with which it left.
    end: usize,
}

fn write_rows(table: &mut String, unmutes: &[(usize, usize)], left: &[Option<Left>]) {
    for ((at, until), left) in unmutes.iter().zip(left) {
        let lost = left.as_ref().map_or("-".into(), |left| {
            left.first.saturating_sub(*at).to_string()
        });
        let _ = writeln!(table, "{at} {until} {lost}");
    }
}

fn first_packets(sound: &[f32], unmutes: &[(usize, usize)]) -> Vec<Option<Left>> {
    let start = WARM * BLOCK;
    let time =
        |sample: usize| Duration::from_nanos((sample as u64 * 1_000_000_000).div_ceil(48_000));
    // It catches up by leaving out some sound, also at the start of the first packet. Without that a packet says where the
    // utterance begins. The moment itself does not depend on it.
    let mut config = CaptureConfig::default();
    config.faults.keep_delay = true;
    let mut capture = Capture::new(config).unwrap();
    capture.mute(&mut |_| ());
    let mut left: Vec<_> = unmutes.iter().map(|_| None).collect();
    let mut commands = unmutes
        .iter()
        .enumerate()
        .flat_map(|(n, (at, until))| [(*at, Some(n)), (*until, None)])
        .peekable();
    let mut now = None;
    let silence = [0.0; BLOCK];
    let blocks = (0..WARM).map(|_| &silence[..]);
    for (number, samples) in blocks.chain(sound.chunks(BLOCK)).enumerate() {
        let end = (number + 1) * BLOCK;
        while let Some((sample, unmute)) = commands.next_if(|(sample, _)| start + *sample < end) {
            match unmute {
                Some(_) => capture.unmute(time(start + sample)),
                None => capture.mute(&mut |_| ()),
            }
            now = unmute;
        }
        let mut send = |packet: Outgoing<'_>| {
            if let Some(left) = now.map(|n| &mut left[n]) {
                let recorded = packet.recorded.as_nanos() as f64 * 48e3 / 1e9;
                left.get_or_insert(Left {
                    first: (recorded.round() as usize).saturating_sub(start),
                    end: end - start,
                });
            }
        };
        let input = Input {
            samples,
            time: time(number * BLOCK),
            arrived: time(end),
            lost: 0,
            first: number == 0,
        };
        capture.push(&input, &mut send);
    }
    left
}

#[test]
fn the_table_has_where_the_program_begins() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/begins.txt");
    let now = table();
    if std::env::var_os("BRMBLE_WRITE_BEGINS").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap().replace('\r', "");
    assert!(
        kept == now,
        "The program begins at another moment after an unmute. The judge of the mute test has to know that first: see the \
         top of this file"
    );
}
