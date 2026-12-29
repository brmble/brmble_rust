//! What is before and after the sound in a packet decides which bit the encryption of UDP changes in a silent one. The
//! account in `harness/mute` forgives that bit only at the places that it knows. In the second session it did not know
//! the format of Mumble 1.5, and nothing noticed that before.

use brmble_proto::packet::{Legacy, Packet, PacketFormat, Protobuf, TARGET_NORMAL, Voice};

const SEARCH: &str = include_str!("../../../harness/src/brmble_harness/packets.py");

/// The numbers after `name = ` in the search of the account.
fn numbers(name: &str) -> [usize; 2] {
    let line = SEARCH
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .expect("the search has it");
    let code = line.split('#').next().unwrap();
    let found: Vec<usize> = code
        .split(|letter: char| !letter.is_ascii_digit())
        .filter_map(|number| number.parse().ok())
        .collect();
    found.try_into().expect("two numbers")
}

#[test]
fn the_account_knows_every_header_that_we_write() {
    let [first, after] = numbers("HEADERS = range");
    let ends = numbers("ENDS = ");
    // A byte that is nowhere else, so that the sound can be found.
    let opus = [0xf7; 90];
    let mut seen = Vec::new();
    for (format, speaker) in [
        (&Protobuf::Client as &dyn PacketFormat, None),
        (&Protobuf::Server, Some(1)),
        (&Legacy::Client, None),
        (&Legacy::Server, Some(1)),
    ] {
        // Until the end of a recording, and a few hours more.
        for sequence in [0, 1, 127, 128, 16_383, 16_384, 1_000_000] {
            for last in [false, true] {
                let bytes = format
                    .encode(&Packet::Voice(Voice {
                        speaker,
                        target: TARGET_NORMAL,
                        sequence,
                        last,
                        opus: &opus,
                    }))
                    .unwrap();
                let header = bytes.windows(90).position(|part| part == opus).unwrap();
                let end = bytes.len() - header - opus.len();
                assert!((first..after).contains(&header), "{sequence}: {header}");
                assert!(ends.contains(&end), "{sequence}, {last}: {end}");
                seen.push(header);
            }
        }
    }
    // The check sees both formats.
    assert!(seen.contains(&4) && seen.contains(&7) && seen.contains(&8));
}
