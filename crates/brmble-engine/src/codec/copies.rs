//! A copy of an older packet inside a newer one, for when the older one gets lost.
//!
//! The copy is in the padding of the newer packet, as an extension of Opus
//! (draft-ietf-mlcodec-opus-extension). A decoder skips padding, and an extension that it does not know, so it
//! makes the same sound of this packet with and without the copy.
//!
//! ```text
//! TOC, code 3 | 0x41: 1 frame, padding | length of the padding | the frame | padding
//! padding: 121 << 1 | 1 | length of the rest | 'B' | version | the older packet, as it was
//! ```
//!
//! Only a packet of 10 ms with one frame carries a copy, and only of a packet like it.

use super::{FRAME_SAMPLES, MAX_PACKET_BYTES, Packet};

/// How many packets back the copied one is. A network often loses 20 ms at a time. Those two packets then have
/// their copies in the next two, and the wait for them is 20 ms.
pub const DISTANCE: u64 = 2;

/// What a copy adds to a packet, next to its own bytes, if both are small as at 43 kb/s. In a hundred packets per
/// second that is 4.8 kb/s.
pub const OVERHEAD: usize = 6;

/// The numbers 120 to 126 are for experiments. libopus uses 124 and 126 already.
const ID: u8 = 121;
/// The first two bytes of an experiment should say which one it is, and its version.
const MARK: [u8; 2] = [b'B', 1];

/// The two lowest bits of the first byte say how many frames there are. 0 is one frame, and 3 is a number that
/// follows, with padding if there is any.
const CODE: u8 = 3;
/// One frame, and there is padding.
const ONE_WITH_PADDING: u8 = 0x41;
const STEREO: u8 = 4;

/// Makes the packets that carry a copy. Keeps the last ones for that.
#[derive(Debug, Clone)]
pub struct Copier {
    kept: [Kept; DISTANCE as usize],
}

#[derive(Debug, Clone, Copy)]
struct Kept {
    /// `None` if there is nothing.
    sequence: Option<u64>,
    length: usize,
    opus: [u8; MAX_PACKET_BYTES],
}

impl Default for Copier {
    fn default() -> Self {
        let nothing = Kept {
            sequence: None,
            length: 0,
            opus: [0; MAX_PACKET_BYTES],
        };
        Self {
            kept: [nothing; DISTANCE as usize],
        }
    }
}

impl Copier {
    /// Keeps a packet, to be copied into a later one. Every packet has to come here, also while no copies are
    /// sent. `sequence` counts in units of 10 ms.
    pub fn keep(&mut self, sequence: u64, opus: &[u8]) {
        let kept = &mut self.kept[(sequence % DISTANCE) as usize];
        kept.sequence = None;
        if let Some(room) = kept.opus.get_mut(..opus.len()) {
            room.copy_from_slice(opus);
            kept.length = opus.len();
            kept.sequence = Some(sequence);
        }
    }

    /// For the start of new speech, which never carries a copy of what was said before.
    pub fn forget(&mut self) {
        for kept in &mut self.kept {
            kept.sequence = None;
        }
    }

    /// This packet with the copy of the one from [`DISTANCE`] places back. `None` if there is no such packet, if
    /// one of the two is no single frame of 10 ms, or if both do not fit together. Then send it as it is.
    ///
    /// Call it before [`keep`](Self::keep), which takes the place of that older packet.
    pub fn attach<'a>(
        &self,
        sequence: u64,
        opus: &[u8],
        out: &'a mut [u8; MAX_PACKET_BYTES],
    ) -> Option<&'a [u8]> {
        let kept = &self.kept[(sequence % DISTANCE) as usize];
        if kept.sequence? != sequence.checked_sub(DISTANCE)? {
            return None;
        }
        let copy = &kept.opus[..kept.length];
        if !are_alike(opus, copy) {
            return None;
        }
        write(opus, copy, out)
    }
}

/// Both are one frame of 10 ms without anything else in the packet, and both have as many channels.
fn are_alike(opus: &[u8], copy: &[u8]) -> bool {
    let is_single = |packet: &[u8]| {
        packet.first().is_some_and(|toc| toc & CODE == 0)
            && Packet::parse(packet).is_ok_and(|packet| packet.samples() == FRAME_SAMPLES)
    };
    is_single(opus) && is_single(copy) && opus[0] & STEREO == copy[0] & STEREO
}

fn write<'a>(opus: &[u8], copy: &[u8], out: &'a mut [u8; MAX_PACKET_BYTES]) -> Option<&'a [u8]> {
    let mut to = Writer { out, length: 0 };
    let (toc, frame) = opus.split_first()?;
    let content = MARK.len() + copy.len();
    let padding = 1 + content / 255 + 1 + content;
    to.add(&[toc | CODE, ONE_WITH_PADDING])?;
    // Every 255 stands for 254 bytes and says that there is one more number.
    let whole = (padding - 1) / 254;
    for _ in 0..whole {
        to.add(&[255])?;
    }
    to.add(&[(padding - 254 * whole) as u8])?;
    to.add(frame)?;
    to.add(&[ID << 1 | 1])?;
    // Here 255 stands for 255 bytes.
    for _ in 0..content / 255 {
        to.add(&[255])?;
    }
    to.add(&[(content % 255) as u8])?;
    to.add(&MARK)?;
    to.add(copy)?;
    let Writer { out, length } = to;
    Some(&out[..length])
}

struct Writer<'a> {
    out: &'a mut [u8; MAX_PACKET_BYTES],
    length: usize,
}

impl Writer<'_> {
    fn add(&mut self, bytes: &[u8]) -> Option<()> {
        let end = self.length.checked_add(bytes.len())?;
        self.out.get_mut(self.length..end)?.copy_from_slice(bytes);
        self.length = end;
        Some(())
    }
}

/// A packet from the network that carries a copy, taken apart. Both packets in it are checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Opened<'a> {
    toc: u8,
    frame: &'a [u8],
    copy: &'a [u8],
}

impl<'a> Opened<'a> {
    /// `None` if there is no copy in it, or none that can be used. Then it is a packet like any other.
    pub fn of(data: &'a [u8]) -> Option<Self> {
        let [toc, ONE_WITH_PADDING, rest @ ..] = data else {
            return None;
        };
        if toc & CODE != CODE {
            return None;
        }
        let (padding, rest) = length_of_padding(rest)?;
        let (frame, padding) = rest.split_at_checked(rest.len().checked_sub(padding)?)?;
        let copy = find(padding)?.strip_prefix(&MARK)?;
        let opened = Self {
            toc: toc & !CODE,
            frame,
            copy,
        };
        // A packet without padding is the only good copy, so there is never a copy inside a copy.
        let mut room = [0; MAX_OPENED];
        are_alike(opened.carrier(&mut room)?, copy).then_some(opened)
    }

    /// The packet from [`DISTANCE`] places back.
    pub fn copy(&self) -> &'a [u8] {
        self.copy
    }

    /// The packet as it was before the copy was added. `None` if it is longer than any packet of Mumble.
    pub fn carrier<'b>(&self, room: &'b mut [u8; MAX_OPENED]) -> Option<&'b [u8]> {
        let out = room.get_mut(..=self.frame.len())?;
        out[0] = self.toc;
        out[1..].copy_from_slice(self.frame);
        Some(out)
    }
}

/// Room for every packet that Mumble allows.
pub const MAX_OPENED: usize = 1024;

/// This packet as it was before a copy was added, if it has one. `None` if there is something where a copy would be and
/// it cannot be taken apart: then nobody knows what would leave with it. No packet of [`Copier`] is like that.
pub fn without_copy<'a>(opus: &'a [u8], room: &'a mut [u8; MAX_OPENED]) -> Option<&'a [u8]> {
    if let Some(opened) = Opened::of(opus) {
        return opened.carrier(room);
    }
    let [toc, ONE_WITH_PADDING, rest @ ..] = opus else {
        return Some(opus);
    };
    if toc & CODE != CODE {
        return Some(opus);
    }
    let (padding, rest) = length_of_padding(rest)?;
    let (_, padding) = rest.split_at_checked(rest.len().checked_sub(padding)?)?;
    padding.iter().all(|byte| *byte == 0).then_some(opus)
}

/// The number of bytes at the end that are padding, and what follows this number.
fn length_of_padding(mut data: &[u8]) -> Option<(usize, &[u8])> {
    let mut length = 0;
    loop {
        let (byte, rest) = data.split_first()?;
        data = rest;
        if *byte < 255 {
            return Some((length + usize::from(*byte), data));
        }
        length += 254;
    }
}

/// What our extension holds. Others may come before it. This reads them as libopus does for a packet of one frame.
/// Every turn takes at least one byte.
fn find(mut padding: &[u8]) -> Option<&[u8]> {
    loop {
        let (first, rest) = padding.split_first()?;
        let (id, has_length) = (first >> 1, first & 1 == 1);
        padding = match (id, has_length) {
            // One byte of real padding, and a rule to repeat what came before in the next frames, of which there
            // are none.
            (0 | 2, true) => rest,
            // The rest is real padding.
            (0 | 2, false) => return None,
            // A step to another frame. Only one of 0 is allowed.
            (1, _) => rest.strip_prefix(&[0]).filter(|_| has_length)?,
            (3..=31, _) => rest.get(usize::from(has_length)..)?,
            _ => {
                let (content, after) = if has_length {
                    long(rest)?
                } else {
                    (rest, &[][..])
                };
                if id == ID {
                    return Some(content);
                }
                after
            }
        };
    }
}

/// The content of an extension with a length in front, and what comes after it.
fn long(mut data: &[u8]) -> Option<(&[u8], &[u8])> {
    let mut length = 0;
    loop {
        let (byte, rest) = data.split_first()?;
        data = rest;
        length += usize::from(*byte);
        if *byte < 255 {
            return data.split_at_checked(length);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Application, Decoder, Encoder, EncoderConfig, raw};
    use proptest::prelude::*;

    /// A tone with noise, so that no two packets are the same.
    fn packets(bitrate: u32, count: usize, frames: usize) -> Vec<Vec<u8>> {
        let mut encoder = Encoder::new(EncoderConfig {
            application: Application::LowDelay,
            ..EncoderConfig::mumble(bitrate)
        })
        .unwrap();
        let mut buffer = [0; MAX_PACKET_BYTES];
        let mut noise = 1u32;
        (0..count)
            .map(|n| {
                let start = n * frames * FRAME_SAMPLES;
                let sound: Vec<f32> = (start..start + frames * FRAME_SAMPLES)
                    .map(|t| {
                        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        let hiss = (noise >> 16) as f32 / 65_536.0 - 0.5;
                        0.3 * (t as f32 * 0.03).sin() + 0.1 * hiss
                    })
                    .collect();
                encoder.encode(&sound, &mut buffer).unwrap().to_vec()
            })
            .collect()
    }

    /// These packets as they are sent, one after the other.
    fn attached(packets: &[Vec<u8>]) -> Vec<Vec<u8>> {
        let mut copier = Copier::default();
        let mut buffer = [0; MAX_PACKET_BYTES];
        let packets = (7..).zip(packets);
        packets
            .map(|(sequence, opus)| {
                let sent = copier.attach(sequence, opus, &mut buffer);
                let sent = sent.unwrap_or(opus).to_vec();
                copier.keep(sequence, opus);
                sent
            })
            .collect()
    }

    #[test]
    fn a_packet_and_its_copy_come_out_as_they_went_in() {
        // From 200 kb/s on the lengths need more than one byte.
        for bitrate in [8_000, 43_000, 72_000, 200_000, 300_000] {
            let packets = packets(bitrate, 20, 1);
            let sent = attached(&packets);
            assert_eq!(sent[..2], packets[..2]);
            for n in 2..packets.len() {
                let opened = Opened::of(&sent[n]).unwrap();
                assert_eq!(opened.copy(), packets[n - 2], "{bitrate}");
                let mut room = [0; MAX_OPENED];
                assert_eq!(opened.carrier(&mut room).unwrap(), packets[n], "{bitrate}");
                let more = sent[n].len() - packets[n].len() - packets[n - 2].len();
                if bitrate <= 72_000 {
                    assert_eq!(more, OVERHEAD, "{bitrate}");
                }
                assert_eq!(Packet::parse(&sent[n]).unwrap().samples(), FRAME_SAMPLES);
            }
        }
    }

    /// libopus has a reader for extensions too, so the format does not depend on how we read the draft.
    #[test]
    fn libopus_finds_the_copy_as_an_extension() {
        for bitrate in [43_000, 72_000, 200_000, 300_000] {
            let packets = packets(bitrate, 10, 1);
            let sent = attached(&packets);
            assert_eq!(raw::extensions(&sent[0]), Ok(Vec::new()));
            for n in 2..packets.len() {
                let content = [&MARK, &packets[n - 2][..]].concat();
                let expected = Ok(vec![(i32::from(ID), content)]);
                assert_eq!(raw::extensions(&sent[n]), expected, "{bitrate}");
            }
        }
    }

    /// As every other client does: it knows nothing about copies and gives the whole packet to libopus.
    #[test]
    fn a_decoder_makes_the_same_sound_with_and_without_the_copy() {
        for bitrate in [43_000, 72_000] {
            let packets = packets(bitrate, 100, 1);
            let sound = |packets: &[Vec<u8>]| {
                let mut decoder = Decoder::new().unwrap();
                let mut out = vec![0.0; packets.len() * FRAME_SAMPLES];
                for (opus, out) in packets.iter().zip(out.chunks_mut(FRAME_SAMPLES)) {
                    let packet = Packet::parse(opus).unwrap();
                    decoder.decode(&packet, out).unwrap();
                }
                out
            };
            let plain = sound(&packets);
            assert!(plain.iter().any(|sample| sample.abs() > 0.1));
            assert_eq!(sound(&attached(&packets)), plain);
        }
    }

    #[test]
    fn only_neighbours_of_10_ms_get_a_copy() {
        let mut buffer = [0; MAX_PACKET_BYTES];
        let short = packets(43_000, 4, 1);
        let mut copier = Copier::default();
        copier.keep(10, &short[0]);
        for (sequence, fits) in [
            (10, false),
            (11, false),
            (12, true),
            (13, false),
            (14, false),
        ] {
            let sent = copier.attach(sequence, &short[1], &mut buffer);
            assert_eq!(sent.is_some(), fits, "{sequence}");
        }
        assert!(copier.attach(0, &short[1], &mut buffer).is_none());
        let long = packets(43_000, 1, 2);
        assert!(copier.attach(12, &long[0], &mut buffer).is_none());
        copier.keep(10, &long[0]);
        assert!(copier.attach(12, &short[1], &mut buffer).is_none());
        // Both do not fit in one packet.
        let large = packets(510_000, 2, 1);
        copier.keep(10, &large[0]);
        assert!(copier.attach(12, &large[1], &mut buffer).is_none());
        copier.keep(10, &short[0]);
        copier.forget();
        assert!(copier.attach(12, &short[1], &mut buffer).is_none());
    }

    fn with_padding(padding: &[u8]) -> Vec<u8> {
        assert!(padding.len() < 255);
        let opus = &packets(43_000, 1, 1)[0];
        let head = [opus[0] | CODE, ONE_WITH_PADDING, padding.len() as u8];
        [&head, &opus[1..], padding].concat()
    }

    #[test]
    fn only_what_is_surely_no_copy_is_left_after_taking_it_out() {
        let [older, _, newer] = &packets(43_000, 3, 1)[..] else {
            panic!()
        };
        let mut copier = Copier::default();
        copier.keep(1, older);
        let mut room = [0; MAX_PACKET_BYTES];
        let both = copier.attach(3, newer, &mut room).unwrap();
        let mut room = [0; MAX_OPENED];
        assert_eq!(without_copy(both, &mut room), Some(&newer[..]));
        let long = &packets(43_000, 1, 2)[0];
        let padded = with_padding(&[0; 9]);
        for alone in [newer, long, &padded, &with_padding(&[])] {
            assert_eq!(without_copy(alone, &mut room), Some(&alone[..]));
        }
        // The mark is of another version, a part is missing, or there is more padding than packet.
        let mark = both.len() - older.len() - MARK.len();
        let mut other = both.to_vec();
        other[mark + 1] += 1;
        let short = &both[..both.len() - 1];
        let endless = [newer[0] | CODE, ONE_WITH_PADDING, 200, 0, 0];
        for doubtful in [&other[..], short, &endless, &endless[..2]] {
            assert_eq!(Opened::of(doubtful), None);
            assert_eq!(without_copy(doubtful, &mut room), None);
        }
    }

    /// What others may put into the padding before it, by the rules of the extensions.
    #[test]
    fn other_extensions_do_not_matter() {
        let copy = &packets(43_000, 1, 1)[0];
        let ours = [&[ID << 1 | 1, copy.len() as u8 + 2][..], &MARK, copy].concat();
        let before: [&[u8]; 7] = [
            &[],
            &[1, 1, 1],
            &[3, 0],
            &[5],
            &[5 << 1, 6 << 1 | 1, 200],
            &[126 << 1 | 1, 3, 9, 9, 9],
            &[126 << 1 | 1, 0],
        ];
        for before in before {
            let packet = with_padding(&[before, &ours[..]].concat());
            assert_eq!(Opened::of(&packet).unwrap().copy(), copy, "{before:?}");
            let found = raw::extensions(&packet).unwrap();
            let content = [&MARK, &copy[..]].concat();
            assert_eq!(found.last(), Some(&(i32::from(ID), content)), "{before:?}");
            assert!(Packet::parse(&packet).is_ok());
        }
        // Until the end of the packet, without a length.
        let rest = [&[ID << 1][..], &MARK, copy].concat();
        assert_eq!(Opened::of(&with_padding(&rest)).unwrap().copy(), copy);
    }

    #[test]
    fn what_is_no_good_copy_is_none() {
        let copy = &packets(43_000, 1, 1)[0];
        let extension = |id: u8, content: &[u8]| {
            let mut bytes = vec![id << 1 | 1, content.len() as u8];
            bytes.extend_from_slice(content);
            with_padding(&bytes)
        };
        let marked = |mark: [u8; 2], copy: &[u8]| extension(ID, &[&mark[..], copy].concat());
        assert!(Opened::of(&marked(MARK, copy)).is_some());
        assert_eq!(
            Opened::of(&marked([b'B', 2], copy)),
            None,
            "another version"
        );
        assert_eq!(Opened::of(&marked([b'D', 1], copy)), None, "somebody else");
        assert_eq!(Opened::of(&extension(120, copy)), None);
        assert_eq!(Opened::of(&marked(MARK, &[])), None);
        assert_eq!(Opened::of(&extension(ID, &[])), None);
        assert_eq!(Opened::of(&extension(ID, b"B")), None);
        let long = &packets(43_000, 1, 2)[0];
        assert_eq!(Opened::of(&marked(MARK, long)), None, "another length");
        let mut stereo = copy.clone();
        stereo[0] |= STEREO;
        assert_eq!(Opened::of(&marked(MARK, &stereo)), None, "other channels");
        let inner = with_padding(&[&[ID << 1 | 1, 4][..], &MARK, &copy[..2]].concat());
        assert!(Packet::parse(&inner).is_ok());
        assert_eq!(
            Opened::of(&marked(MARK, &inner)),
            None,
            "a copy with a copy"
        );
        for padding in [
            &[ID << 1 | 1][..],
            &[ID << 1 | 1, 255],
            &[ID << 1 | 1, 9, 1],
            &[0],
        ] {
            assert_eq!(Opened::of(&with_padding(padding)), None, "{padding:?}");
        }
        // For a second frame, which is not there.
        let ours = [&[ID << 1 | 1, copy.len() as u8 + 2][..], &MARK, copy].concat();
        for before in [&[2][..], &[3, 1], &[0], &[4]] {
            let packet = with_padding(&[before, &ours[..]].concat());
            assert_eq!(Opened::of(&packet), None, "{before:?}");
        }
        assert_eq!(Opened::of(copy), None);
        assert_eq!(Opened::of(&[]), None);
        for rest in [&[][..], &[255, 255], &[9]] {
            let packet = [&[copy[0] | CODE, ONE_WITH_PADDING], rest].concat();
            assert_eq!(Opened::of(&packet), None, "{rest:?}");
        }
    }

    proptest! {
        /// We read every padding as libopus does.
        #[test]
        fn we_find_what_libopus_finds(
            parts in prop::collection::vec(
                prop_oneof![
                    prop::collection::vec(any::<u8>(), 0..6),
                    prop::collection::vec(0u8..12, 0..6),
                    Just(vec![ID << 1 | 1, 3, b'B', 1, 9]),
                    Just(vec![ID << 1, b'B', 1, 9]),
                ],
                0..6,
            ),
        ) {
            let padding = parts.concat();
            if let Ok(found) = raw::extensions(&with_padding(&padding)) {
                let ours = found.iter().find(|(id, _)| *id == i32::from(ID));
                prop_assert_eq!(find(&padding), ours.map(|(_, content)| &content[..]));
            }
        }

        /// Whatever comes in: no panic, and what comes out are good packets of 10 ms that were in there.
        #[test]
        fn anything_can_come_in(
            random in prop::collection::vec(any::<u8>(), 0..1200),
            like_ours in any::<bool>(),
            changes in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
            cut in prop::option::weighted(0.25, any::<prop::sample::Index>()),
        ) {
            let mut data = random;
            if like_ours {
                data = attached(&packets(43_000, 3, 1)).pop().unwrap();
                for (at, value) in changes {
                    let at = at.index(data.len());
                    data[at] = value;
                }
                if let Some(cut) = cut {
                    data.truncate(cut.index(data.len()));
                }
            } else if let [_, second, ..] = &mut data[..] {
                *second = ONE_WITH_PADDING;
            }
            if let Some(opened) = Opened::of(&data) {
                let mut room = [0; MAX_OPENED];
                let carrier = opened.carrier(&mut room).unwrap();
                for opus in [carrier, opened.copy()] {
                    prop_assert_eq!(Packet::parse(opus).unwrap().samples(), FRAME_SAMPLES);
                    prop_assert_eq!(opus[0] & CODE, 0);
                }
                prop_assert!(carrier.len() + opened.copy().len() < data.len());
            }
        }
    }
}
