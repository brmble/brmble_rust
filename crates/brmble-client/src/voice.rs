//! Voice packets on their way to and from the audio threads.
//!
//! Both directions are a ring of fixed size with one writer and one reader. The audio side copies a
//! packet and moves an index. It never waits, locks or allocates.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::Thread;
use std::time::Instant;

use brmble_engine::playout::Level;
use brmble_proto::{MAX_UDP_PACKET, ReceivedVoice, Route, Time};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::call::Histogram;
use crate::gate::{Gate, Ticket};

/// Packets from the encoder that may wait for the network thread: 320 ms with packets of 10 ms.
const OUTGOING: usize = 32;
/// Packets that may wait for the playout thread: half a second of 10 talkers at 10 ms.
const INCOMING: usize = 512;
/// What may wait beside that queue, and the levels too. So much only if nobody has looked at it for a
/// long time.
const OWED: usize = 256;

/// Opus data in a fixed place, so that it can go through a ring.
#[derive(Clone, Copy)]
struct Opus {
    length: u16,
    data: [u8; MAX_UDP_PACKET],
}

impl Opus {
    fn new(bytes: &[u8]) -> Option<Self> {
        let mut data = [0; MAX_UDP_PACKET];
        data.get_mut(..bytes.len())?.copy_from_slice(bytes);
        Some(Self {
            length: bytes.len() as u16,
            data,
        })
    }

    fn bytes(&self) -> &[u8] {
        &self.data[..usize::from(self.length)]
    }
}

/// What the network thread tells the encoder thread, without a queue: only the present counts.
#[derive(Default)]
pub(crate) struct Standing {
    /// Goes up whenever voice becomes possible or impossible. Odd while it is possible, so somebody
    /// who looks now and then also notices a short interruption.
    turns: AtomicU32,
    /// What the server allows in bits per second. 0 before it said so.
    limit: AtomicU32,
    /// Number of the present connection, or of the last one, see [`VoicePacket::connection`].
    connection: AtomicU32,
    /// From the encoder until the packet left.
    pub queued: Histogram,
}

impl Standing {
    pub fn set_open(&self, open: bool) {
        if self.turns.load(Ordering::Relaxed) % 2 != u32::from(open) {
            self.turns.fetch_add(1, Ordering::Release);
        }
    }

    pub fn turns(&self) -> u32 {
        self.turns.load(Ordering::Acquire)
    }

    pub fn set_limit(&self, limit: u32) {
        self.limit.store(limit, Ordering::Relaxed);
    }

    pub fn limit(&self) -> Option<u32> {
        Some(self.limit.load(Ordering::Relaxed)).filter(|limit| *limit > 0)
    }

    pub fn set_connection(&self, connection: u32) {
        self.connection.store(connection, Ordering::Release);
    }

    pub fn connection(&self) -> u32 {
        self.connection.load(Ordering::Acquire)
    }
}

pub(crate) struct OutgoingPacket {
    pub sequence: u64,
    pub last: bool,
    /// Whether it may still leave, see [`Gate`].
    pub ticket: Ticket,
    /// When the encoder handed it over.
    pub handed: Instant,
    opus: Opus,
}

impl OutgoingPacket {
    pub fn opus(&self) -> &[u8] {
        self.opus.bytes()
    }
}

/// Takes voice from the encoder thread.
pub struct VoiceSender {
    queue: Producer<OutgoingPacket>,
    network: Thread,
    gate: Arc<Gate>,
    standing: Arc<Standing>,
}

/// Why a packet did not get to the network thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// The network thread is over 300 ms behind. This packet is lost; those before it are still
    /// sent. Go on with the next one, listeners hear a lost packet.
    QueueFull,
    /// Longer than any packet may be.
    TooLong,
    /// The client is gone.
    Stopped,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::QueueFull => "the network thread is behind",
            Self::TooLong => "packet is too long",
            Self::Stopped => "the client has stopped",
        })
    }
}

impl std::error::Error for SendError {}

impl VoiceSender {
    /// Sends one Opus packet to the channel. `sequence` counts units of 10 ms and runs on through
    /// silence. `last` marks the end of an utterance, also when the push-to-talk key went up; that
    /// packet needs real audio.
    ///
    /// For audio threads: no lock, no allocation, no waiting. Waking the network thread takes one
    /// system call if it sleeps.
    ///
    /// The network thread drops the packet if voice is not possible at that moment, see
    /// [`Event::VoiceBlocked`](crate::Event::VoiceBlocked).
    pub fn send(&mut self, sequence: u64, opus: &[u8], last: bool) -> Result<(), SendError> {
        let packet = OutgoingPacket {
            sequence,
            last,
            ticket: self.gate.ticket(),
            handed: Instant::now(),
            opus: Opus::new(opus).ok_or(SendError::TooLong)?,
        };
        if self.queue.is_abandoned() {
            return Err(SendError::Stopped);
        }
        let result = self.queue.push(packet);
        self.network.unpark();
        result.map_err(|_| SendError::QueueFull)
    }

    pub(crate) fn standing(&self) -> &Arc<Standing> {
        &self.standing
    }
}

/// A voice packet of another user. Everything in it comes from the network.
#[derive(Clone, Copy)]
pub struct VoicePacket {
    /// Counts the connections of this client. Session ids of different connections have nothing to
    /// do with each other, so forget all speakers when this changes.
    pub connection: u32,
    /// Session id of the speaker, somebody the server announced.
    pub speaker: u32,
    /// How it was sent, 0 being normal speech.
    pub target: u8,
    /// Position of the first frame in units of 10 ms.
    pub sequence: u64,
    /// End of the utterance.
    pub last: bool,
    pub route: Route,
    /// When it came out of the socket, on the [`Clock`](crate::Clock) of the client.
    pub arrival: Time,
    opus: Opus,
}

impl VoicePacket {
    pub(crate) fn new(
        voice: &ReceivedVoice,
        connection: u32,
        route: Route,
        arrival: Time,
    ) -> Option<Self> {
        Some(Self {
            connection,
            speaker: voice.speaker,
            target: voice.target,
            sequence: voice.sequence,
            last: voice.last,
            route,
            arrival,
            opus: Opus::new(&voice.opus)?,
        })
    }

    /// Empty if the packet carries no sound.
    pub fn opus(&self) -> &[u8] {
        self.opus.bytes()
    }
}

impl fmt::Debug for VoicePacket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoicePacket")
            .field("connection", &self.connection)
            .field("speaker", &self.speaker)
            .field("target", &self.target)
            .field("sequence", &self.sequence)
            .field("last", &self.last)
            .field("route", &self.route)
            .field("arrival", &self.arrival)
            .field("bytes", &self.opus.length)
            .finish()
    }
}

/// Something that came for the playout thread, in the order in which it happened.
#[derive(Debug, Clone, Copy)]
#[expect(
    clippy::large_enum_variant,
    reason = "a box would be freed on an audio thread"
)]
pub enum Incoming {
    Voice(VoicePacket),
    /// This user is gone, and somebody else can get the same id later.
    Left(u32),
    /// What the user chose for somebody who was there at this moment.
    Level {
        /// See [`VoicePacket::connection`].
        connection: u32,
        session: u32,
        level: Level,
    },
    /// The connection is gone, and with it everybody who was there.
    Ended,
}

/// Gives received voice to the playout thread.
///
/// If that thread is over half a second behind, new packets are dropped and counted in
/// [`Snapshot::voice_overflow`](crate::Snapshot::voice_overflow).
pub struct VoiceReceiver {
    queue: Consumer<Incoming>,
}

impl VoiceReceiver {
    /// The next packet, in the order of arrival. For audio threads: no lock, no allocation, no
    /// waiting.
    pub fn recv(&mut self) -> Option<VoicePacket> {
        loop {
            if let Incoming::Voice(packet) = self.recv_all()? {
                return Some(packet);
            }
        }
    }

    /// The same, and also who left and how loud somebody has to be. When the queue is full these come
    /// later, before any new voice, but they are never missing.
    pub fn recv_all(&mut self) -> Option<Incoming> {
        self.queue.pop().ok()
    }
}

pub(crate) fn outgoing_queue() -> (Producer<OutgoingPacket>, Consumer<OutgoingPacket>) {
    RingBuffer::new(OUTGOING)
}

pub(crate) fn incoming_queue() -> (IncomingSender, VoiceReceiver) {
    let (producer, queue) = RingBuffer::new(INCOMING);
    let sender = IncomingSender {
        queue: producer,
        owed: VecDeque::new(),
        levels: BTreeMap::new(),
    };
    (sender, VoiceReceiver { queue })
}

/// The side of the network thread.
pub(crate) struct IncomingSender {
    queue: Producer<Incoming>,
    /// Everything but voice, if there was no room for it. Voice would only be late.
    owed: VecDeque<Incoming>,
    /// The connection and the level of everybody who is there and does not have the usual one.
    levels: BTreeMap<u32, (u32, Level)>,
}

impl IncomingSender {
    /// Hands over what happened. Only voice is refused, if the queue is full.
    pub fn give(&mut self, incoming: Incoming) -> bool {
        if let Incoming::Voice(_) = incoming {
            return self.settle() && self.queue.push(incoming).is_ok();
        }
        match incoming {
            Incoming::Level {
                connection,
                session,
                level,
            } if level != Level::default() => {
                self.levels.insert(session, (connection, level));
            }
            Incoming::Level { session, .. } | Incoming::Left(session) => {
                self.levels.remove(&session);
            }
            // With that, everything before it is over.
            Incoming::Ended => {
                self.levels.clear();
                self.owed.clear();
            }
            Incoming::Voice(_) => {}
        }
        if self.owed.len() >= OWED + self.levels.len() {
            // Too much to tell who left. Nobody may inherit anything, and who is there keeps the level.
            self.owed.clear();
            self.owed.push_back(Incoming::Ended);
            let levels = self.levels.iter();
            self.owed.extend(
                levels.map(|(&session, &(connection, level))| Incoming::Level {
                    connection,
                    session,
                    level,
                }),
            );
        }
        self.owed.push_back(incoming);
        self.settle();
        true
    }

    /// Hands over what is owed, and returns whether that is all of it.
    pub fn settle(&mut self) -> bool {
        while let Some(first) = self.owed.front() {
            if self.queue.push(*first).is_err() {
                return false;
            }
            self.owed.pop_front();
        }
        true
    }
}

impl VoiceSender {
    pub(crate) fn new(
        queue: Producer<OutgoingPacket>,
        network: Thread,
        gate: Arc<Gate>,
        standing: Arc<Standing>,
    ) -> Self {
        Self {
            queue,
            network,
            gate,
            standing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sender(queue: Producer<OutgoingPacket>) -> VoiceSender {
        let network = std::thread::current();
        VoiceSender::new(queue, network, Arc::default(), Arc::default())
    }

    #[test]
    fn a_short_interruption_is_seen_later() {
        let standing = Standing::default();
        assert_eq!((standing.turns(), standing.limit()), (0, None));
        standing.set_open(false);
        assert_eq!(standing.turns(), 0);
        standing.set_open(true);
        standing.set_open(true);
        assert_eq!(standing.turns(), 1);
        standing.set_open(false);
        standing.set_open(true);
        assert_eq!(standing.turns(), 3);
    }

    #[test]
    fn full_queue_refuses_the_new_packet_and_keeps_the_old_ones() {
        let (producer, mut consumer) = outgoing_queue();
        let mut sender = sender(producer);
        for sequence in 0..OUTGOING as u64 {
            assert_eq!(sender.send(sequence, b"opus", false), Ok(()));
        }
        assert_eq!(sender.send(99, b"opus", false), Err(SendError::QueueFull));
        let first = consumer.pop().unwrap();
        assert_eq!((first.sequence, first.opus()), (0, &b"opus"[..]));
        assert_eq!(sender.send(100, b"opus", true), Ok(()));
    }

    /// The session ids of who left, with 0 for the end of a connection. Voice is left out.
    fn left(receiver: &mut VoiceReceiver) -> Vec<u32> {
        let all = std::iter::from_fn(|| receiver.recv_all());
        all.filter_map(|incoming| match incoming {
            Incoming::Left(session) => Some(session),
            Incoming::Ended => Some(0),
            _ => None,
        })
        .collect()
    }

    #[test]
    fn who_left_is_told_although_the_queue_is_full() {
        let voice = ReceivedVoice {
            speaker: 1,
            target: 0,
            sequence: 0,
            last: false,
            opus: b"opus".to_vec(),
        };
        let voice = VoicePacket::new(&voice, 1, Route::Udp, Time::ZERO).unwrap();
        let (mut sender, mut receiver) = incoming_queue();
        while sender.give(Incoming::Voice(voice)) {}
        assert!(sender.give(Incoming::Left(1)) && sender.give(Incoming::Left(2)));
        for _ in 0..2 {
            // Voice of the next one with this id may not come before that.
            assert!(receiver.recv().is_some());
            assert!(!sender.give(Incoming::Voice(voice)) || sender.owed.is_empty());
        }
        assert!(sender.settle());
        assert_eq!(left(&mut receiver), [1, 2]);

        // Everything before the end of a connection is over with it.
        while sender.give(Incoming::Voice(voice)) {}
        sender.give(Incoming::Left(3));
        sender.give(Incoming::Ended);
        sender.give(Incoming::Left(4));
        assert!(left(&mut receiver).is_empty());
        sender.settle();
        assert_eq!(left(&mut receiver), [0, 4]);

        // Nobody looks any more.
        while sender.give(Incoming::Voice(voice)) {}
        for session in 1..100_000 {
            sender.give(Incoming::Left(session));
        }
        assert!(sender.owed.len() <= OWED);
        assert!(left(&mut receiver).is_empty());
        sender.settle();
        let rest = left(&mut receiver);
        assert_eq!((rest[0], rest[rest.len() - 1]), (0, 99_999));
    }

    /// If it is too much to tell who left, everybody goes, and who is still there gets the level again.
    #[test]
    fn levels_of_who_is_there_are_told_again() {
        let level = |session, volume| Incoming::Level {
            connection: 5,
            session,
            level: Level {
                volume,
                ..Level::default()
            },
        };
        let (mut sender, mut receiver) = incoming_queue();
        for session in 1..=400 {
            sender.give(level(session, 0.5));
        }
        // One has the usual level again, one another level, and one leaves.
        sender.give(level(1, 1.0));
        sender.give(level(2, 0.25));
        sender.give(Incoming::Left(3));
        for session in 1000..3000 {
            sender.give(Incoming::Left(session));
            assert!(sender.owed.len() <= OWED + sender.levels.len() + 1);
        }
        while receiver.recv_all().is_some() {}
        let mut told = Vec::new();
        while !sender.settle() || told.is_empty() {
            told.extend(std::iter::from_fn(|| receiver.recv_all()));
        }
        told.extend(std::iter::from_fn(|| receiver.recv_all()));
        assert!(matches!(told[0], Incoming::Ended));
        let levels: Vec<_> = told[1..=398]
            .iter()
            .map(|incoming| match incoming {
                Incoming::Level {
                    connection: 5,
                    session,
                    level,
                } => (*session, level.volume),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!((levels[0], levels[1]), ((2, 0.25), (4, 0.5)));
        assert_eq!(levels[397], (400, 0.5));

        // The next connection begins without any.
        sender.give(Incoming::Ended);
        assert!(sender.levels.is_empty());
    }

    #[test]
    fn impossible_packets_are_refused() {
        let (producer, consumer) = outgoing_queue();
        let mut sender = sender(producer);
        assert_eq!(sender.send(0, &[0; 1025], false), Err(SendError::TooLong));
        drop(consumer);
        assert_eq!(sender.send(0, b"opus", false), Err(SendError::Stopped));
    }
}
