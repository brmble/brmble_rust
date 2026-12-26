//! The peer, mostly as the program that test scripts use.

use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::{
    ClientConfig, Credentials, Identity, ServerAddress, TransmitMode, VoiceSettings,
};
use brmble_testkit::fake_server::{FakeServer, Seen, TEAM};
use brmble_testkit::peer::{self, PeerConfig, PeerError, Record, TimedPacket};

const PACKETS: u64 = 100;

struct Folder(PathBuf);

impl Folder {
    fn create() -> Self {
        let path = std::env::temp_dir().join(format!("brmble-peer-{}", std::process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn start(server: &FakeServer, password: &str, arguments: &[&str]) -> Child {
    Command::new(env!("CARGO_BIN_EXE_brmble-peer"))
        .args(["--server", &server.address().to_string()])
        .args(arguments)
        .env("BRMBLE_PASSWORD", password)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn read(file: &Path) -> Vec<Record> {
    let lines = std::io::BufRead::lines(BufReader::new(File::open(file).unwrap()));
    lines
        .map(|line| serde_json::from_str(&line.unwrap()).unwrap())
        .collect()
}

#[test]
fn two_peers_talk_in_a_channel() {
    let folder = Folder::create();
    let path = |name: &str| folder.0.join(name).to_str().unwrap().to_owned();
    let server = FakeServer::start("peers").unwrap();
    let packets: Vec<_> = (0..PACKETS)
        .map(|index| TimedPacket {
            at_us: index * 20_000,
            sequence: index * 2,
            last: index == PACKETS - 1,
            opus: format!("packet {index}").into_bytes(),
        })
        .collect();
    let lines: Vec<_> = packets
        .iter()
        .map(|packet| serde_json::to_string(packet).unwrap())
        .collect();
    fs::write(path("send"), lines.join("\n")).unwrap();

    let (send, sent, heard) = (path("send"), path("sent"), path("heard"));
    let common = ["--channel", "Team", "--duration", "4"];
    let anna = [
        "--name",
        "anna",
        "--wait-for",
        "ben",
        "--send",
        &send,
        "--record",
        &sent,
    ];
    let ben = ["--name", "ben", "--wait-for", "anna", "--record", &heard];
    let peers = [&anna[..], &ben[..]].map(|own| start(&server, "peers", &[own, &common].concat()));
    for peer in peers {
        let output = peer.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    let moved = |seen: &Seen| matches!(seen, Seen::Moved { channel: TEAM, .. });
    assert_eq!(server.count(moved), 2);

    // Every packet left once, in order, not before its time.
    let sent: Vec<_> = read(Path::new(&sent))
        .into_iter()
        .filter_map(|record| match record {
            Record::Sent {
                at_us,
                sequence,
                error,
            } => {
                assert_eq!(error, None);
                Some((at_us, sequence))
            }
            _ => None,
        })
        .collect();
    assert_eq!(sent.len(), packets.len());
    for ((at_us, sequence), packet) in sent.iter().zip(&packets) {
        assert_eq!(*sequence, packet.sequence);
        assert!(*at_us >= packet.at_us, "{at_us} is before {}", packet.at_us);
    }

    // The other one has the same packets with the name of the speaker, and times that only go up.
    let records = read(Path::new(&heard));
    assert!(matches!(records[0], Record::Start { .. }));
    assert!(matches!(records.last(), Some(Record::End { .. })));
    let mut previous = i64::MIN;
    let mut expected = packets.iter();
    let mut received = 0;
    for record in records {
        if let Record::Received {
            at_us,
            name,
            sequence,
            last,
            opus,
            ..
        } = record
        {
            // The server loses one of 256 legacy datagrams, so a gap is no failure of the peer.
            let packet = expected.find(|packet| packet.sequence == sequence);
            let packet = packet.expect("a packet that was sent, once and in order");
            assert_eq!(
                (&name[..], last, &opus),
                ("anna", packet.last, &packet.opus)
            );
            assert!(at_us >= previous);
            previous = at_us;
            received += 1;
        }
    }
    assert!(received >= PACKETS - 3, "only {received} packets arrived");
}

/// A peer inside this test.
fn config(server: &FakeServer, duration: Duration) -> PeerConfig {
    let address = server.address();
    PeerConfig {
        client: ClientConfig {
            server: ServerAddress {
                host: address.ip().to_string(),
                port: address.port(),
            },
            identity: Identity::create().unwrap(),
            credentials: Credentials {
                username: "anna".into(),
                password: None,
                tokens: vec![],
            },
            certificate: None,
            release: "Brmble test".into(),
            voice: VoiceSettings {
                self_mute: false,
                self_deaf: false,
                transmit_mode: TransmitMode::Continuous,
                channel: None,
            },
        },
        channel: None,
        wait_for: vec![],
        duration,
    }
}

#[test]
fn a_packet_for_after_the_end_does_not_keep_the_peer() {
    let server = FakeServer::start("").unwrap();
    let packets = [100, 60_000].map(|at_ms| TimedPacket {
        at_us: at_ms * 1000,
        sequence: at_ms / 10,
        last: false,
        opus: b"packet".to_vec(),
    });
    let start = Instant::now();
    let mut sent = 0;
    peer::run(
        config(&server, Duration::from_millis(500)),
        packets,
        &mut |record| {
            sent += usize::from(matches!(record, Record::Sent { .. }));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(sent, 1);
    assert!(start.elapsed() < Duration::from_secs(20));
}

/// UDP is blocked, so the peer waits for it when the server throws it out.
#[test]
fn a_kick_before_the_start_is_reported() {
    let server = FakeServer::start("").unwrap();
    server.block_udp(true);
    let config = config(&server, Duration::from_millis(100));
    let peer = thread::spawn(move || peer::run(config, [], &mut |_| Ok(())));
    let session = loop {
        if let Some(session) = server.session_of("anna") {
            break session;
        }
        assert!(!peer.is_finished());
        thread::sleep(Duration::from_millis(5));
    };
    thread::sleep(Duration::from_millis(500));
    server.kick(session, "not you");
    let result = peer.join().unwrap();
    let Err(PeerError::Refused(reason)) = result else {
        panic!("{result:?}");
    };
    assert!(reason.contains("not you"), "{reason}");
}

#[test]
fn wrong_password_ends_the_program_without_showing_it() {
    let server = FakeServer::start("right").unwrap();
    let peer = start(&server, "not-the-password", &["--name", "anna"]);
    let output = peer.wait_with_output().unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8_lossy(&output.stderr);
    assert!(message.contains("not connected"), "{message}");
    assert!(!message.contains("not-the-password"), "{message}");
    assert_eq!(server.count(|seen| matches!(seen, Seen::Login { .. })), 1);
}
