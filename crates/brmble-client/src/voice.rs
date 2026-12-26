//! Voice packets on their way to and from the audio threads.
//!
//! Both directions are a ring of fixed size with one writer and one reader. The audio side copies a
//! packet and moves an index. It never waits, locks or allocates.

use std::fmt;
use std::sync::Arc;
use std::thread::Thread;

use brmble_proto::{MAX_UDP_PACKET, ReceivedVoice, Route, Time};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::gate::Gate;

/// Packets from the encoder that may wait for the network thread: 320 ms with packets of 10 ms.
const OUTGOING: usize = 32;
/// Packets that may wait for the playout thread: half a second of 10 talkers at 10 ms.
const INCOMING: usize = 512;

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

pub(crate) struct OutgoingPacket {
    pub sequence: u64,
    pub last: bool,
    /// The only period in which it may leave, see [`Gate`].
    pub period: u64,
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
            period: self.gate.period(),
            opus: Opus::new(opus).ok_or(SendError::TooLong)?,
        };
        if self.queue.is_abandoned() {
            return Err(SendError::Stopped);
        }
        let result = self.queue.push(packet);
        self.network.unpark();
        result.map_err(|_| SendError::QueueFull)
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

/// Gives received voice to the playout thread.
///
/// If that thread is over half a second behind, new packets are dropped and counted in
/// [`Snapshot::voice_overflow`](crate::Snapshot::voice_overflow).
pub struct VoiceReceiver {
    queue: Consumer<VoicePacket>,
}

impl VoiceReceiver {
    /// The next packet, in the order of arrival. For audio threads: no lock, no allocation, no
    /// waiting.
    pub fn recv(&mut self) -> Option<VoicePacket> {
        self.queue.pop().ok()
    }
}

pub(crate) fn outgoing_queue() -> (Producer<OutgoingPacket>, Consumer<OutgoingPacket>) {
    RingBuffer::new(OUTGOING)
}

pub(crate) fn incoming_queue() -> (Producer<VoicePacket>, VoiceReceiver) {
    let (producer, queue) = RingBuffer::new(INCOMING);
    (producer, VoiceReceiver { queue })
}

impl VoiceSender {
    pub(crate) fn new(queue: Producer<OutgoingPacket>, network: Thread, gate: Arc<Gate>) -> Self {
        Self {
            queue,
            network,
            gate,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sender(queue: Producer<OutgoingPacket>) -> VoiceSender {
        VoiceSender::new(queue, std::thread::current(), Arc::default())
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

    #[test]
    fn impossible_packets_are_refused() {
        let (producer, consumer) = outgoing_queue();
        let mut sender = sender(producer);
        assert_eq!(sender.send(0, &[0; 1025], false), Err(SendError::TooLong));
        drop(consumer);
        assert_eq!(sender.send(0, b"opus", false), Err(SendError::Stopped));
    }
}
