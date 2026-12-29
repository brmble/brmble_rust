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
//! | `brmble-net` to `brmble-play` | 512 packets | [`Snapshot::voice_overflow`](crate::Snapshot::voice_overflow). Who left and how loud somebody has to be wait beside it, and go before new voice |
//! | Orders of the user | 256 | The user is muted. What was refused goes first when the user speaks again |
//!
//! With a talk key there is one more thread, `brmble-key`, see [`crate::talk_key`]. If it hangs while the
//! key is down, `brmble-send` closes the microphone by itself.
//!
//! **Muting does not depend on any of these threads.** [`Call::set_muted`] first asks for a clean end,
//! which usually takes less than a millisecond. If there is no answer within 20 ms, it closes the gate
//! in front of the sockets. Of what waits in a queue at that moment only the end of the utterance still
//! leaves, one packet.
//!
//! `brmble-send` can hear of all that later than the gate. So what it makes only leaves once it obeyed the order
//! to speak again: before that, the gate takes it for sound from before the unmute, and keeps it.
//!
//! **One clock.** Keys, changes and samples all have times of [`Backend::now`]. A time in the future
//! counts as now where it comes in, so no mistake with a clock can keep the user silent.

mod bluetooth;
mod costs;
mod key;
mod orders;
mod playing;
mod report;
mod sending;
#[cfg(test)]
pub(crate) mod whole;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// What a caller needs of the devices, so that it does not have to know the crate behind it. `fake` is
/// an imagined computer: with that the tests of a caller open no real device.
pub use brmble_device::{
    Backend, Connection, DeviceId, DeviceInfo, Direction, Event as DeviceEvent, Failure, Kind,
    Next, Period, Processing, Role, Selection, Stats, Status, StreamConfig, StreamInfo, WhenLost,
    fake, system,
};
use brmble_device::{Driver, Stream, capture, playback};
use brmble_engine::capture::Capture;
pub use brmble_engine::capture::{
    CaptureConfig, Format, KeyConfig, Meter, Microphone, Transmit, VoiceConfig,
};
use brmble_engine::playout::{Costs, Playout};
pub use brmble_engine::playout::{Level, PlayoutConfig};

use crate::talk_key::{Key, Keyboard};
use crate::voice::Standing;
use crate::{
    Client, ClientConfig, Clock, Credentials, Events, Fingerprint, Snapshot, Started, TextId,
    TextTarget, Texts, Time, TransmitMode,
};
use bluetooth::Guard;
use key::{Ends, TalkKey};
pub use key::{KeyState, TalkKeyStatus};
use orders::{InForce, Orders, orders};
use playing::{Clocks, Playing};
use report::Board;
pub(crate) use report::Histogram;
pub use report::{LatePacket, ReceivingReport, Report, SendingReport, Times};
use sending::Sending;

/// The loudspeaker opens after this in any case, also if the thread that plays is not ready. It usually is
/// after about 20 ms.
const READY: Duration = Duration::from_millis(500);

/// The sound of a call. The default follows the devices that the user chose for calls.
#[derive(Debug, Clone)]
pub struct CallConfig {
    /// `None` to only listen.
    pub microphone: Option<StreamConfig>,
    /// `None` to only speak.
    pub loudspeaker: Option<StreamConfig>,
    pub capture: CaptureConfig,
    pub copies: SendCopies,
    pub playout: PlayoutConfig,
    /// Volume of everybody from the first sample on, see [`Call::set_volume`].
    pub volume: f32,
    /// Microphones of Bluetooth headsets that the user agreed to before, see
    /// [`Call::bluetooth_question`].
    pub bluetooth: Vec<DeviceId>,
    /// Where the talk key comes from: [`talk_key::keyboard`](crate::talk_key::keyboard). `None` if this
    /// program does not need one. No key is read before [`Call::set_talk_key`].
    pub keyboard: Option<Arc<dyn Keyboard>>,
    /// The program sets this while the user writes in one of its windows. As long as such a window is in
    /// front, a talk key that [types](crate::talk_key::KeyKind::Types) then only does that. Otherwise the
    /// first letter would open the microphone. A hold from before goes on.
    pub writes: Arc<AtomicBool>,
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
            copies: SendCopies::default(),
            playout: PlayoutConfig::default(),
            volume: 1.0,
            bluetooth: Vec::new(),
            keyboard: None,
            writes: Arc::default(),
        }
    }
}

/// When every packet also has a [copy](brmble_engine::codec::copies) of an older one, which brings back speech that got
/// lost. Only packets of the [usual format](Format::default) have them, so not if the user or the server wants less.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SendCopies {
    /// Until it is known what the clients of others and real networks make of them.
    #[default]
    Never,
    /// While the server misses much of what we send, see [`brmble_proto::copies`].
    AgainstLoss,
    /// Only for tests. Not while voice goes over TCP, where nothing gets lost.
    Always,
}

/// A started call and what it tells.
pub struct StartedCall {
    pub call: Call,
    /// What happens on the server. Keep reading them, see [`Events`].
    pub events: Events,
    /// What others write. Who does not want it can drop this.
    pub texts: Texts,
    /// What happens with the devices.
    pub devices: Receiver<(Direction, DeviceEvent)>,
}

/// Restrictions that the thread of the microphone did not take, because its queue was full. Without
/// them it would go on under the old rule when the user speaks again, with a key that is up for example.
#[derive(Default)]
struct Owed {
    /// The thread does not know that the user was muted, whatever the reason was.
    silence: bool,
    /// The last time that the key went up.
    release: Option<Time>,
    transmit: Option<(Transmit, Time)>,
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
    wishes: Mutex<(Wishes, Owed)>,
    sending: Arc<Orders<sending::Order>>,
    playing: Arc<Orders<playing::Order>>,
    talk_key: TalkKey,
    /// Goes along with every order for the way of sending. Held while an order with it is given, so that the
    /// last value is also in the last order. Giving never takes longer because of that: the queue has one
    /// giver at a time anyway.
    voice: Mutex<VoiceConfig>,
    /// Both change together with the queue of their order.
    transmit: Mutex<InForce<Transmit>>,
    volume: Mutex<InForce<f32>>,
    guard: Arc<Guard>,
    microphone: Option<Stream>,
    loudspeaker: Option<Stream>,
    threads: Vec<JoinHandle<()>>,
}

/// A call whose threads do not run yet.
struct Assembled {
    started: StartedCall,
    sending: Sending,
    playing: Playing,
    microphone: Option<Driver>,
    loudspeaker: Option<Driver>,
}

impl Call {
    /// Starts all threads and opens the devices. Nothing is connected before [`Call::connect`].
    ///
    /// `client.voice` says whether the user starts muted or deafened. Its transmit mode is not used:
    /// the engine decides about that by itself, for each sample.
    pub fn start(
        backend: Arc<dyn Backend>,
        client: ClientConfig,
        config: CallConfig,
    ) -> io::Result<StartedCall> {
        // Only deep concealment needs to know it.
        let deep = config.playout.conceal.deep;
        let measure = move || deep.then(costs::measure)?.ok();
        Self::start_with(backend, client, config, READY, measure)
    }

    /// The thread that plays first measures how fast this computer is. The loudspeaker opens after that,
    /// because its second round needs sound within milliseconds. But it waits at most for `patience`.
    fn start_with(
        backend: Arc<dyn Backend>,
        client: ClientConfig,
        config: CallConfig,
        patience: Duration,
        measure: impl FnOnce() -> Option<Costs> + Send + 'static,
    ) -> io::Result<StartedCall> {
        // From here on dropping it cleans up, also if one of the threads does not start.
        let Assembled {
            mut started,
            sending,
            playing,
            microphone,
            loudspeaker,
        } = Self::assemble(backend, client, config)?;
        let call = &mut started.call;
        let thread = |name: &str| thread::Builder::new().name(name.into());
        let send = thread("brmble-send").spawn(move || sending.run())?;
        call.threads.push(send);
        let (ready, is_ready) = channel();
        let measure = move || {
            let costs = measure();
            let _ = ready.send(());
            costs
        };
        let play = thread("brmble-play").spawn(move || playing.run(measure))?;
        call.threads.push(play);
        call.microphone = microphone.map(Driver::spawn).transpose()?;
        if is_ready.recv_timeout(patience) == Err(RecvTimeoutError::Disconnected) {
            return Err(io::Error::other("the thread that plays has ended"));
        }
        call.loudspeaker = loudspeaker.map(Driver::spawn).transpose()?;
        Ok(started)
    }

    fn assemble(
        backend: Arc<dyn Backend>,
        mut client: ClientConfig,
        config: CallConfig,
    ) -> io::Result<Assembled> {
        // The last packet comes after the key went up, so the session must not look at the key.
        client.voice.transmit_mode = TransmitMode::VoiceActivity;
        let wishes = Wishes {
            muted: client.voice.self_mute,
            deafened: client.voice.self_deaf,
            hung_up: false,
            shut: false,
        };
        let engine = |error| io::Error::other(format!("audio engine: {error}"));
        let (mode, voice) = (config.capture.transmit, config.capture.voice);
        let encoder = Capture::new(config.capture).map_err(engine)?;
        let mut playout = Playout::new(config.playout).map_err(engine)?;
        playout.set_volume(config.volume);

        let Started {
            client,
            events,
            texts,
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
        let microphone = config.microphone.clone().unwrap_or_default();
        let selection = microphone.device.clone();
        let guard = Arc::new(Guard::new(backend.clone(), selection, config.bluetooth));
        let (driver, reader) = capture(guard.clone(), microphone, on_event(Direction::Capture));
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
        )
        .with_copies(config.copies);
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
        let transmit = to_sending.in_force(mode);
        let volume = to_playing.in_force(Level::limit(config.volume));
        let (to_sending, to_playing) = (Arc::new(to_sending), Arc::new(to_playing));
        let ends = Ends {
            backend: backend.clone(),
            board: board.clone(),
            standing: standing.clone(),
            sending: to_sending.clone(),
            playing: to_playing.clone(),
        };
        let call = Self {
            talk_key: TalkKey::new(config.keyboard, config.writes, ends, mode, wishes.silent()),
            client: Some(client),
            backend,
            board,
            standing,
            wishes: Mutex::new((wishes, Owed::default())),
            voice: Mutex::new(voice),
            transmit: Mutex::new(transmit),
            volume: Mutex::new(volume),
            sending: to_sending,
            playing: to_playing,
            guard,
            microphone: None,
            loudspeaker: None,
            threads: Vec::new(),
        };
        if wishes.deafened {
            call.playing.give(playing::Order::Deafen(true));
        }
        Ok(Assembled {
            started: StartedCall {
                call,
                events,
                texts,
                devices,
            },
            sending,
            playing,
            microphone,
            loudspeaker,
        })
    }

    /// Not public: who mutes or connects here goes past the thread of the microphone, and then sound from during a
    /// mute can leave after it.
    fn client(&self) -> &Client {
        self.client.as_ref().expect("only gone while dropping")
    }

    /// See [`Client::snapshot`].
    pub fn snapshot(&self) -> Snapshot {
        self.client().snapshot()
    }

    /// The clock of the times in [`Events`].
    pub fn clock(&self) -> Clock {
        self.client().clock()
    }

    /// See [`Client::join_channel`].
    pub fn join_channel(&self, channel: u32) {
        self.client().join_channel(channel);
    }

    /// See [`Client::send_text`].
    pub fn send_text(&self, target: TextTarget, text: String) -> TextId {
        self.client().send_text(target, text)
    }

    /// See [`Client::set_credentials`].
    pub fn set_credentials(&self, credentials: Credentials) {
        self.client().set_credentials(credentials);
    }

    /// See [`Client::trust_certificate`].
    pub fn trust_certificate(&self, certificate: Fingerprint) {
        self.client().trust_certificate(certificate);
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
    /// later.** Of what was recorded before one packet still can, so that others hear a clean end. Over
    /// the tunnel that is one more, if its message was already given to TLS and waits for the network.
    ///
    /// If the audio thread has not taken what the user wanted before, the user stays muted. See
    /// [`Call::is_muted`], and try again.
    pub fn set_muted(&self, muted: bool) {
        self.wish(|wishes| wishes.muted = muted);
    }

    /// Stops voice in both directions, or lets it go on. For our own voice it works like
    /// [`Call::set_muted`], and the two do not change each other.
    pub fn set_deafened(&self, deafened: bool) {
        self.wish(|wishes| wishes.deafened = deafened);
        if let Some(number) = self.playing.give(playing::Order::Deafen(deafened)) {
            self.playing.wait(number);
        }
    }

    /// Whether the engine keeps back all that is recorded now: because the user is muted or deafened,
    /// or because the server does not let us speak, see [`Snapshot`](crate::Snapshot). It is what the
    /// engine does and not what the user asked for, so this is what a program has to show.
    pub fn is_muted(&self) -> bool {
        self.wishes().0.shut || !self.board.open.load(Relaxed)
    }

    /// Whether the user has to unmute to be heard. That is so after [`Call::set_muted`], and also if the
    /// audio thread did not take an order that could make the rules stricter. The next call needs this
    /// for its `self_mute`.
    pub fn is_self_muted(&self) -> bool {
        self.wishes().0.muted
    }

    /// Whether our voice was closed without an answer of the thread that sends. Either that took more than
    /// some 20 ms, or the thread did not take an order at all: to be silent, to follow a stricter rule, or to
    /// speak again. Nothing leaves, but the last packet may be missing, so that others hear no clean end. It
    /// goes back when the user speaks again.
    pub fn closed_without_answer(&self) -> bool {
        self.wishes().0.shut
    }

    /// Whether the engine plays nothing, because the user is deafened.
    pub fn is_deafened(&self) -> bool {
        self.board.deafened.load(Relaxed)
    }

    fn wishes(&self) -> MutexGuard<'_, (Wishes, Owed)> {
        lock(&self.wishes)
    }

    fn wish(&self, change: impl FnOnce(&mut Wishes)) {
        let mut guard = self.wishes();
        let (wishes, owed) = &mut *guard;
        let before = *wishes;
        change(wishes);
        if wishes.silent() {
            self.talk_key.set_silent(true);
        }
        let speaks = before.silent() && !wishes.silent();
        if speaks && !self.settle(owed) {
            // The thread would speak under a rule that the user already changed.
            wishes.muted = true;
        }
        let client = self.client();
        let mute = wishes.muted && !before.muted;
        let deafen = wishes.deafened && !before.deafened;
        let ends = wishes.silent() && !before.silent();
        // The thread ends the utterance and hands over the last packet. The session closes after that
        // packet, or at once if the thread does not answer.
        if ends && !self.silence(owed) {
            self.shut(wishes);
        } else if mute || deafen {
            client.end_voice(mute, deafen);
        }
        // The thread may still make packets of older sound. They name an older permission.
        if (before.muted && !wishes.muted) || (before.deafened && !wishes.deafened) {
            client.new_permission();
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
            // The gate is open again, but only for what the thread makes after this order.
            let speak = sending::Order::Speak(self.backend.now(), client.permission());
            if self.sending.give(speak).is_none() {
                self.shut(wishes);
            }
        }
        // After the order to speak, so that a key cannot be faster.
        self.talk_key.set_silent(wishes.silent());
    }

    /// Ends the utterance. `false` if the thread of the microphone does not answer.
    fn silence(&self, owed: &mut Owed) -> bool {
        let number = self
            .settle(owed)
            .then(|| self.sending.give(sending::Order::Silence))
            .flatten();
        owed.silence |= number.is_none();
        number.is_some_and(|number| self.sending.wait(number))
    }

    /// Gives the thread of the microphone what it refused before. `false` if it still does.
    fn settle(&self, owed: &mut Owed) -> bool {
        let number = |order| self.sending.give(order);
        let give = |order| number(order).is_some();
        if owed.silence {
            owed.silence = !give(sending::Order::Silence);
        }
        if let Some(at) = owed.release
            && let Some(up) = number(sending::Order::Release(at))
        {
            self.talk_key.button_up(up);
            owed.release = None;
        }
        if let Some((transmit, at)) = owed.transmit {
            let voice = lock(&self.voice);
            if let Some(number) = number(sending::Order::Transmit(transmit, *voice, at)) {
                lock(&self.transmit).give(number, transmit);
                owed.transmit = None;
            }
        }
        !owed.silence && owed.release.is_none() && owed.transmit.is_none()
    }

    /// Closes the gate in front of the sockets, whatever the audio thread does.
    fn shut(&self, wishes: &mut Wishes) {
        wishes.shut = true;
        self.client().new_permission();
        if wishes.deafened {
            self.client().set_self_deaf(true);
        }
        // Also after `disconnect`: the user has to speak up again.
        wishes.muted |= !wishes.deafened;
        if wishes.muted {
            self.client().set_self_mute(true);
        }
        self.talk_key.set_silent(true);
    }

    /// The push-to-talk key goes down now. Call it at the moment that the key moves.
    pub fn press(&self) {
        let at = self.backend.now();
        if self.settle(&mut self.wishes().1) {
            self.sending.give(sending::Order::Press(at));
        }
    }

    /// The key goes up now. Who still speaks is heard for a moment longer, see [`KeyConfig::tail`]. This also
    /// ends a hold of [`Call::set_talk_key`]: that key has to go up before it counts again.
    pub fn release(&self) {
        let at = self.backend.now();
        let (wishes, owed) = &mut *self.wishes();
        owed.release = Some(at);
        self.restrict(wishes, owed);
    }

    /// Changes when our voice is sent. Returns whether the thread of the microphone got it; if not, the
    /// user is muted. It counts a moment later, see [`Call::transmit`].
    pub fn set_transmit(&self, transmit: Transmit) -> bool {
        self.change_transmit(transmit, None)
    }

    /// Together with what [`Call::set_voice`] changes, in one order: there is no moment with the one and
    /// without the other. If it is refused, both come when the user speaks again.
    pub fn set_transmit_and_voice(&self, transmit: Transmit, voice: VoiceConfig) -> bool {
        self.change_transmit(transmit, Some(voice))
    }

    fn change_transmit(&self, transmit: Transmit, voice: Option<VoiceConfig>) -> bool {
        let (wishes, owed) = &mut *self.wishes();
        if let Some(voice) = voice {
            *lock(&self.voice) = voice;
        }
        // A talk key stops before the order, and starts after it.
        let talks = transmit == Transmit::PushToTalk;
        if !talks {
            self.talk_key.set_push_to_talk(false);
        }
        // The time of its turn: the engine leaves out what is older than what it has.
        owed.transmit = Some((transmit, self.backend.now()));
        let settled = self.restrict(wishes, owed);
        self.talk_key.set_push_to_talk(talks);
        settled
    }

    /// The key that opens the microphone with [`Transmit::PushToTalk`], also while another program is in
    /// front. `None` for no key, which is how every call starts.
    ///
    /// The keyboard is only read while the key can do something: with push-to-talk, a connection that lets
    /// the user speak, and not muted or deafened. The key has to go up once before it counts. It works
    /// next to [`Call::press`], and whichever of the two is let go first ends both.
    ///
    /// An error means that there is no [`CallConfig::keyboard`], or that its thread could not start. What
    /// goes wrong later is in [`Call::talk_key`].
    pub fn set_talk_key(&self, key: Option<Key>) -> io::Result<()> {
        self.talk_key.set_key(key)
    }

    /// What happens with the talk key now, and how often it had to be let go for the user. Look at it
    /// again and again.
    pub fn talk_key(&self) -> TalkKeyStatus {
        self.talk_key.status()
    }

    /// When our voice is sent now. It is what the engine does and not what the user asked for.
    pub fn transmit(&self) -> Transmit {
        lock(&self.transmit).read()
    }

    /// Gives something that can make the rules stricter. If the thread does not take it, the user is
    /// muted, and it goes first when the user speaks again.
    fn restrict(&self, wishes: &mut Wishes, owed: &mut Owed) -> bool {
        let settled = self.settle(owed);
        if !settled {
            // The thread hears nothing of this mute, and would go on after it as if nothing happened.
            owed.silence = true;
            self.shut(wishes);
        }
        settled
    }

    /// What it takes to open the microphone with [`Transmit::VoiceActivation`], and how long it stays open.
    /// Push-to-talk listens to it too, for the last word after the key goes up. Returns whether the thread of
    /// the microphone got it; if not, nothing changes.
    ///
    /// It gives no permission: what was recorded before an unmute or under another way of sending stays here,
    /// whatever this says.
    pub fn set_voice(&self, voice: VoiceConfig) -> bool {
        let mut now = lock(&self.voice);
        let arrived = self.sending.give(sending::Order::Voice(voice)).is_some();
        if arrived {
            *now = voice;
        }
        arrived
    }

    /// Makes steady noise softer in what we send, see
    /// [`Capture::set_noise_suppression`](brmble_engine::capture::Capture::set_noise_suppression) for what it
    /// costs and when it counts. Returns whether the thread of the microphone got it; if not, nothing changes.
    pub fn set_noise_suppression(&self, on: bool) -> bool {
        self.sending.give(sending::Order::Suppress(on)).is_some()
    }

    pub fn set_key(&self, key: KeyConfig) {
        self.sending.give(sending::Order::Key(key));
    }

    /// The best that the encoder may make. If the server allows less, it makes less.
    pub fn set_format(&self, format: Format) {
        self.sending.give(sending::Order::Format(format));
    }

    /// Volume of everybody, 1 being unchanged. Returns whether the thread of the loudspeaker got it. It
    /// counts a moment later, see [`Call::volume`].
    pub fn set_volume(&self, volume: f32) -> bool {
        // Held until both know, so that two callers cannot change places in between.
        let mut in_force = lock(&self.volume);
        let number = self.playing.give(playing::Order::Volume(volume));
        if let Some(number) = number {
            in_force.give(number, Level::limit(volume));
        }
        number.is_some()
    }

    /// The volume of everybody that the engine uses now, between 0 and [`Level::MAX`].
    pub fn volume(&self) -> f32 {
        lock(&self.volume).read()
    }

    /// Volume and mute of one user, by session id. It lasts until that user leaves or the connection
    /// ends: the server gives the same id to somebody else later. To remember it for longer, see
    /// [`User::hash`](crate::User::hash).
    ///
    /// This never waits, so it promises nothing: it counts a moment later, and [`Call::level`] says so.
    /// Nothing happens if there is nobody with this id, if [`Level::MAX_CHOSEN`] others have a level of
    /// their own, or if the thread of the loudspeaker is far behind.
    pub fn set_level(&self, session: u32, level: Level) {
        let connection = self.standing.connection();
        self.client().set_level(connection, session, level);
    }

    /// The level that the engine uses for one user now. The usual one if there is nobody with this id.
    pub fn level(&self, session: u32) -> Level {
        self.client().level(session)
    }

    /// Goes to another microphone. The one before stops at once, also if the other one does not work or
    /// has to ask first. Nothing happens in a call that started without one, or if it is the same choice
    /// and that microphone works.
    pub fn set_microphone(&self, device: Selection) {
        if let Some(microphone) = &self.microphone {
            let is_new = self.guard.choose(device.clone());
            if is_new || !matches!(microphone.status(), Status::Running(_)) {
                microphone.select(device);
            }
        }
    }

    /// The Bluetooth headset whose microphone the call would use now, if the user agrees. Opening it
    /// puts all sound of the headset in the quality of a telephone, for every program, so **it never
    /// opens without a yes**, whatever made it the device.
    ///
    /// Until then the microphone that was in use goes on, if the headset only became the default. If the
    /// user chose the headset, or nothing was in use, there is no microphone and [`Report::microphone`]
    /// says [`Failure::Denied`]. So whoever knows that a choice is a headset
    /// ([`DeviceInfo::connection`]) can better ask before [`Call::set_microphone`].
    ///
    /// Look at it again and again: a headset can become the default at any moment. Answer with
    /// [`Call::allow_bluetooth`], or choose another one with [`Call::set_microphone`].
    pub fn bluetooth_question(&self) -> Option<DeviceInfo> {
        self.microphone.as_ref()?;
        self.guard.question()
    }

    /// The user agrees to the microphone of this headset, until the call is dropped. If the call waits
    /// for it, it opens now. For the next call see [`CallConfig::bluetooth`].
    pub fn allow_bluetooth(&self, device: DeviceId) {
        if let Some(selection) = self.guard.allow(device)
            && let Some(microphone) = &self.microphone
        {
            microphone.select(selection);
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

    /// Packets that came too late to be played, after the first `seen`. That starts at 0 and moves on by
    /// itself. If there are more than 15 new ones, the oldest are missing.
    pub fn late_packets(&self, seen: &mut u64) -> Vec<LatePacket> {
        self.board.late_since(seen)
    }

    /// When a packet of ours with this number went to the network thread, for about the last 5 seconds. On
    /// the same clock as [`LatePacket`].
    pub fn handed_over(&self, sequence: u64) -> Option<Time> {
        self.board.handed(sequence)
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
                unheard: board.unheard.load(Relaxed),
            },
            microphone: self.microphone.as_ref().map(state),
            loudspeaker: self.loudspeaker.as_ref().map(state),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Drop for Call {
    fn drop(&mut self) {
        self.talk_key.stop();
        // The utterance ends first, then the connection, which sends what still waits.
        self.sending.stop_and_wait();
        self.client = None;
        self.playing.stop();
        self.microphone = None;
        self.loudspeaker = None;
        for thread in self.threads.drain(..) {
            // A panic there was already reported by the thread itself.
            let _ = thread.join();
        }
    }
}

/// The thread of the microphone by hand, so that it can stand still.
#[cfg(test)]
mod tests {
    use std::time::Duration;

    use brmble_device::fake::{Fake, Spec};

    use super::*;
    use crate::{Identity, ServerAddress, VoiceSettings};

    struct ByHand {
        fake: Arc<Fake>,
        call: Call,
        sending: Sending,
        microphone: Driver,
    }

    /// Of somebody who does not connect.
    fn client() -> ClientConfig {
        ClientConfig {
            server: ServerAddress {
                host: "127.0.0.1".into(),
                port: 1,
            },
            identity: Identity::create().unwrap(),
            credentials: Credentials {
                username: "anna".into(),
                password: None,
                tokens: vec![],
            },
            certificate: None,
            release: String::new(),
            voice: VoiceSettings {
                self_mute: false,
                self_deaf: false,
                transmit_mode: TransmitMode::VoiceActivity,
                channel: None,
            },
        }
    }

    impl ByHand {
        /// As if the server lets the user speak.
        fn online(transmit: Transmit) -> Self {
            let fake = Fake::new(1);
            let device = fake.add(Direction::Capture, "microphone", Spec::default());
            fake.set_default(Direction::Capture, Some(&device));
            fake.set_room(&device, |time| {
                0.2 * (time * 300.0 * std::f64::consts::TAU).sin() as f32
            });
            let mut config = CallConfig {
                loudspeaker: None,
                ..CallConfig::default()
            };
            config.capture.transmit = transmit;
            let assembled = Call::assemble(fake.clone(), client(), config).unwrap();
            assembled.started.call.standing.set_open(true);
            let mut this = Self {
                fake,
                call: assembled.started.call,
                sending: assembled.sending,
                microphone: assembled.microphone.unwrap(),
            };
            this.run(200);
            this
        }

        /// Returns how many packets were made.
        fn run(&mut self, ms: u64) -> u64 {
            let before = self.packets();
            for _ in 0..ms {
                step(&self.fake, &mut self.microphone, &mut self.sending);
            }
            self.packets() - before
        }

        fn packets(&self) -> u64 {
            self.call.report().sending.counters.packets
        }

        fn utterances(&self) -> u64 {
            self.call.report().sending.counters.utterances
        }

        /// Remembers the tickets of all packets from here on.
        fn watch(&mut self) {
            self.sending.voice().by_hand.tickets = Some(Arc::default());
        }

        /// How many packets since the last time the gate lets through now.
        fn leaving(&mut self) -> usize {
            let tickets = self.sending.voice().by_hand.tickets.as_ref().unwrap();
            let tickets = std::mem::take(&mut *lock(tickets));
            let gate = self.call.client().gate();
            let passes = tickets
                .into_iter()
                .filter(|ticket| gate.pass(*ticket).is_some());
            passes.count()
        }

        /// Runs up to the round in which the thread hands over a packet. The user does this in the middle of it, when
        /// the packet is encoded and has no ticket yet.
        fn hand_over_while(&mut self, act: fn(&Call)) {
            let ((begin, begun), (end, ended)) = (channel(), channel());
            let done = Arc::new(AtomicBool::new(false));
            let tell = done.clone();
            self.sending.voice().by_hand.before = Some(Box::new(move || {
                if !tell.swap(true, Relaxed) {
                    begin.send(()).unwrap();
                    ended.recv().unwrap();
                }
            }));
            let call = &self.call;
            thread::scope(|scope| {
                scope.spawn(move || {
                    begun.recv().unwrap();
                    act(call);
                    end.send(()).unwrap();
                });
                while !done.load(Relaxed) {
                    step(&self.fake, &mut self.microphone, &mut self.sending);
                }
            });
        }

        /// The thread stands still for so long that it takes no more orders.
        fn fill(&self) {
            let order = || sending::Order::Key(KeyConfig::default());
            while self.call.sending.give(order()).is_some() {}
        }
    }

    /// One millisecond.
    fn step(fake: &Fake, microphone: &mut Driver, sending: &mut Sending) {
        microphone.step(fake.now());
        fake.advance(fake.now() + Duration::from_millis(1));
        sending.round();
    }

    /// A computer with a microphone and a loudspeaker, on which every thread runs.
    fn devices() -> (Arc<Fake>, DeviceId, DeviceId) {
        let fake = Fake::new(1);
        let [microphone, speaker] = [
            (Direction::Capture, "microphone"),
            (Direction::Playback, "speaker"),
        ]
        .map(|(direction, name)| {
            let device = fake.add(direction, name, Spec::default());
            fake.set_default(direction, Some(&device));
            device
        });
        (fake, microphone, speaker)
    }

    /// Whether it opens within this time.
    fn opens(fake: &Fake, device: &DeviceId, time: Duration) -> bool {
        let end = std::time::Instant::now() + time;
        while !fake.is_open(device) && std::time::Instant::now() < end {
            thread::sleep(Duration::from_millis(1));
        }
        fake.is_open(device)
    }

    const LONG: Duration = Duration::from_secs(20);

    /// With silence in its second round, whoever speaks first is heard too late until his first pause.
    #[test]
    fn the_loudspeaker_opens_when_its_thread_is_ready() {
        let (fake, microphone, speaker) = devices();
        let (tell, told) = channel();
        let theirs = (fake.clone(), microphone, speaker.clone());
        let measure = move || {
            let (fake, microphone, speaker) = theirs;
            // Nothing else waits for this.
            let recorded = opens(&fake, &microphone, LONG);
            let played = opens(&fake, &speaker, Duration::from_millis(200));
            tell.send((recorded, played)).unwrap();
            None
        };
        let config = CallConfig::default();
        let started = Call::start_with(fake.clone(), client(), config, LONG, measure).unwrap();
        assert_eq!(told.recv(), Ok((true, false)));
        assert!(opens(&fake, &speaker, LONG));
        drop(started);
    }

    #[test]
    fn a_thread_that_hangs_does_not_keep_the_loudspeaker_closed() {
        let (fake, _, speaker) = devices();
        let (tell, told) = channel();
        let theirs = (fake.clone(), speaker);
        let measure = move || {
            tell.send(opens(&theirs.0, &theirs.1, LONG)).unwrap();
            None
        };
        let (config, patience) = (CallConfig::default(), Duration::from_millis(10));
        let started = Call::start_with(fake.clone(), client(), config, patience, measure).unwrap();
        assert_eq!(told.recv(), Ok(true));
        drop(started);
    }

    #[test]
    fn a_call_without_the_thread_that_plays_does_not_start() {
        let (fake, microphone, speaker) = devices();
        let theirs = (fake.clone(), microphone.clone());
        let measure = move || {
            assert!(opens(&theirs.0, &theirs.1, LONG));
            panic!("this is a test");
        };
        let config = CallConfig::default();
        let started = Call::start_with(fake.clone(), client(), config, LONG, measure);
        assert!(started.is_err());
        assert_eq!((fake.opened(&microphone), fake.opened(&speaker)), (1, 0));
        assert!(!fake.is_open(&microphone));
    }

    /// Nothing of what the user did in the meantime is forgotten when the thread goes on.
    #[test]
    fn a_restriction_that_was_refused_counts_when_the_user_speaks_again() {
        type Act = fn(&Call);
        let up: Act = Call::release;
        let key: Act = |call| assert!(!call.set_transmit(Transmit::PushToTalk));
        for (transmit, restrict) in [(Transmit::PushToTalk, up), (Transmit::Continuous, key)] {
            let mut anna = ByHand::online(transmit);
            anna.call.press();
            assert!(anna.run(100) > 5);
            if transmit == Transmit::Continuous {
                anna.call.release();
                assert!(anna.run(100) > 5);
            }

            anna.fill();
            assert!(!anna.call.is_self_muted());
            restrict(&anna.call);
            assert!(anna.call.is_muted() && anna.call.is_self_muted());
            assert_eq!(anna.call.transmit(), transmit, "what the engine does");
            // It still stands still, so the user stays muted.
            anna.call.set_muted(false);
            assert!(anna.call.is_muted());
            anna.run(300);
            assert!(anna.call.is_muted());

            anna.call.set_muted(false);
            // The end of the utterance before, and nothing new.
            assert!(anna.run(20) <= 1);
            assert_eq!(anna.run(300), 0);
            assert!(!anna.call.is_muted() && !anna.call.is_self_muted());
            anna.call.press();
            assert!(anna.run(100) > 5);
            anna.call.release();
            anna.run(300);
            assert_eq!(anna.run(100), 0);
        }
    }

    #[test]
    fn what_is_in_force_is_what_the_thread_obeyed() {
        let mut anna = ByHand::online(Transmit::Continuous);
        assert_eq!(anna.call.transmit(), Transmit::Continuous);
        assert!(anna.call.set_transmit(Transmit::PushToTalk));
        assert_eq!(anna.call.transmit(), Transmit::Continuous);
        anna.run(1);
        assert_eq!(anna.call.transmit(), Transmit::PushToTalk);

        // Refused, so it says no. It comes when the user speaks again.
        anna.fill();
        assert!(!anna.call.set_transmit(Transmit::VoiceActivation));
        assert!(anna.call.is_muted());
        anna.run(100);
        assert_eq!(anna.call.transmit(), Transmit::PushToTalk);
        anna.call.set_muted(false);
        anna.run(1);
        assert_eq!(anna.call.transmit(), Transmit::VoiceActivation);
    }

    /// There is no moment with the one and without the other, also if the thread refuses it at first.
    #[test]
    fn the_way_of_sending_and_what_opens_it_change_together() {
        use Transmit::{PushToTalk, VoiceActivation};
        let above_noise = |above_noise| VoiceConfig {
            above_noise,
            ..VoiceConfig::default()
        };
        let mut anna = ByHand::online(PushToTalk);
        let both = |anna: &mut ByHand| {
            anna.run(1);
            let config = anna.sending.config();
            (config.transmit, config.voice.above_noise)
        };
        assert_eq!(both(&mut anna), (PushToTalk, 5.0));
        let change = anna
            .call
            .set_transmit_and_voice(VoiceActivation, above_noise(0.0));
        assert!(change);
        assert_eq!(both(&mut anna), (VoiceActivation, 0.0));
        assert!(anna.call.set_voice(above_noise(7.0)));
        assert_eq!(both(&mut anna), (VoiceActivation, 7.0));

        // Refused: it says no, and nothing changes, also not later.
        anna.fill();
        assert!(!anna.call.set_voice(above_noise(3.0)));
        assert!(!anna.call.is_self_muted());
        assert_eq!(both(&mut anna), (VoiceActivation, 7.0));
        assert!(anna.call.set_transmit(VoiceActivation));
        assert_eq!(both(&mut anna), (VoiceActivation, 7.0));

        // Refused together: both come when the user speaks again.
        anna.fill();
        assert!(
            !anna
                .call
                .set_transmit_and_voice(PushToTalk, above_noise(5.0))
        );
        assert_eq!(both(&mut anna), (VoiceActivation, 7.0));
        anna.call.set_muted(false);
        assert_eq!(both(&mut anna), (PushToTalk, 5.0));
    }

    #[test]
    fn noise_suppression_changes_or_the_answer_is_no() {
        let mut anna = ByHand::online(Transmit::VoiceActivation);
        let is_on = |anna: &mut ByHand| {
            anna.run(1);
            anna.sending.config().noise_suppression
        };
        assert!(!is_on(&mut anna), "off unless somebody asks for it");
        assert!(anna.call.set_noise_suppression(true));
        assert!(is_on(&mut anna));
        anna.fill();
        assert!(!anna.call.set_noise_suppression(false));
        assert!(!anna.call.is_self_muted());
        anna.run(100);
        assert!(is_on(&mut anna), "not later either");
    }

    /// Two callers at once: whoever comes last also has the later time. The engine goes by the time,
    /// and [`Call::transmit`] by the order.
    #[test]
    fn a_change_has_the_time_of_its_turn() {
        let anna = ByHand::online(Transmit::Continuous);
        anna.fill();
        let later = anna.fake.now() + Duration::from_secs(1);
        let call = &anna.call;
        let turn = call.wishes();
        thread::scope(|scope| {
            scope.spawn(|| call.set_transmit(Transmit::PushToTalk));
            // Now it waits for its turn.
            thread::sleep(Duration::from_millis(100));
            anna.fake.advance(later);
            drop(turn);
        });
        let change = Some((Transmit::PushToTalk, later));
        assert_eq!(call.wishes().1.transmit, change);
    }

    type Act = fn(&Call);

    /// Orders that can be refused. Then the user is muted, and the thread hears nothing of it.
    const REFUSED: [Act; 3] = [
        |call| call.set_muted(true),
        Call::release,
        |call| assert!(!call.set_transmit(Transmit::Continuous)),
    ];

    /// Whatever the thread did not take: the user was muted, so it has to begin anew, and the end of the utterance
    /// before stays here, because what was said while muted can be in it.
    #[test]
    fn a_mute_that_the_thread_missed_leaves_nothing_behind() {
        for refused in REFUSED {
            let mut anna = ByHand::online(Transmit::Continuous);
            anna.watch();
            anna.fill();
            refused(&anna.call);
            assert!(anna.call.is_muted() && anna.call.closed_without_answer());
            assert!(anna.run(105) > 5, "it knows nothing");
            assert_eq!(anna.utterances(), 1);
            assert_eq!(anna.leaving(), 0);

            anna.call.set_muted(false);
            anna.sending.round();
            assert_eq!(anna.leaving(), 0);
            anna.run(100);
            assert!(anna.leaving() > 5);
            assert_eq!(anna.utterances(), 2);
            assert!(!anna.call.is_muted() && !anna.call.closed_without_answer());
        }
    }

    /// The user speaks again while the thread has a packet in hand that is encoded and has no ticket yet. The thread did
    /// not hear of the mute, or it was asked and gave no answer in time. Neither that packet leaves nor the end of its
    /// utterance. After that she is heard.
    #[test]
    fn nothing_from_before_an_unmute_gets_through_in_the_middle_of_a_round() {
        let again: Act = |call| {
            call.set_muted(true);
            assert!(call.closed_without_answer());
            call.set_muted(false);
        };
        let unmute: Act = |call| call.set_muted(false);
        let deaf_too: Act = |call| {
            call.set_muted(true);
            call.set_deafened(true);
            call.set_muted(false);
            assert!(call.is_muted());
            call.set_deafened(false);
        };
        let cases = REFUSED
            .map(|refused| (Some(refused), unmute))
            .into_iter()
            .chain([(None, again), (None, deaf_too)]);
        for (n, (refused, act)) in cases.enumerate() {
            for forgets in [false, true] {
                let mut anna = ByHand::online(Transmit::Continuous);
                anna.sending.voice().by_hand.names_no_permission = forgets;
                if let Some(refused) = refused {
                    anna.fill();
                    refused(&anna.call);
                    anna.run(105);
                }
                anna.watch();
                anna.hand_over_while(act);
                let leaving = anna.leaving();
                // The fault has to be found.
                assert_eq!(leaving > 0, forgets, "case {n}: {leaving}");
                if !forgets {
                    anna.run(100);
                    assert!(anna.leaving() > 5, "case {n}");
                    assert_eq!(anna.utterances(), 2, "case {n}");
                    assert!(!anna.call.is_muted(), "case {n}");
                }
            }
        }
    }

    /// The usual case: the thread runs and answers.
    #[test]
    fn who_unmutes_right_after_a_mute_is_heard() {
        let mut anna = ByHand::online(Transmit::Continuous);
        for _ in 0..5 {
            let call = &anna.call;
            thread::scope(|scope| {
                let user = scope.spawn(|| {
                    call.set_muted(true);
                    call.set_muted(false);
                });
                while !user.is_finished() {
                    step(&anna.fake, &mut anna.microphone, &mut anna.sending);
                }
            });
            anna.watch();
            anna.run(100);
            assert!(anna.leaving() > 5);
            assert!(!anna.call.is_muted());
        }
    }

    #[test]
    fn a_mute_that_was_refused_ends_the_utterance_before_the_next_one() {
        let mut anna = ByHand::online(Transmit::Continuous);
        anna.fill();
        assert!(!anna.call.closed_without_answer());
        anna.call.set_muted(true);
        assert!(anna.call.is_muted() && anna.call.closed_without_answer());
        anna.run(100);
        assert!(anna.call.closed_without_answer(), "until the user speaks");
        let utterances = |anna: &ByHand| anna.call.report().sending.counters.utterances;
        assert_eq!(utterances(&anna), 1);
        anna.call.set_muted(false);
        assert!(anna.run(100) > 5);
        assert_eq!(utterances(&anna), 2);
        assert!(!anna.call.is_muted() && !anna.call.closed_without_answer());
    }
}
