//! The network thread. It owns the [`Session`] and is the only one that calls it.
//!
//! Everything that happens comes in through queues, and whoever fills one wakes the thread with
//! `unpark`. Voice from the encoder goes first in every round.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, channel};
use std::thread::{self, Thread};
use std::time::{Duration, Instant};

use brmble_engine::codec::copies::{MAX_OPENED, without_copy};
use brmble_engine::playout::Level;
use brmble_proto::{
    Changes, Config, Credentials, Event as SessionEvent, Fingerprint, OfflineReason, Output, Route,
    Session, TextId, TextTarget, Time, TransmitMode, VoiceBlocked,
};
use rtrb::Consumer;
use tokio::runtime::Runtime;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::gate::{Gate, Ticket};
use crate::texts::TextSender;
use crate::tls::{Target, TcpEvent, TcpLink};
use crate::udp::UdpLink;
use crate::voice::{Incoming, IncomingSender, OutgoingPacket, Standing, VoicePacket};
use crate::{Clock, ConnectionError, Event, Identity, ServerAddress, Snapshot};

/// Events that may wait for the application.
pub(crate) const EVENTS: usize = 16 * 1024;
/// Most events that one chunk from the server can cause: a frame has at least 6 bytes.
const EVENTS_PER_CHUNK: usize = 4 * 1024;
/// Time before looking again whether the application read its events.
const EVENTS_PAUSE: Duration = Duration::from_millis(50);
/// Most datagrams and chunks in one round, so that voice from the encoder gets its turn.
const DATAGRAMS_PER_ROUND: usize = 64;
const CHUNKS_PER_ROUND: usize = 4;
/// Bytes on their way into the tunnel after which new voice is dropped: at least a second. Speech
/// that waits longer only makes the delay grow.
const MAX_BACKLOG: usize = 16 * 1024;
/// Bytes on their way to the server after which it counts as gone. A server that asks without reading
/// our answers would fill the memory. No message of ours comes close to this.
const MAX_UNSENT: usize = 1024 * 1024;
/// Time for the sockets to close when the client ends, with what is still written then.
const SHUTDOWN: Duration = Duration::from_millis(200);

pub(crate) enum Command {
    Connect,
    Disconnect,
    SetCredentials(Credentials),
    TrustCertificate(Fingerprint),
    SetSelfMute(bool),
    SetSelfDeaf(bool),
    /// Mutes or deafens after the end of an utterance. That did not start a new period, but of all that
    /// waits only the last packet can still leave.
    EndVoice {
        mute: bool,
        deaf: bool,
    },
    SetTransmitMode(TransmitMode),
    SetPushToTalk(bool),
    JoinChannel(u32),
    SendText {
        id: TextId,
        target: TextTarget,
        text: String,
    },
    /// See [`Incoming::Level`].
    SetLevel {
        connection: u32,
        session: u32,
        level: Level,
    },
    Snapshot(SyncSender<Snapshot>),
}

/// The sockets of one connection. Dropping it is what `Output::Close` asks for: its queues go with
/// it, so nothing from the old sockets reaches the session any more.
struct Link {
    tcp: TcpLink,
    /// Opened when TCP is up. Without it voice stays in the tunnel.
    udp: Option<UdpLink>,
}

pub(crate) struct Network {
    pub server: ServerAddress,
    pub identity: Identity,
    pub clock: Clock,
    pub gate: Arc<Gate>,
    pub standing: Arc<Standing>,
    pub commands: Receiver<Command>,
    pub outgoing: Consumer<OutgoingPacket>,
    pub incoming: IncomingSender,
    pub events: mpsc::Sender<Event>,
    pub texts: TextSender,
    pub runtime: Runtime,
}

struct State {
    network: Network,
    thread: Thread,
    session: Session,
    link: Option<Link>,
    /// The connection before, until its socket is closed.
    closing: Option<JoinHandle<()>>,
    /// Counts the connections.
    connection: u32,
    /// Why the connection was lost, for the event about it.
    error: Option<ConnectionError>,
    /// Commands about muting that the session knows of. While this is behind the period of the gate,
    /// one is still waiting and no voice may leave.
    period: u64,
    /// Of the packet that the session sends now.
    ticket: Ticket,
    voice_blocked: Option<VoiceBlocked>,
    /// What the audio side knows about.
    changes: Changes,
    voice_overflow: u64,
    voice_late: u64,
    voice_rejected: u64,
}

enum Round {
    /// Nothing left to do until somebody wakes us, or for this long at most.
    Idle(Option<Duration>),
    Busy,
    Stop,
}

impl Network {
    /// Runs until the [`Client`](crate::Client) is dropped.
    pub fn run(self, config: Config) {
        #[cfg(windows)]
        crate::windows::raise_thread_priority();
        let _end = Silent(self.standing.clone());
        let mut state = State::new(self, config);
        loop {
            match state.round() {
                Round::Busy => {}
                Round::Idle(None) => thread::park(),
                Round::Idle(Some(time)) => thread::park_timeout(time),
                Round::Stop => break,
            }
        }
        state.end();
    }
}

/// Without this thread nobody is heard, also if it ends by a panic. The audio side has to know that, or
/// it would go on, and the talk key with it.
struct Silent(Arc<Standing>);

impl Drop for Silent {
    fn drop(&mut self) {
        self.0.set_open(false);
    }
}

impl State {
    fn new(network: Network, config: Config) -> Self {
        Self {
            network,
            thread: thread::current(),
            session: Session::new(config),
            link: None,
            closing: None,
            connection: 0,
            error: None,
            period: 0,
            ticket: Ticket::default(),
            voice_blocked: Some(VoiceBlocked::Offline),
            changes: Changes::default(),
            voice_overflow: 0,
            voice_late: 0,
            voice_rejected: 0,
        }
    }

    /// Leaves the server and closes the sockets.
    fn end(mut self) {
        self.session.disconnect(self.now());
        self.handle_outputs(None);
        let start = Instant::now();
        let runtime = self.network.runtime;
        // The runtime throws away what still waits for the tunnel, so that goes first. This thread keeps the
        // time itself, in case that the one of the runtime hangs.
        if let Some(closing) = self.closing {
            let (closes, closed) = channel::<()>();
            runtime.spawn(async move {
                let _ = closing.await;
                drop(closes);
            });
            let _ = closed.recv_timeout(SHUTDOWN);
        }
        runtime.shutdown_timeout(SHUTDOWN.saturating_sub(start.elapsed()));
    }

    fn now(&self) -> Time {
        self.network.clock.now()
    }

    fn round(&mut self) -> Round {
        self.send_voice();
        self.network.incoming.settle();
        let mut busy = self.receive_datagrams();
        if self.obey_commands().is_err() {
            return Round::Stop;
        }
        let tcp = self.receive_tcp();
        busy |= tcp == Tcp::More;

        self.session.on_timeout(self.now());
        self.handle_outputs(None);
        self.report_voice_blocked();
        let needed = self.session.needs_copies(self.now());
        self.network.standing.set_copies(needed);
        let route = self.session.statistics().route;
        self.network.standing.set_over_udp(route == Route::Udp);
        if busy {
            return Round::Busy;
        }
        let timeout = self.session.next_timeout();
        let timeout = timeout.map(|time| time.saturating_sub(self.now()));
        Round::Idle(match tcp {
            Tcp::Waits => Some(timeout.unwrap_or(EVENTS_PAUSE).min(EVENTS_PAUSE)),
            _ => timeout,
        })
    }

    fn send_voice(&mut self) {
        let gate = self.network.gate.clone();
        while let Ok(packet) = self.network.outgoing.pop() {
            let pass = gate.pass(packet.ticket);
            let Some(pass) = pass.filter(|_| packet.ticket.period == self.period) else {
                continue;
            };
            self.ticket = packet.ticket;
            let backlog = self.link.as_ref().map_or(0, |link| link.tcp.backlog());
            if backlog > MAX_BACKLOG {
                self.voice_late += 1;
                continue;
            }
            // Nothing gets lost in the tunnel, and what waits there may still be thrown away.
            let in_tunnel = self.session.statistics().route == Route::Tunnel;
            let mut room = [0; MAX_OPENED];
            let opus = if pass.allows_copy() && !in_tunnel {
                Some(packet.opus())
            } else {
                without_copy(packet.opus(), &mut room)
            };
            // In doubt it stays here.
            let Some(opus) = opus else {
                self.voice_rejected += 1;
                continue;
            };
            // Why voice is blocked goes to the application as `Event::VoiceBlocked`.
            let result = self.session.send_voice(
                self.network.clock.now(),
                packet.sequence,
                opus,
                packet.last,
            );
            self.handle_outputs(None);
            match result {
                Ok(()) => {
                    let queued = &self.network.standing.queued;
                    queued.note(Time::ZERO, packet.handed.elapsed());
                    // In the tunnel it still waits, and older ones can wait there too. That side tells it itself.
                    if !in_tunnel && backlog == 0 {
                        gate.has_left(packet.ticket);
                    }
                }
                Err(_) => self.voice_rejected += 1,
            }
        }
    }

    fn receive_datagrams(&mut self) -> bool {
        for _ in 0..DATAGRAMS_PER_ROUND {
            let udp = self.link.as_ref().and_then(|link| link.udp.as_ref());
            let Some((arrival, datagram)) = udp.and_then(UdpLink::try_recv) else {
                return false;
            };
            // The session gets the time of now, because its clock must not run backwards.
            self.session.on_udp(self.now(), &datagram);
            self.handle_outputs(Some((arrival, Route::Udp)));
        }
        true
    }

    fn receive_tcp(&mut self) -> Tcp {
        for _ in 0..CHUNKS_PER_ROUND {
            // If the application does not read its events, the server has to wait. Otherwise it could
            // fill the memory.
            if self.network.events.capacity() < EVENTS_PER_CHUNK {
                return Tcp::Waits;
            }
            let Some(link) = &mut self.link else {
                return Tcp::Nothing;
            };
            let Some(event) = link.tcp.try_recv() else {
                return Tcp::Nothing;
            };
            self.on_tcp_event(event);
        }
        Tcp::More
    }

    fn on_tcp_event(&mut self, event: TcpEvent) {
        match event {
            TcpEvent::Connected {
                certificate,
                local,
                server,
            } => {
                let udp = UdpLink::open(local, server, self.network.clock, self.thread.clone());
                if let Some(link) = &mut self.link {
                    link.udp = udp.ok();
                }
                self.session.on_connected(self.now(), certificate);
                self.handle_outputs(None);
            }
            TcpEvent::OtherCertificate(certificate) => {
                self.session.on_connected(self.now(), certificate);
                self.handle_outputs(None);
                // Still there if the user accepted this certificate in the meantime. This attempt
                // is over all the same.
                if self.link.is_some() {
                    self.lost(ConnectionError::Closed);
                }
            }
            TcpEvent::Data { arrival, bytes } => {
                self.session.on_tcp(self.now(), &bytes);
                self.handle_outputs(Some((arrival, Route::Tunnel)));
            }
            TcpEvent::Lost(error) => self.lost(error),
        }
    }

    fn lost(&mut self, error: ConnectionError) {
        self.error = Some(error);
        self.session.on_connection_lost(self.now());
        self.handle_outputs(None);
        self.error = None;
    }

    fn obey_commands(&mut self) -> Result<(), ClientGone> {
        loop {
            let command = match self.network.commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Empty) => return Ok(()),
                Err(TryRecvError::Disconnected) => {
                    self.send_voice();
                    return Err(ClientGone);
                }
            };
            if matches!(command, Command::Disconnect | Command::EndVoice { .. }) {
                // The encoder can have sent the end of an utterance since this round began.
                self.send_voice();
            }
            let now = self.now();
            match command {
                Command::Connect => self.session.connect(now),
                Command::Disconnect => self.session.disconnect(now),
                Command::SetCredentials(credentials) => self.session.set_credentials(credentials),
                Command::TrustCertificate(certificate) => {
                    self.session.trust_certificate(certificate);
                }
                Command::SetSelfMute(mute) => {
                    self.session.set_self_mute(now, mute);
                    self.period += 1;
                }
                Command::SetSelfDeaf(deaf) => {
                    self.session.set_self_deaf(now, deaf);
                    self.period += 1;
                }
                Command::EndVoice { mute, deaf } => {
                    if mute {
                        self.session.set_self_mute(now, true);
                    }
                    if deaf {
                        self.session.set_self_deaf(now, true);
                    }
                }
                Command::SetTransmitMode(mode) => self.session.set_transmit_mode(mode),
                Command::SetPushToTalk(down) => self.session.set_push_to_talk(down),
                Command::JoinChannel(channel) => self.session.join_channel(now, channel),
                Command::SendText { id, target, text } => {
                    self.session.send_text(now, id, target, &text);
                }
                Command::SetLevel {
                    connection,
                    session,
                    level,
                } => {
                    // For somebody who just left it would wait for the next one with the same id.
                    let here = self.session.users().contains_key(&session);
                    if here && connection == self.connection {
                        // Without room it is lost, and the caller sees the old level.
                        self.network.incoming.give(Incoming::Level {
                            connection,
                            session,
                            level,
                        });
                    }
                }
                Command::Snapshot(answer) => {
                    let _ = answer.try_send(self.snapshot());
                }
            }
            self.handle_outputs(None);
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            own_session: self.session.own_session(),
            users: self.session.users().clone(),
            channels: self.session.channels().clone(),
            voice: self.session.voice_settings(),
            voice_blocked: self.session.voice_blocked(),
            certificate: self.session.certificate(),
            statistics: self.session.statistics(),
            voice_overflow: self.voice_overflow,
            voice_late: self.voice_late,
            voice_rejected: self.voice_rejected,
        }
    }

    /// Does what the session wants. `source` is where and when the bytes arrived that it just got.
    fn handle_outputs(&mut self, source: Option<(Time, Route)>) {
        // `Output::Close` is always followed by the event with the reason, and that says how to close.
        let mut closed = None;
        while let Some(output) = self.session.poll_output() {
            match output {
                Output::Connect => self.connect(),
                Output::Close => closed = self.link.take(),
                Output::Tcp(bytes) => {
                    if let Some(link) = &mut self.link {
                        link.tcp.send(bytes);
                    }
                }
                Output::TunnelVoice(bytes) => {
                    if let Some(link) = &mut self.link {
                        link.tcp.send_voice(bytes, self.ticket);
                    }
                }
                Output::Udp(datagram) => {
                    if let Some(udp) = self.link.as_ref().and_then(|link| link.udp.as_ref()) {
                        udp.send(&datagram);
                    }
                }
                Output::Event(event) => {
                    if let SessionEvent::Offline { reason, .. } = &event
                        && let Some(link) = closed.take()
                    {
                        self.closing = Some(match reason {
                            // The server has removed us already, and nobody hears what still waits.
                            OfflineReason::Kicked { .. }
                            | OfflineReason::Rejected { .. }
                            | OfflineReason::LoggedInElsewhere => link.tcp.abort(),
                            _ => link.tcp.close(),
                        });
                    }
                    self.on_session_event(event, source);
                }
            }
        }
        let stalled = |link: &mut Link| link.tcp.backlog() > MAX_UNSENT;
        if let Some(link) = self.link.take_if(stalled) {
            self.closing = Some(link.tcp.abort());
            self.lost(ConnectionError::Stalled);
        }
    }

    fn connect(&mut self) {
        self.connection = self.connection.wrapping_add(1);
        self.network.standing.set_connection(self.connection);
        let target = Target {
            server: self.network.server.clone(),
            identity: self.network.identity.clone(),
            certificate: self.session.certificate(),
            window: None,
        };
        let tcp = TcpLink::open(
            self.network.runtime.handle(),
            target,
            self.network.clock,
            self.network.gate.clone(),
            self.thread.clone(),
            self.closing.take(),
        );
        self.link = Some(Link { tcp, udp: None });
        self.event(Event::Connecting);
    }

    fn on_session_event(&mut self, event: SessionEvent, source: Option<(Time, Route)>) {
        let event = match event {
            SessionEvent::Voice(voice) => {
                let Some((arrival, route)) = source else {
                    return;
                };
                let packet = VoicePacket::new(&voice, self.connection, route, arrival);
                let packet = packet.map(Incoming::Voice);
                if packet.is_some_and(|packet| !self.network.incoming.give(packet)) {
                    self.voice_overflow += 1;
                }
                return;
            }
            // Somebody who already left again has an event of their own.
            SessionEvent::User(session) => match self.session.users().get(&session) {
                Some(user) => Event::User {
                    session,
                    user: user.clone(),
                },
                None => return,
            },
            SessionEvent::Channel(id) => match self.session.channels().get(&id) {
                Some(channel) => Event::Channel {
                    id,
                    channel: channel.clone(),
                },
                None => return,
            },
            SessionEvent::Offline { reason, retry_at } => {
                self.network.incoming.give(Incoming::Ended);
                Event::Offline {
                    error: match reason {
                        OfflineReason::ConnectionLost => self.error.take(),
                        _ => None,
                    },
                    reason,
                    retry_at,
                }
            }
            SessionEvent::Text(text) => return self.network.texts.give(text),
            SessionEvent::TextMissed => return self.network.texts.miss(),
            SessionEvent::TextSent(id) => Event::TextSent(id),
            SessionEvent::TextNotSent { id, error } => Event::TextNotSent { id, error },
            SessionEvent::Welcome(html) => Event::Welcome(html),
            SessionEvent::CertificatePinned(certificate) => Event::CertificatePinned(certificate),
            SessionEvent::Online { session } => Event::Online { session },
            SessionEvent::Route(route) => Event::Route(route),
            SessionEvent::Copies(news) => Event::Copies(news),
            SessionEvent::BandwidthLimit(limit) => {
                self.network.standing.set_limit(limit);
                Event::BandwidthLimit(limit)
            }
            SessionEvent::UserLeft(session) => {
                self.network.incoming.give(Incoming::Left(session));
                Event::UserLeft(session)
            }
            SessionEvent::ChannelRemoved(channel) => Event::ChannelRemoved(channel),
            SessionEvent::JoinFailed { channel, error } => Event::JoinFailed { channel, error },
            SessionEvent::PermissionDenied {
                kind,
                permission,
                channel,
                reason,
            } => Event::PermissionDenied {
                kind,
                permission,
                channel,
                reason,
            },
        };
        self.event(event);
    }

    /// One look stands for many messages, so it also tells what is over again by now.
    fn report_voice_blocked(&mut self) {
        let changes = self.session.changes();
        let before = std::mem::replace(&mut self.changes, changes);
        // First, so that nobody can speak in a channel that the audio side does not know.
        if changes.channel != before.channel {
            self.network.standing.set_channel(changes.channel);
        }
        let blocked = self.session.voice_blocked();
        if blocked != self.voice_blocked {
            self.voice_blocked = blocked;
            self.network.standing.set_open(blocked.is_none());
            self.event(Event::VoiceBlocked(blocked));
        } else if changes.voice != before.voice {
            self.network.standing.interrupt();
        }
    }

    fn event(&mut self, event: Event) {
        // `receive_tcp` keeps room, and nothing else causes many events. If the application stopped
        // listening, nobody misses them.
        let _ = self.network.events.try_send(event);
    }
}

#[derive(PartialEq)]
enum Tcp {
    Nothing,
    More,
    /// There may be more, but the application first has to read its events.
    Waits,
}

struct ClientGone;

/// The network thread by hand, to choose the moment between two steps.
#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;

    use brmble_engine::codec::MAX_PACKET_BYTES;
    use brmble_engine::codec::copies::Copier;
    use brmble_proto::VoiceSettings;
    use brmble_proto::control::ControlMessage;
    use brmble_proto::control::messages::{ChannelState, UserRemove, UserState};
    use brmble_testkit::fake_server::{FakeServer, LOBBY, Seen, TEAM};

    use super::*;
    use crate::texts::text_queue;
    use crate::tls::LAST_WORDS;
    use crate::voice::{VoiceReceiver, VoiceSender, incoming_queue, outgoing_queue};

    pub(crate) struct ByHand {
        state: State,
        /// Channels that the server made to show how far it is.
        marks: u32,
        commands: Sender<Command>,
        voice: VoiceSender,
        events: mpsc::Receiver<Event>,
        _receiver: VoiceReceiver,
    }

    impl ByHand {
        /// Logged in, with voice over UDP.
        fn online(fake: &FakeServer) -> Self {
            Self::online_as(fake, Arc::default())
        }

        /// Logged in, with voice in the tunnel. Its only thread stands still until the sender is dropped, so
        /// what is said now waits there.
        fn behind_in_the_tunnel(fake: &FakeServer) -> (Self, Sender<()>) {
            fake.block_udp(true);
            let anna = Self::by(fake, Arc::default(), Route::Tunnel);
            let (hold, held) = channel();
            let (stands, still) = channel();
            anna.state.network.runtime.spawn(async move {
                stands.send(()).unwrap();
                let _ = held.recv();
            });
            still.recv().unwrap();
            (anna, hold)
        }

        /// The audio side already has `standing`.
        pub fn online_as(fake: &FakeServer, standing: Arc<Standing>) -> Self {
            Self::by(fake, standing, Route::Udp)
        }

        fn by(fake: &FakeServer, standing: Arc<Standing>, wanted: Route) -> Self {
            let gate = Arc::new(Gate::default());
            let (commands, received_commands) = channel();
            let (outgoing, to_network) = outgoing_queue();
            let (incoming, receiver) = incoming_queue();
            let (event_sender, events) = mpsc::channel(EVENTS);
            let network = Network {
                gate: gate.clone(),
                ..network(
                    fake,
                    standing.clone(),
                    received_commands,
                    to_network,
                    incoming,
                    event_sender,
                )
            };
            let mut state = State::new(network, config());
            commands.send(Command::Connect).unwrap();
            wait_until(|| {
                state.round();
                let route = state.session.statistics().route;
                state.session.voice_blocked().is_none() && route == wanted
            });
            Self {
                state,
                marks: 1000,
                commands,
                voice: VoiceSender::new(outgoing, thread::current(), gate, standing),
                events,
                _receiver: receiver,
            }
        }

        /// The server changes the user, and all of it is here before this thread looks.
        pub fn server_says(&mut self, fake: &FakeServer, changes: &[Change]) {
            let own = self.state.session.own_session().unwrap();
            let mut messages: Vec<ControlMessage> = Vec::new();
            for change in changes {
                let mut user = UserState {
                    session: Some(own),
                    ..Default::default()
                };
                change(&mut user);
                messages.push(user.into());
            }
            self.marks += 1;
            let mark = ChannelState {
                channel_id: Some(self.marks),
                parent: Some(0),
                name: Some("mark".into()),
                ..Default::default()
            };
            messages.push(mark.into());
            fake.tell(own, messages);
            thread::sleep(Duration::from_millis(50));
            wait_until(|| {
                self.state.round();
                self.state.session.channels().contains_key(&self.marks)
            });
        }

        fn say(&mut self, sequence: u64) {
            self.voice.send(sequence, b"opus", false).unwrap();
        }
    }

    fn network(
        fake: &FakeServer,
        standing: Arc<Standing>,
        commands: Receiver<Command>,
        outgoing: Consumer<OutgoingPacket>,
        incoming: IncomingSender,
        events: mpsc::Sender<Event>,
    ) -> Network {
        Network {
            server: ServerAddress {
                host: fake.address().ip().to_string(),
                port: fake.address().port(),
            },
            identity: Identity::create().unwrap(),
            clock: Clock::start(),
            gate: Arc::default(),
            standing,
            commands,
            outgoing,
            incoming,
            events,
            texts: text_queue().0,
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()
                .unwrap(),
        }
    }

    fn config() -> Config {
        Config {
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
        }
    }

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !ready() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The number and the content of each packet.
    fn voice(fake: &FakeServer) -> Vec<(u64, Vec<u8>)> {
        let seen = fake.seen().into_iter();
        seen.filter_map(|(_, seen)| match seen {
            Seen::Voice { sequence, opus, .. } => Some((sequence, opus)),
            _ => None,
        })
        .collect()
    }

    fn heard(fake: &FakeServer) -> Vec<u64> {
        voice(fake)
            .into_iter()
            .map(|(sequence, _)| sequence)
            .collect()
    }

    pub(crate) type Change = fn(&mut UserState);
    pub(crate) const MUTE: Change = |user| user.mute = Some(true);
    pub(crate) const UNMUTE: Change = |user| user.mute = Some(false);
    pub(crate) const TO_TEAM: Change = |user| user.channel_id = Some(TEAM);
    pub(crate) const TO_LOBBY: Change = |user| user.channel_id = Some(LOBBY);

    #[test]
    fn the_audio_side_hears_of_what_is_over_already() {
        let fake = FakeServer::start("").unwrap();
        let mut anna = ByHand::online(&fake);
        anna.server_says(&fake, &[TO_LOBBY]);
        let standing = anna.state.network.standing.clone();
        let rang = Arc::new(AtomicBool::new(false));
        let bell = rang.clone();
        standing
            .bell
            .hang(Arc::new(move || bell.store(true, Ordering::SeqCst)));
        let mut before = (standing.turns(), standing.channel());
        assert_eq!(before.0 % 2, 1);
        let cases: [(&[Change], bool, bool); 6] = [
            (&[], false, false),
            (&[|_| {}, UNMUTE, TO_LOBBY], false, false),
            (&[MUTE, UNMUTE], true, false),
            (&[TO_TEAM, TO_LOBBY], false, true),
            (&[TO_TEAM], false, true),
            (&[TO_LOBBY, MUTE, TO_TEAM, UNMUTE], true, true),
        ];
        for (number, (changes, turns, channel)) in cases.into_iter().enumerate() {
            rang.store(false, Ordering::SeqCst);
            anna.server_says(&fake, changes);
            let now = (standing.turns(), standing.channel());
            assert_eq!(now.0 % 2, 1, "{number}");
            let changed = (now.0 != before.0, now.1 != before.1);
            assert_eq!(changed, (turns, channel), "{number}");
            assert_eq!(rang.load(Ordering::SeqCst), turns || channel, "{number}");
            before = now;
        }
        anna.server_says(&fake, &[UNMUTE, MUTE]);
        assert_eq!(standing.turns() % 2, 0);
    }

    /// The thread ends at the worst moment: just after it said that voice is possible.
    #[test]
    fn nobody_is_heard_after_a_panic() {
        let fake = FakeServer::start("").unwrap();
        let standing = Arc::new(Standing::default());
        let known = Arc::downgrade(&standing);
        let bell = move || assert_eq!(known.upgrade().unwrap().turns() % 2, 0, "on purpose");
        standing.bell.hang(Arc::new(bell));
        let (commands, received) = channel();
        let (_outgoing, to_network) = outgoing_queue();
        let (incoming, _receiver) = incoming_queue();
        let (events, _events) = mpsc::channel(EVENTS);
        let network = network(
            &fake,
            standing.clone(),
            received,
            to_network,
            incoming,
            events,
        );
        commands.send(Command::Connect).unwrap();
        let ended = thread::spawn(move || network.run(config())).join();
        assert!(ended.is_err());
        assert_eq!(standing.turns(), 2, "possible, and not any more");
    }

    /// The user stops talking and leaves, just after this round sent the voice that was there.
    #[test]
    fn voice_from_before_the_end_still_leaves() {
        for stop in [false, true] {
            let fake = FakeServer::start("").unwrap();
            let mut anna = ByHand::online(&fake);
            // The server must not see the end of the connection before the datagram.
            fake.delay_tcp(Duration::from_millis(200));
            anna.say(1);
            if stop {
                drop(anna.commands);
            } else {
                anna.commands.send(Command::Disconnect).unwrap();
            }
            assert_eq!(anna.state.obey_commands().is_err(), stop);
            let now = anna.state.now();
            anna.state.session.disconnect(now);
            anna.state.handle_outputs(None);
            wait_until(|| heard(&fake) == [1]);
        }
    }

    /// What waits in the tunnel leaves before the connection ends, but only what may still leave.
    #[test]
    fn voice_that_waits_in_the_tunnel_leaves_before_the_end() {
        type Case<'a> = (fn(&Gate), &'a [u64]);
        let cases: [Case<'_>; 3] = [
            (|_| {}, &[1, 2, 3]),
            // A mute just before the end.
            (Gate::keep_last, &[3]),
            // The same, but the encoder did not answer.
            (Gate::start_period, &[]),
        ];
        for (silence, left) in cases {
            hears(left, || {
                let fake = FakeServer::start("").unwrap();
                let (mut anna, hold) = ByHand::behind_in_the_tunnel(&fake);
                anna.say(1);
                anna.say(2);
                anna.voice.send(3, b"opus", true).unwrap();
                anna.state.send_voice();
                silence(&anna.state.network.gate);
                let start = Instant::now();
                anna.commands.send(Command::Disconnect).unwrap();
                anna.state.obey_commands().ok().unwrap();
                drop(hold);
                wait_until(|| fake.count(|seen| matches!(seen, Seen::Left(_))) == 1);
                (start.elapsed(), heard(&fake))
            });
        }
    }

    /// The volume of our voice depends on this, see [`Gate::has_left`].
    #[test]
    fn only_what_the_system_took_counts_as_left() {
        let fake = FakeServer::start("").unwrap();
        let mut anna = ByHand::online(&fake);
        let gate = anna.state.network.gate.clone();
        anna.say(1);
        assert_eq!(gate.left_and_made(), (0, 1));
        anna.state.send_voice();
        assert_eq!(gate.left_and_made(), (1, 1));
        // It waited while the user muted, and after that the session refuses voice.
        anna.say(2);
        gate.start_period();
        anna.state.send_voice();
        assert_eq!(gate.left_and_made(), (1, 2));

        type Case<'a> = (fn(&Gate), u64);
        let cases: [Case<'_>; 3] = [(|_| {}, 3), (Gate::keep_last, 3), (Gate::start_period, 0)];
        for (silence, left) in cases {
            let fake = FakeServer::start("").unwrap();
            let (mut anna, hold) = ByHand::behind_in_the_tunnel(&fake);
            let gate = anna.state.network.gate.clone();
            (1..4).for_each(|number| anna.say(number));
            anna.state.send_voice();
            // All of it waits in the tunnel.
            assert_eq!(gate.left_and_made(), (0, 3));
            silence(&gate);
            drop(hold);
            wait_until(|| anna.state.link.as_ref().unwrap().tcp.backlog() == 0);
            assert_eq!(gate.left_and_made(), (left, 3));
        }
    }

    /// Demands that the server hears `left` when `close` ends the connection. If that took all of the time
    /// for the last words, this computer was late, and it tries again: some of the end may be missing then.
    /// But being late is no excuse for anything that may not leave.
    fn hears(left: &[u64], mut close: impl FnMut() -> (Duration, Vec<u64>)) {
        for _ in 0..20 {
            let (took, heard) = close();
            assert!(left.starts_with(&heard), "{heard:?} instead of {left:?}");
            if took < LAST_WORDS {
                assert_eq!(heard, left);
                return;
            }
            println!("too late for the end, {took:?}: {heard:?}");
        }
        panic!("it always takes all of the time");
    }

    #[test]
    fn what_waits_in_the_tunnel_stays_here_after_a_kick() {
        let fake = FakeServer::start("").unwrap();
        let (mut anna, hold) = ByHand::behind_in_the_tunnel(&fake);
        anna.say(1);
        anna.state.send_voice();
        let kick = ControlMessage::from(UserRemove {
            session: fake.session_of("anna").unwrap(),
            ..Default::default()
        });
        anna.state.on_tcp_event(TcpEvent::Data {
            arrival: anna.state.now(),
            bytes: kick.to_frame(),
        });
        drop(hold);
        wait_until(|| fake.count(|seen| matches!(seen, Seen::Left(_))) == 1);
        assert!(heard(&fake).is_empty());
    }

    /// The server kicks us and closes while this computer is late. Then we have something to say.
    #[test]
    fn a_kick_is_read_before_anything_is_written() {
        let fake = FakeServer::start("").unwrap();
        let (mut anna, hold) = ByHand::behind_in_the_tunnel(&fake);
        fake.kick(fake.session_of("anna").unwrap(), "bye");
        wait_until(|| fake.count(|seen| matches!(seen, Seen::Left(_))) == 1);
        anna.say(1);
        anna.state.send_voice();
        drop(hold);
        wait_until(|| {
            anna.state.receive_tcp();
            anna.state.link.is_none()
        });
        let mut events = std::iter::from_fn(|| anna.events.try_recv().ok());
        let reason = events.find_map(|event| match event {
            Event::Offline { reason, .. } => Some(reason),
            _ => None,
        });
        let kicked = OfflineReason::Kicked {
            by: None,
            reason: "bye".into(),
            banned: false,
        };
        assert_eq!(reason, Some(kicked));
    }

    /// The session looks at the time too when something comes in. It is not the server that ends it then.
    #[test]
    fn what_waits_in_the_tunnel_leaves_after_a_time_out() {
        hears(&[1], || {
            let fake = FakeServer::start("").unwrap();
            let (mut anna, hold) = ByHand::behind_in_the_tunnel(&fake);
            anna.say(1);
            anna.state.send_voice();
            let start = Instant::now();
            // The answer to the ping of the login can be here already, so the session asks again, as it does
            // every 5 s. Nothing comes in while `hold` is there, so that ping stays without an answer.
            let asked = anna.state.now() + Duration::from_secs(5);
            anna.state.session.on_timeout(asked);
            let late = asked + Duration::from_secs(120);
            anna.state.session.on_tcp(late, &[]);
            anna.state.handle_outputs(Some((late, Route::Tunnel)));
            assert!(anna.state.link.is_none());
            drop(hold);
            wait_until(|| fake.count(|seen| matches!(seen, Seen::Left(_))) == 1);
            (start.elapsed(), heard(&fake))
        });
    }

    /// Sets it when it is dropped, also if a test fails.
    struct Ends<'a>(&'a AtomicBool);

    impl Drop for Ends<'_> {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }

    /// The server always has something to say and reads late. If we closed the socket at once, the system
    /// would answer with a reset, and the server would lose what it did not read yet. That is so for what
    /// still waits here, and for what was written just before.
    #[test]
    fn what_is_said_last_arrives_while_the_server_goes_on_sending() {
        let close = |waits: bool| {
            let fake = FakeServer::start("").unwrap();
            let (mut anna, hold) = ByHand::behind_in_the_tunnel(&fake);
            let me = fake.session_of("anna").unwrap();
            fake.delay_tcp(Duration::from_millis(20));
            let ends = AtomicBool::new(false);
            let took = thread::scope(|scope| {
                let _ends = Ends(&ends);
                scope.spawn(|| {
                    while !ends.load(Ordering::SeqCst) {
                        fake.repeat_user(me, 20);
                        thread::sleep(Duration::from_millis(1));
                    }
                });
                anna.say(1);
                anna.say(2);
                anna.voice.send(3, b"opus", true).unwrap();
                anna.state.send_voice();
                let mut hold = Some(hold);
                if !waits {
                    hold = None;
                    wait_until(|| anna.state.link.as_ref().unwrap().tcp.backlog() == 0);
                }
                let start = Instant::now();
                anna.commands.send(Command::Disconnect).unwrap();
                anna.state.obey_commands().ok().unwrap();
                drop(hold);
                wait_until(|| fake.count(|seen| matches!(seen, Seen::Left(_))) == 1);
                start.elapsed()
            });
            (took, heard(&fake))
        };
        for waits in [true, false].repeat(3) {
            println!("still waits: {waits}");
            hears(&[1, 2, 3], || close(waits));
        }
    }

    /// The runtime throws away what is not done yet, so the sockets get some time for that first.
    #[test]
    fn the_end_waits_for_the_sockets_but_not_without_end() {
        for (takes, in_time) in [(SHUTDOWN / 20, true), (SHUTDOWN * 100, false)] {
            let fake = FakeServer::start("").unwrap();
            let mut anna = ByHand::online(&fake);
            anna.commands.send(Command::Disconnect).unwrap();
            anna.state.obey_commands().ok().unwrap();
            let closed = Arc::new(AtomicBool::new(false));
            let closes = closed.clone();
            let closing = anna.state.network.runtime.spawn(async move {
                tokio::time::sleep(takes).await;
                closes.store(true, Ordering::SeqCst);
            });
            anna.state.closing = Some(closing);
            let start = Instant::now();
            anna.state.end();
            assert_eq!(closed.load(Ordering::SeqCst), in_time);
            assert!(start.elapsed() < SHUTDOWN * 20, "{:?}", start.elapsed());
        }
        let fake = FakeServer::start("").unwrap();
        let (mut anna, _hold) = ByHand::behind_in_the_tunnel(&fake);
        anna.say(1);
        anna.state.send_voice();
        let start = Instant::now();
        anna.state.end();
        assert!(start.elapsed() < SHUTDOWN * 20, "{:?}", start.elapsed());
    }

    /// The calls of the user, seen from here: the gate first, and the command some time later.
    #[test]
    fn muting_counts_before_the_command_is_read() {
        let fake = FakeServer::start("").unwrap();
        let mut anna = ByHand::online(&fake);
        let gate = anna.state.network.gate.clone();
        let mute = |mute| {
            gate.start_period();
            Command::SetSelfMute(mute)
        };

        anna.say(1);
        anna.state.send_voice();
        anna.say(2); // still waits when the user mutes
        let on = mute(true);
        anna.say(3); // spoken after that
        anna.state.send_voice();
        anna.commands.send(on).unwrap();
        anna.say(4);
        anna.state.obey_commands().ok().unwrap();
        let off = mute(false);
        anna.say(5); // the session does not know yet
        anna.state.send_voice();
        anna.commands.send(off).unwrap();
        anna.state.obey_commands().ok().unwrap();
        anna.say(6);
        anna.state.send_voice();

        wait_until(|| heard(&fake).last() == Some(&6));
        assert_eq!(heard(&fake), [1, 6]);
    }

    /// A packet that did not leave has no time until it left.
    #[test]
    fn what_the_session_rejects_is_counted_apart() {
        let fake = FakeServer::start("").unwrap();
        let mut anna = ByHand::online(&fake);
        let counts = |state: &State| {
            let left = state.network.standing.queued.read().count;
            (left, state.voice_rejected)
        };
        anna.say(1);
        anna.state.send_voice();
        assert_eq!(counts(&anna.state), (1, 0));
        // As if the server muted: only the session knows.
        let now = anna.state.now();
        anna.state.session.set_self_mute(now, true);
        anna.say(2);
        anna.say(3);
        anna.state.send_voice();
        assert_eq!(counts(&anna.state), (1, 2));
    }

    /// Three packets of a word that ended by itself, so the last one has a copy of the first. Before they leave the user
    /// mutes, and then only the last one may. Nothing in the tunnel has a copy, also if the packet was made before.
    #[test]
    fn a_copy_of_what_may_not_leave_stays_here() {
        // 10 ms, one frame each. They are as long as each other, so only the content says which one left.
        let [one, two, three] = [1, 2, 3].map(|n| [0xf0, n, n, n]);
        let mut copier = Copier::default();
        copier.keep(1, &one);
        let mut room = [0; MAX_PACKET_BYTES];
        let with_copy = copier.attach(3, &three, &mut room).unwrap();
        type Case<'a> = (Route, bool, &'a [(u64, &'a [u8])]);
        let cases: [Case<'_>; 4] = [
            (Route::Udp, false, &[(1, &one), (2, &two), (3, with_copy)]),
            (Route::Udp, true, &[(3, &three)]),
            (Route::Tunnel, false, &[(1, &one), (2, &two), (3, &three)]),
            (Route::Tunnel, true, &[(3, &three)]),
        ];
        for (route, mutes, left) in cases {
            let fake = FakeServer::start("").unwrap();
            fake.block_udp(route == Route::Tunnel);
            let mut anna = ByHand::by(&fake, Arc::default(), route);
            let standing = &anna.state.network.standing;
            assert_eq!(standing.is_over_udp(), route == Route::Udp);
            anna.voice.send(1, &one, false).unwrap();
            anna.voice.send(2, &two, false).unwrap();
            anna.voice.send(3, with_copy, true).unwrap();
            if mutes {
                anna.state.network.gate.keep_last();
            }
            anna.state.round();
            wait_until(|| heard(&fake).last() == Some(&3));
            let left = left.iter().map(|(n, opus)| (*n, opus.to_vec()));
            let left: Vec<_> = left.collect();
            assert_eq!(voice(&fake), left, "{route:?}, mutes: {mutes}");
        }
    }

    /// Something is where a copy would be, and nobody can say what.
    #[test]
    fn a_packet_that_cannot_be_taken_apart_stays_here() {
        let fake = FakeServer::start("").unwrap();
        fake.block_udp(true);
        let mut anna = ByHand::by(&fake, Arc::default(), Route::Tunnel);
        let alone = [0xf0, 1, 2, 3];
        // One frame with padding, and what is in there is not the mark of a copy.
        let doubtful = [0xf3, 0x41, 2, 1, 2, 3, 9, 9];
        anna.voice.send(1, &alone, false).unwrap();
        anna.voice.send(2, &doubtful, false).unwrap();
        anna.voice.send(3, &alone, true).unwrap();
        anna.state.round();
        wait_until(|| heard(&fake).last() == Some(&3));
        assert_eq!(heard(&fake), [1, 3]);
        assert_eq!(anna.state.voice_rejected, 1);
    }

    /// This thread stood still while the user spoke, muted and spoke again.
    #[test]
    fn only_the_last_packet_leaves_after_a_clean_end() {
        for deaf in [false, true] {
            let fake = FakeServer::start("").unwrap();
            let mut anna = ByHand::online(&fake);
            for sequence in 1..=9 {
                anna.say(sequence);
            }
            anna.voice.send(10, b"opus", true).unwrap();
            anna.state.network.gate.keep_last();
            let mute = !deaf;
            anna.commands
                .send(Command::EndVoice { mute, deaf })
                .unwrap();
            // The voice goes first in every round, before anybody reads the command.
            anna.state.round();
            anna.state.network.gate.start_period();
            let on = match deaf {
                false => Command::SetSelfMute(false),
                true => Command::SetSelfDeaf(false),
            };
            anna.commands.send(on).unwrap();
            anna.state.round();
            anna.say(20);
            anna.state.round();
            wait_until(|| heard(&fake).last() == Some(&20));
            assert_eq!(heard(&fake), [10, 20]);
        }
    }
}
