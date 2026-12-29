//! A user without a screen: sends Opus packets at exact times and records what it hears.
//!
//! Packets come from any iterator, today a file. **This is the place for the codec** when
//! `brmble-engine` has one: an encoder that turns samples into [`TimedPacket`]s goes in where the
//! file is now, and a decoder takes the [`Record::Received`]s.

use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, BufRead};
use std::ops::Range;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use brmble_client::{
    Client, ClientConfig, Clock, Event, Events, OfflineReason, Route, Started, Time, User,
    VoiceBlocked, VoiceReceiver, VoiceSender,
};
use serde::{Deserialize, Serialize};

/// Time to log in, reach the channel and see the others.
const PREPARATION: Duration = Duration::from_secs(60);
/// Time for UDP to prove itself before the peer goes on without it.
const UDP_TIME: Duration = Duration::from_secs(5);
/// Between "everybody is here" and the first packet.
const LEAD: Duration = Duration::from_millis(200);
/// How long before a packet is due the thread stops sleeping and starts looking at the clock.
const SPIN: Duration = Duration::from_millis(1);
const POLL: Duration = Duration::from_millis(1);

/// One Opus packet and when to send it. A file has one of these as JSON on each line.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedPacket {
    /// Microseconds after the start.
    pub at_us: u64,
    /// Position in units of 10 ms.
    pub sequence: u64,
    #[serde(default)]
    pub last: bool,
    #[serde(with = "hex")]
    pub opus: Vec<u8>,
}

/// What happened, in the order of recording. Times are in microseconds after the start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Record {
    /// The start, on the clock of this computer.
    Start { unix_us: u64, session: u32 },
    /// A packet went to the network thread at this moment. `error` says why not.
    Sent {
        at_us: u64,
        sequence: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Received {
        /// When it came out of the socket.
        at_us: i64,
        session: u32,
        /// Name of the speaker.
        name: String,
        sequence: u64,
        last: bool,
        /// False if it came through the TCP tunnel.
        udp: bool,
        #[serde(with = "hex")]
        opus: Vec<u8>,
    },
    /// Anything else, for people to read.
    Event { at_us: i64, event: String },
    /// Counters at the end.
    End {
        udp: bool,
        /// Packets from the server that never arrived, and those it missed from us.
        lost: u32,
        lost_by_server: u32,
        dropped: u64,
    },
}

/// What a peer has to do besides sending.
pub struct PeerConfig {
    pub client: ClientConfig,
    /// Name of the channel to join, or stay where the server puts us.
    pub channel: Option<String>,
    /// Users who must be in our channel before the start.
    pub wait_for: Vec<String>,
    /// Time from the start to the end. Packets for later are not sent.
    pub duration: Duration,
}

#[derive(Debug)]
pub enum PeerError {
    Io(io::Error),
    Refused(String),
    NoSuchChannel(String),
    /// Not ready in time, with what was missing.
    TimedOut(&'static str),
}

impl fmt::Display for PeerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Refused(reason) => write!(f, "not connected: {reason}"),
            Self::NoSuchChannel(name) => write!(f, "there is no channel {name:?}"),
            Self::TimedOut(missing) => write!(f, "no {missing} in time"),
        }
    }
}

impl std::error::Error for PeerError {}

impl From<io::Error> for PeerError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Reads a file with a packet on each line.
pub fn read_packets(file: impl BufRead) -> io::Result<Vec<TimedPacket>> {
    file.lines()
        .filter(|line| !line.as_ref().is_ok_and(|line| line.trim().is_empty()))
        .map(|line| serde_json::from_str(&line?).map_err(io::Error::from))
        .collect()
}

/// Connects, sends `packets` and gives everything that happens to `record`.
pub fn run(
    config: PeerConfig,
    packets: impl IntoIterator<Item = TimedPacket, IntoIter: Send> + 'static,
    record: &mut dyn FnMut(Record) -> io::Result<()>,
) -> Result<(), PeerError> {
    let Started {
        client,
        events,
        voice_sender,
        mut voice_receiver,
        ..
    } = Client::start(config.client)?;
    let mut room = Room {
        events,
        users: BTreeMap::new(),
        session: 0,
        blocked: Some(VoiceBlocked::Offline),
        route: None,
    };
    let clock = client.clock();
    room.enter(&client, config.channel.as_deref(), &config.wait_for)?;

    let start = clock.now() + LEAD;
    let unix = SystemTime::now().duration_since(UNIX_EPOCH);
    record(Record::Start {
        unix_us: (unix.unwrap_or_default() + LEAD).as_micros() as u64,
        session: room.session,
    })?;
    // Speech from before the start is not part of the test.
    while voice_receiver.recv().is_some() {}

    let end = start + config.duration;
    let (sent, sent_records) = std::sync::mpsc::channel();
    let packets = packets.into_iter();
    let sender = thread::Builder::new()
        .name("peer-voice".into())
        .spawn(move || {
            send_all(packets, voice_sender, clock, start..end, |record| {
                sent.send(record).is_ok()
            });
        })?;
    while clock.now() < end {
        for event in std::iter::from_fn(|| room.next()) {
            let at_us = micros_since(start, clock.now());
            let event = format!("{event:?}");
            record(Record::Event { at_us, event })?;
        }
        record_voice(&mut voice_receiver, &room.users, start, record)?;
        for sent in sent_records.try_iter() {
            record(sent)?;
        }
        thread::sleep(POLL);
    }
    // It sent its last packet before the end.
    let _ = sender.join();
    for sent in sent_records.try_iter() {
        record(sent)?;
    }

    let statistics = client.snapshot().statistics;
    let dropped = statistics.dropped;
    record(Record::End {
        udp: statistics.route == Route::Udp,
        lost: statistics.received.lost,
        lost_by_server: statistics.received_by_server.lost,
        dropped: dropped.malformed
            + dropped.oversized
            + dropped.undecryptable
            + dropped.unknown_speaker,
    })?;
    Ok(())
}

fn record_voice(
    voice: &mut VoiceReceiver,
    users: &BTreeMap<u32, User>,
    start: Time,
    record: &mut dyn FnMut(Record) -> io::Result<()>,
) -> io::Result<()> {
    while let Some(packet) = voice.recv() {
        let name = users.get(&packet.speaker).map(|user| user.name.clone());
        record(Record::Received {
            at_us: micros_since(start, packet.arrival),
            session: packet.speaker,
            name: name.unwrap_or_default(),
            sequence: packet.sequence,
            last: packet.last,
            udp: packet.route == Route::Udp,
            opus: packet.opus().to_vec(),
        })?;
    }
    Ok(())
}

/// Sends what is due before the end.
fn send_all(
    packets: impl Iterator<Item = TimedPacket>,
    mut voice: VoiceSender,
    clock: Clock,
    Range { start, end }: Range<Time>,
    mut record: impl FnMut(Record) -> bool,
) {
    for packet in packets {
        let due = start.saturating_add(Duration::from_micros(packet.at_us));
        if due >= end {
            return;
        }
        wait_until(clock, due);
        let at = clock.now();
        let result = voice.send(packet.sequence, &packet.opus, packet.last);
        let sent = Record::Sent {
            at_us: at.saturating_sub(start).as_micros() as u64,
            sequence: packet.sequence,
            error: result.err().map(|error| error.to_string()),
        };
        if !record(sent) {
            return; // The test broke off.
        }
    }
}

/// Sleeping alone is up to a millisecond late, so the last bit is spent looking at the clock.
fn wait_until(clock: Clock, time: Time) {
    let left = time.saturating_sub(clock.now());
    thread::sleep(left.saturating_sub(SPIN));
    while clock.now() < time {
        std::hint::spin_loop();
    }
}

fn micros_since(start: Time, time: Time) -> i64 {
    time.as_micros() as i64 - start.as_micros() as i64
}

/// Who is on the server, from the events.
struct Room {
    events: Events,
    users: BTreeMap<u32, User>,
    session: u32,
    blocked: Option<VoiceBlocked>,
    route: Option<Route>,
}

impl Room {
    fn next(&mut self) -> Option<Event> {
        let event = self.events.try_recv()?;
        self.apply(&event);
        Some(event)
    }

    fn apply(&mut self, event: &Event) {
        match event {
            Event::Online { session } => self.session = *session,
            Event::VoiceBlocked(blocked) => self.blocked = *blocked,
            Event::Route(route) => self.route = Some(*route),
            Event::User { session, user } => {
                self.users.insert(*session, user.clone());
            }
            Event::UserLeft(session) => {
                self.users.remove(session);
            }
            Event::Offline { .. } => {
                self.users.clear();
                self.route = None;
            }
            _ => {}
        }
    }

    /// Goes to the channel and waits until everything is ready for voice over UDP.
    fn enter(
        &mut self,
        client: &Client,
        channel: Option<&str>,
        wait_for: &[String],
    ) -> Result<(), PeerError> {
        client.connect();
        self.wait("login", |room| room.session != 0)?;
        if let Some(wanted) = channel {
            let channels = client.snapshot().channels;
            let mut matching = channels.iter().filter(|(_, c)| c.name == wanted);
            let (id, _) = matching
                .next()
                .ok_or_else(|| PeerError::NoSuchChannel(wanted.into()))?;
            client.join_channel(*id);
            self.wait("place in the channel", |room| {
                room.users
                    .get(&room.session)
                    .is_some_and(|us| us.channel == *id)
            })?;
        }
        // Without UDP the test goes on through the tunnel; the records say so.
        let udp = self.wait_for("UDP", UDP_TIME, |room| room.route == Some(Route::Udp));
        match udp {
            Ok(()) | Err(PeerError::TimedOut(_)) => {}
            Err(error) => return Err(error),
        }
        // Muted is what the user wants, and suppressed is a matter of the server.
        self.wait("possibility to speak", |room| {
            !matches!(
                room.blocked,
                Some(VoiceBlocked::Offline | VoiceBlocked::Rejoining | VoiceBlocked::NotInChannel)
            )
        })?;
        self.wait("other users", |room| {
            let ours = room.users.get(&room.session).map(|us| us.channel);
            wait_for.iter().all(|name| {
                let mut users = room.users.values();
                users.any(|user| user.name == *name && Some(user.channel) == ours)
            })
        })
    }

    fn wait(&mut self, what: &'static str, ready: impl Fn(&Self) -> bool) -> Result<(), PeerError> {
        self.wait_for(what, PREPARATION, ready)
    }

    fn wait_for(
        &mut self,
        what: &'static str,
        time: Duration,
        ready: impl Fn(&Self) -> bool,
    ) -> Result<(), PeerError> {
        let deadline = Instant::now() + time;
        while !ready(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            let event = self
                .events
                .recv_timeout(left)
                .ok_or(PeerError::TimedOut(what))?;
            self.apply(&event);
            if let Event::Offline {
                reason,
                error,
                retry_at: None,
            } = event
            {
                let reason = match (reason, error) {
                    (OfflineReason::ConnectionLost, Some(error)) => error.to_string(),
                    (reason, _) => format!("{reason:?}"),
                };
                return Err(PeerError::Refused(reason));
            }
        }
        Ok(())
    }
}

/// Bytes as hexadecimal text, which every language reads.
mod hex {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        let text: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        serializer.serialize_str(&text)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        let (pairs, []) = text.as_bytes().as_chunks::<2>() else {
            return Err(D::Error::custom("odd number of digits"));
        };
        pairs
            .iter()
            .map(|pair| {
                let digit = |digit: u8| char::from(digit).to_digit(16);
                Some((digit(pair[0])? << 4 | digit(pair[1])?) as u8)
            })
            .collect::<Option<_>>()
            .ok_or_else(|| D::Error::custom("not hexadecimal"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_files_are_json_lines() {
        let file = "{\"at_us\":0,\"sequence\":0,\"opus\":\"f8fffe\"}\n\n\
                    {\"at_us\":10000,\"sequence\":1,\"last\":true,\"opus\":\"00\"}\n";
        let packets = read_packets(file.as_bytes()).unwrap();
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].opus, [0xf8, 0xff, 0xfe]);
        assert!(!packets[0].last && packets[1].last);

        for broken in ["{}", "{\"at_us\":0,\"sequence\":0,\"opus\":\"f\"}", "x"] {
            assert!(read_packets(broken.as_bytes()).is_err(), "{broken}");
        }
    }
}
