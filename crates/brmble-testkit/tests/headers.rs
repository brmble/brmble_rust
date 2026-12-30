//! What is before and after the sound in a packet decides which bit the encryption of UDP changes in a silent one. The
//! account in `harness/mute` calculates that bit. In the second session it did not know the format of Mumble 1.5, and
//! nothing noticed that before.
//!
//! So [headers.txt](headers.txt) has what is really written, and both sides are held against it: the writers here, and the
//! account in `harness/tests/test_packets.py`. To make it again: `BRMBLE_WRITE_HEADERS=1 cargo test -p brmble-testkit --test
//! headers`.

use std::fmt::Write;
use std::path::Path;

use brmble_proto::packet::{Legacy, Packet, PacketFormat, Protobuf, TARGET_NORMAL, Voice};
use brmble_testkit::official_server;

/// Where the size of a number changes, in both formats.
const NUMBERS: [u64; 9] = [
    0, 1, 127, 128, 16_383, 16_384, 2_097_151, 2_097_152, 3_000_000,
];
const LENGTHS: [usize; 6] = [50, 90, 120, 127, 128, 200];

fn table() -> String {
    let mut table = String::from("format to number session last length before after\n");
    for (format, by_server) in [("new", false), ("new", true), ("old", false), ("old", true)] {
        for sequence in NUMBERS {
            for session in [1, 127, 128, 300] {
                for last in [false, true] {
                    for length in LENGTHS {
                        // A byte that is nowhere else, so that the sound can be found.
                        let opus = vec![0xf7; length];
                        let voice = Voice {
                            speaker: by_server.then_some(session),
                            target: TARGET_NORMAL,
                            sequence,
                            last,
                            opus: &opus,
                        };
                        let bytes = match (format, by_server) {
                            ("new", false) => Protobuf::Client.encode(&Packet::Voice(voice)),
                            ("new", true) => Ok(official_server::voice(&voice)),
                            (_, false) => Legacy::Client.encode(&Packet::Voice(voice)),
                            (_, true) => Legacy::Server.encode(&Packet::Voice(voice)),
                        }
                        .unwrap();
                        // What we do not write ourselves has to be good for our reader at least.
                        if by_server && format == "new" {
                            let read = Protobuf::Client.decode(&bytes);
                            assert_eq!(read, Ok(Packet::Voice(voice)));
                        }
                        let is_sound = |part: &[u8]| part == opus;
                        let before = bytes.windows(length).position(is_sound).unwrap();
                        let after = bytes.len() - before - length;
                        let to = if by_server { "listener" } else { "server" };
                        let _ = writeln!(
                            table,
                            "{format} {to} {sequence} {session} {} {length} {before} {after}",
                            u8::from(last)
                        );
                    }
                }
            }
        }
    }
    table
}

#[test]
fn the_table_has_what_is_written() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/headers.txt");
    let now = table();
    if std::env::var_os("BRMBLE_WRITE_HEADERS").is_some() {
        std::fs::write(&path, &now).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap();
    assert!(
        kept == now,
        "What we write before or after the sound has changed. The account of the mute test has to know that first: see the \
         top of this file"
    );
}
