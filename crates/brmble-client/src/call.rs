//! A voice call: joins the client, the engine and the audio devices.
//!
//! ```text
//! microphone ─ audio thread ─► brmble-send ─► brmble-net ─► server
//!                      ring    engine::capture   ring
//!
//! loudspeaker ◄─ audio thread ─ brmble-play ◄─ brmble-net ◄─ brmble-udp ◄─ server
//!                         ring  engine::playout   ring
//! ```
//!
//! [`Call::start`] starts all of it. The audio threads belong to `brmble-device`, those of the network
//! to [`Client`]. The two in between are made here, each with the priority of an audio thread if the
//! devices are real. They sleep until there is work, so sound never waits for a timer or for its turn.
//!
//! **Every queue is bounded, and full means that something hangs.** Then the newest sound is lost and
//! counted, and nobody waits:
//!
//! | Queue | Room | When it is full |
//! |---|---|---|
//! | Microphone to `brmble-send` | 250 ms | `Stats::dropped`, and the engine knows that sound is missing |
//! | `brmble-send` to `brmble-net` | 32 packets | [`SendingReport::refused`] |
//! | Into the tunnel, over TCP | 16 kB | [`Snapshot::voice_late`](crate::Snapshot::voice_late) |
//! | `brmble-net` to `brmble-play` | 512 packets | [`Snapshot::voice_overflow`](crate::Snapshot::voice_overflow) |
//! | Orders of the user | 256 | The user is muted, because nobody knows what the thread still does |
//!
//! **Muting does not depend on any of these threads.** [`Call::set_muted`] first asks for a clean end,
//! which usually takes less than a millisecond. If there is no answer within 20 ms, it closes the gate
//! in front of the sockets.
//!
//! **One clock.** Keys, changes and samples all have times of [`Backend::now`]. A time in the future
//! counts as now where it comes in, so no mistake with a clock can keep the user silent.

mod costs;
mod orders;
mod playing;
mod report;
mod sending;
#[cfg(test)]
mod whole;

use std::io;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};

use brmble_device::{
    Backend, Direction, Period, Selection, Stream, StreamConfig, capture, playback,
};
use brmble_engine::capture::Capture;
pub use brmble_engine::capture::{
    CaptureConfig, Format, KeyConfig, Meter, Microphone, Transmit, VoiceConfig,
};
use brmble_engine::playout::Playout;
pub use brmble_engine::playout::{Level, PlayoutConfig};

use crate::voice::Standing;
use crate::{Client, ClientConfig, Events, Started, TransmitMode};
use orders::{Orders, orders};
use playing::{Clocks, Playing};
use report::Board;
pub(crate) use report::Histogram;
pub use report::{ReceivingReport, Report, SendingReport, Times};
use sending::Sending;

/// The sound of a call. The default follows the devices that the user chose for calls.
#[derive(Debug, Clone)]
pub struct CallConfig {
    /// `None` to only listen.
    pub microphone: Option<StreamConfig>,
    /// `None` to only speak.
    pub loudspeaker: Option<StreamConfig>,
    pub capture: CaptureConfig,
    pub playout: PlayoutConfig,
    /// Volume of everybody from the first sample on, see [`Call::set_volume`].
    pub volume: f32,
}

impl Default for CallConfig {
    fn default() -> Self {
        Self {
            microphone: Some(StreamConfig {
                // Shorter would not help: a packet is 10 ms, and its last block decides.
                period: Period::Default,
                ..StreamConfig::default()
            }),
            loudspeaker: Some(StreamConfig::default()),
            capture: CaptureConfig::default(),
            playout: PlayoutConfig::default(),
            volume: 1.0,
        }
    }
}

/// A started call and what it tells.
pub struct StartedCall {
    pub call: Call,
    /// What happens on the server. Keep reading them, see [`Events`].
    pub events: Events,
    /// What happens with the devices.
    pub devices: Receiver<(Direction, brmble_device::Event)>,
}

/// What the user wants.
#[derive(Clone, Copy)]
struct Wishes {
    muted: bool,
    deafened: bool,
    /// The user ended the call and did not start another one.
    hung_up: bool,
    /// The audio thread did not answer, so the gate in front of the sockets was closed.
    shut: bool,
}

impl Wishes {
    fn silent(self) -> bool {
        self.muted || self.deafened || self.hung_up
    }
}

/// One user who can talk with others on a server.
///
/// All calls return at once, or after some 20 ms if a thread hangs. Dropping it ends the call: what
/// was said still leaves, then the connection and the devices are closed.
pub struct Call {
    /// `None` only while dropping.
    client: Option<Client>,
    backend: Arc<dyn Backend>,
    board: Arc<Board>,
    standing: Arc<Standing>,
    /// Whoever changes something holds this until the threads know.
    wishes: Mutex<Wishes>,
    sending: Orders<sending::Order>,
    playing: Orders<playing::Order>,
    microphone: Option<Stream>,
    loudspeaker: Option<Stream>,
    threads: Vec<JoinHandle<()>>,
}

impl Call {
    /// Starts all threads and opens the devices. Nothing is connected before [`Call::connect`].
    ///
    /// `client.voice` says whether the user starts muted or deafened. Its transmit mode is not used:
    /// the engine decides about that by itself, for each sample.
    pub fn start(
        backend: Arc<dyn Backend>,
        mut client: ClientConfig,
        config: CallConfig,
    ) -> io::Result<StartedCall> {
        // The last packet comes after the key went up, so the session must not look at the key.
        client.voice.transmit_mode = TransmitMode::VoiceActivity;
        let wishes = Wishes {
            muted: client.voice.self_mute,
            deafened: client.voice.self_deaf,
            hung_up: false,
            shut: false,
        };
        let engine = |error| io::Error::other(format!("audio engine: {error}"));
        let encoder = Capture::new(config.capture).map_err(engine)?;
        let mut playout = Playout::new(config.playout).map_err(engine)?;
        playout.set_volume(config.volume);

        let Started {
            client,
            events,
            voice_sender,
            voice_receiver,
        } = Client::start(client)?;
        let clocks = Clocks::compare(&*backend, client.clock());
        let standing = voice_sender.standing().clone();
        let board = Arc::new(Board::default());
        let (tell, devices) = channel();
        let on_event = |direction| {
            let tell = tell.clone();
            // Nobody has to listen.
            move |event| drop(tell.send((direction, event)))
        };

        // Without a device these two still wake their threads.
        let (driver, reader) = capture(
            backend.clone(),
            config.microphone.clone().unwrap_or_default(),
            on_event(Direction::Capture),
        );
        let microphone = config.microphone.map(|_| driver);
        let (driver, writer) = playback(
            backend.clone(),
            config.loudspeaker.clone().unwrap_or_default(),
            on_event(Direction::Playback),
        );
        let loudspeaker = config.loudspeaker.map(|_| driver);

        let (to_sending, received) = orders(reader.waker());
        let sending = Sending::new(
            backend.clone(),
            reader,
            encoder,
            voice_sender,
            received,
            board.clone(),
            wishes.silent(),
        );
        let (to_playing, received) = orders(writer.waker());
        let playing = Playing::new(
            backend.clone(),
            clocks,
            writer,
            playout,
            voice_receiver,
            received,
            board.clone(),
        );
        // From here on dropping it cleans up, also if one of the threads does not start.
        let mut call = Self {
            client: Some(client),
            backend,
            board,
            standing,
            wishes: Mutex::new(wishes),
            sending: to_sending,
            playing: to_playing,
            microphone: None,
            loudspeaker: None,
            threads: Vec::new(),
        };
        if wishes.deafened {
            call.playing.give(playing::Order::Deafen(true));
        }
        let thread = |name: &str| thread::Builder::new().name(name.into());
        let send = thread("brmble-send").spawn(move || sending.run())?;
        call.threads.push(send);
        let play = thread("brmble-play").spawn(move || playing.run())?;
        call.threads.push(play);
        call.microphone = microphone.map(|driver| driver.spawn()).transpose()?;
        call.loudspeaker = loudspeaker.map(|driver| driver.spawn()).transpose()?;
        Ok(StartedCall {
            call,
            events,
            devices,
        })
    }

    /// The client behind it, for everything that has nothing to do with sound: channels, credentials,
    /// certificates and [`Client::snapshot`]. Mute, deafen, connect and disconnect with the methods
    /// of the call: those of the client work too, but cut off the last word.
    pub fn client(&self) -> &Client {
        self.client.as_ref().expect("only gone while dropping")
    }

    /// Connects now, see [`Client::connect`].
    pub fn connect(&self) {
        self.wish(|wishes| wishes.hung_up = false);
        self.client().connect();
    }

    /// Ends the utterance and then the connection. Nothing that is recorded later leaves, until
    /// [`Call::connect`].
    pub fn disconnect(&self) {
        self.wish(|wishes| wishes.hung_up = true);
        self.client().disconnect();
    }

    /// Stops our voice, or lets it go on. **Once this returns, nothing leaves that was recorded
    /// later.** What was recorded before still does, up to one packet, so others hear a clean end.
    pub fn set_muted(&self, muted: bool) {
        self.wish(|wishes| wishes.muted = muted);
    }

    /// Stops voice in both directions, or lets it go on. For our own voice it works like
    /// [`Call::set_muted`], and the two do not change each other.
    pub fn set_deafened(&self, deafened: bool) {
        self.wish(|wishes| wishes.deafened = deafened);
        self.playing.give_and_wait(playing::Order::Deafen(deafened));
    }

    /// Whether the engine keeps back all that is recorded now: because the user is muted or deafened,
    /// or because the server does not let us speak, see [`Snapshot`](crate::Snapshot). It is what the
    /// engine does and not what the user asked for, so this is what a program has to show.
    pub fn is_muted(&self) -> bool {
        self.wishes().shut || !self.board.open.load(Relaxed)
    }

    /// Whether the engine plays nothing, because the user is deafened.
    pub fn is_deafened(&self) -> bool {
        self.board.deafened.load(Relaxed)
    }

    fn wishes(&self) -> MutexGuard<'_, Wishes> {
        self.wishes.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wish(&self, change: impl FnOnce(&mut Wishes)) {
        let mut wishes = self.wishes();
        let before = *wishes;
        change(&mut wishes);
        let client = self.client();
        let mute = wishes.muted && !before.muted;
        let deafen = wishes.deafened && !before.deafened;
        // The thread ends the utterance and hands over the last packet. The session closes after that
        // packet, or at once if the thread does not answer.
        let ended = !wishes.silent()
            || before.silent()
            || self.sending.give_and_wait(sending::Order::Silence);
        if !ended {
            self.shut(&mut wishes);
        } else if mute || deafen {
            client.end_voice(mute, deafen);
        }
        // These start a new period, so what may have waited all the time is thrown away.
        if before.muted && !wishes.muted {
            client.set_self_mute(false);
        }
        if before.deafened && !wishes.deafened {
            client.set_self_deaf(false);
        }
        if before.silent() && !wishes.silent() {
            wishes.shut = false;
            self.sending.give(sending::Order::Speak(self.backend.now()));
        }
    }

    /// Closes the gate in front of the sockets, whatever the audio thread does.
    fn shut(&self, wishes: &mut Wishes) {
        wishes.shut = true;
        if wishes.deafened {
            self.client().set_self_deaf(true);
        }
        // Also after `disconnect`: the user has to speak up again.
        wishes.muted |= !wishes.deafened;
        if wishes.muted {
            self.client().set_self_mute(true);
        }
    }

    /// The push-to-talk key goes down now. Call it at the moment that the key moves.
    pub fn press(&self) {
        self.sending.give(sending::Order::Press(self.backend.now()));
    }

    /// The key goes up now. Who still speaks is heard for a moment longer, see [`KeyConfig::tail`].
    pub fn release(&self) {
        self.restrict(sending::Order::Release(self.backend.now()));
    }

    /// Changes when our voice is sent.
    pub fn set_transmit(&self, transmit: Transmit) {
        self.restrict(sending::Order::Transmit(transmit, self.backend.now()));
    }

    /// An order that can make the rules stricter. If the thread does not take it any more, the user is
    /// muted.
    fn restrict(&self, order: sending::Order) {
        if self.sending.give(order).is_none() {
            self.shut(&mut self.wishes());
        }
    }

    pub fn set_voice(&self, voice: VoiceConfig) {
        self.sending.give(sending::Order::Voice(voice));
    }

    pub fn set_key(&self, key: KeyConfig) {
        self.sending.give(sending::Order::Key(key));
    }

    /// The best that the encoder may make. If the server allows less, it makes less.
    pub fn set_format(&self, format: Format) {
        self.sending.give(sending::Order::Format(format));
    }

    /// Volume of everybody, 1 being unchanged.
    pub fn set_volume(&self, volume: f32) {
        self.playing.give(playing::Order::Volume(volume));
    }

    /// Volume and mute of one user, by session id. It lasts until the connection ends.
    pub fn set_level(&self, session: u32, level: Level) {
        self.playing.give(playing::Order::Level(session, level));
    }

    /// Goes to another microphone. Nothing happens in a call that started without one.
    pub fn set_microphone(&self, device: Selection) {
        if let Some(microphone) = &self.microphone {
            microphone.select(device);
        }
    }

    /// Goes to another loudspeaker, see [`Call::set_microphone`].
    pub fn set_loudspeaker(&self, device: Selection) {
        if let Some(loudspeaker) = &self.loudspeaker {
            loudspeaker.select(device);
        }
    }

    /// Our own voice, for a level meter, while muted too. The peak is the highest since the last call.
    /// [`Meter::sending`] says whether sound leaves at this moment.
    pub fn meter(&self) -> Meter {
        self.board.meter()
    }

    /// Session ids of everybody whose voice is playing now.
    pub fn talking(&self) -> Vec<u32> {
        self.board.talking().collect()
    }

    pub fn report(&self) -> Report {
        let state = |stream: &Stream| (stream.status(), stream.stats());
        let board = &self.board;
        Report {
            sending: SendingReport {
                counters: board.sent(),
                format: board.format(),
                microphone: board.microphone.read(),
                waited: board.waited.read(),
                queued: self.standing.queued.read(),
                refused: board.refused.load(Relaxed),
                broken_off: board.broken_off.load(Relaxed),
            },
            receiving: ReceivingReport {
                counters: board.played(),
                buffered: board.buffered.read(),
                loudspeaker: board.loudspeaker.read(),
                round: board.round.read(),
            },
            microphone: self.microphone.as_ref().map(state),
            loudspeaker: self.loudspeaker.as_ref().map(state),
        }
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        // The utterance ends first, then the connection, which sends what still waits.
        self.sending.give_and_wait(sending::Order::Stop);
        self.client = None;
        self.playing.give(playing::Order::Stop);
        self.microphone = None;
        self.loudspeaker = None;
        for thread in self.threads.drain(..) {
            // A panic there was already reported by the thread itself.
            let _ = thread.join();
        }
    }
}
