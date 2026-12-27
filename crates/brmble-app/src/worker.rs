//! The worker: it turns intents into calls of the client, and what the client says into a model.
//!
//! It never waits for a file, a name lookup or a thread that ends. All of that happens elsewhere, so
//! a mute is never behind it.

use std::collections::BTreeMap;
use std::io;
use std::mem;
use std::net::IpAddr;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brmble_client::storage::{Protector, Secret};
use brmble_client::{
    Channel, Client, ClientConfig, Clock, DenyType, Event, Events, Fingerprint, JoinError,
    OfflineReason, ROOT_CHANNEL, Route, ServerAddress, Started, Time, TransmitMode, User,
    VoiceBlocked, VoiceReceiver, VoiceSender, VoiceSettings,
};
use futures::channel::mpsc::Receiver;

use crate::files::{Access, Done, Files, Job, Kept, Opened, Place};
use crate::link::{Back, Closed, Front, Intent, Password, link};
use crate::model::{Login, Model, Stage, Talk, Voice};
use crate::notice::Notice;
use crate::words::{self, Offline};

/// How long a round waits for an intent while something goes on.
const BUSY: Duration = Duration::from_millis(20);
/// And otherwise. It is still a sign of life in time.
const IDLE: Duration = Duration::from_millis(250);
/// Reading events ends after this, so that a login with thousands of people delays no intent.
const READING: Duration = Duration::from_millis(5);
/// Every connection starts in the tunnel, so only a longer time is worth a message.
const TUNNEL: Duration = Duration::from_secs(10);
/// A server can send names of megabytes. Nobody can read more than this.
const LONGEST_NAME: usize = 1000;
/// `ChanACL::Enter` of Mumble.
const ENTER: u32 = 4;
/// How long the program waits at its end for the connection and the files.
const FAREWELL: Duration = Duration::from_secs(10);

pub struct Options {
    pub place: Place,
    pub protector: Arc<dyn Protector>,
    /// Refuses every server that is not on this computer.
    pub only_here: bool,
}

/// The thread of the worker. Its side of the window has to be gone before [`finish`](Self::finish).
pub struct Worker(JoinHandle<()>);

impl Worker {
    /// Waits until the connection is closed and everything is saved, but not without end.
    pub fn finish(self) {
        let end = Instant::now() + FAREWELL;
        while !self.0.is_finished() && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
        }
    }
}

pub fn start(options: Options) -> io::Result<(Front, Receiver<()>, Worker)> {
    let files = Files::start(options.place, options.protector)?;
    let state = State::new(files, options.only_here);
    let (front, back, changes) = link(state.model.clone(), Instant::now());
    let thread = thread::Builder::new().name("brmble-app".into());
    let thread = thread.spawn(move || state.run(back))?;
    Ok((front, changes, Worker(thread)))
}

struct State {
    model: Model,
    kept: Kept,
    files: Files,
    only_here: bool,
    /// Goes up with every wish about the connection. An answer to an older one is void.
    attempt: u64,
    /// Where we want to be connected, or were.
    login: Option<Login>,
    /// Saved once the server accepted it.
    typed: Option<Secret>,
    call: Option<Call>,
    /// What the client was told, and it did it before that call returned.
    muted: bool,
    deafened: bool,
    /// Clients that end. That waits for their threads.
    leaving: Vec<JoinHandle<()>>,
}

/// A client and what we know about its connection.
struct Call {
    client: Client,
    events: Events,
    /// Nobody speaks or listens yet. Without them the client would see closed queues.
    _voice: (VoiceSender, VoiceReceiver),
    line: Line,
}

/// The connection as the events tell it.
struct Line {
    was_online: bool,
    retry_at: Option<Time>,
    blocked: Option<VoiceBlocked>,
    /// Since when voice goes through the tunnel.
    tunnel: Option<Instant>,
    /// The last event was a refusal that is on the screen already.
    refused: bool,
    /// People and channels of a login that goes on. Until it is done the window keeps the old ones.
    users: BTreeMap<u32, User>,
    channels: BTreeMap<u32, Channel>,
}

impl Line {
    fn new() -> Self {
        Self {
            was_online: false,
            retry_at: None,
            // No event says so before the first connection.
            blocked: Some(VoiceBlocked::Offline),
            tunnel: None,
            refused: false,
            users: BTreeMap::new(),
            channels: BTreeMap::new(),
        }
    }
}

/// What an event asks for besides a change of the model.
#[derive(Debug, PartialEq)]
enum Follow {
    Pin(Fingerprint),
    Arrived,
    /// The client is of no use any more.
    Drop,
}

impl State {
    fn new(files: Files, only_here: bool) -> Self {
        Self {
            model: Model {
                stage: Stage::Starting,
                ..Model::default()
            },
            kept: Kept::default(),
            files,
            only_here,
            attempt: 0,
            login: None,
            typed: None,
            call: None,
            muted: false,
            deafened: false,
            leaving: Vec::new(),
        }
    }

    fn run(mut self, mut back: Back) {
        let mut handled = 0;
        loop {
            let at = Instant::now();
            let more = self.pass(at);
            back.publish(&self.model, handled, at);
            let limit = match (more, self.call.is_some() || self.files.is_busy()) {
                (true, _) => Duration::ZERO,
                (false, true) => BUSY,
                (false, false) => IDLE,
            };
            match back.wait(limit) {
                Ok(None) => {}
                Ok(Some((number, intent))) => {
                    self.handle(intent);
                    handled = number;
                }
                Err(Closed) => break,
            }
        }
        if let Some(call) = &self.call {
            call.client.set_self_mute(true);
            call.client.disconnect();
        }
        self.hang_up();
        self.files.finish();
        for thread in self.leaving {
            let _ = thread.join();
        }
    }

    /// Takes what came in. `true` means that there is more.
    fn pass(&mut self, now: Instant) -> bool {
        self.leaving.retain(|thread| !thread.is_finished());
        while let Some(done) = self.files.answer() {
            self.on_done(done);
        }
        let more = self.read_events(now);
        self.show(now);
        more
    }

    fn read_events(&mut self, now: Instant) -> bool {
        while let Some(call) = &mut self.call {
            let Some(event) = call.events.try_recv() else {
                return false;
            };
            let place = self.login.as_ref().map(|login| &login.server);
            match apply(&mut self.model, &mut call.line, place, event, now) {
                Some(Follow::Pin(certificate)) => self.pin(certificate),
                Some(Follow::Arrived) => self.arrived(),
                Some(Follow::Drop) => self.hang_up(),
                None => {}
            }
            if now.elapsed() > READING {
                return true;
            }
        }
        false
    }

    /// The things that change without an event.
    fn show(&mut self, now: Instant) {
        let Some(call) = &self.call else {
            self.model.voice = None;
            return;
        };
        let line = &call.line;
        if let Stage::Reconnecting(_, seconds) = &mut self.model.stage {
            *seconds = line
                .retry_at
                .map_or(0, |time| seconds_until(time, &call.client.clock()));
        }
        let online = self.model.stage == Stage::Online;
        let tunnel = online
            && line
                .tunnel
                .is_some_and(|since| now.saturating_duration_since(since) >= TUNNEL);
        if tunnel {
            tell(&mut self.model, Notice::Tunnel);
        } else {
            forget(&mut self.model, "tunnel");
        }
        let connected = online || matches!(self.model.stage, Stage::Reconnecting(..));
        // There is no engine yet, so nothing can leave.
        self.model.voice = connected.then(|| Voice {
            silent: true,
            muted: self.muted,
            deafened: self.deafened,
            blocked: line.blocked,
            ..Voice::default()
        });
    }

    fn on_done(&mut self, done: Done) {
        match done {
            Done::Started {
                kept,
                question,
                problem,
            } => {
                self.take(kept);
                if self.model.stage == Stage::Starting {
                    self.model.stage = if question {
                        Stage::OldAccount(None)
                    } else {
                        Stage::Connect
                    };
                }
                self.complain(problem);
            }
            Done::Opened { attempt, access } if attempt == self.attempt => match access {
                Ok(Opened::Ready(access)) => self.dial(*access),
                Ok(Opened::Which(accounts)) => {
                    if let Some(login) = &self.login {
                        let server = login.server.clone();
                        self.model.stage = Stage::Account { server, accounts };
                    }
                }
                Err(problem) => self.give_up(problem),
            },
            Done::Pinned {
                attempt,
                presented,
                trusted,
            } if attempt == self.attempt => match trusted {
                Ok(trusted) if trusted == presented => {}
                // This server is not the one that somebody trusted a moment ago.
                Ok(_) => self.give_up(
                    "Another window of Brmble knows this server with another certificate, so the \
                     connection was closed"
                        .into(),
                ),
                Err(problem) => self.complain(Some(problem)),
            },
            Done::Trusted {
                attempt,
                certificate,
                saved,
            } if attempt == self.attempt => {
                self.complain(saved.err());
                if let Some(call) = &self.call {
                    call.client.trust_certificate(certificate);
                    call.client.connect();
                }
            }
            Done::Opened { .. } | Done::Pinned { .. } | Done::Trusted { .. } => {}
            Done::Saved(saved) => self.complain(saved.err()),
            Done::TakenOver(Ok((kept, missing))) => {
                self.take(kept);
                self.model.stage = Stage::Connect;
                self.complain(missing);
            }
            Done::TakenOver(Err(problem)) => {
                self.model.stage = Stage::OldAccount(Some(problem));
            }
            Done::Stopped => {
                let problem = "Nothing can be saved or read any more. Start the program again";
                if self.call.is_none() {
                    self.give_up(problem.into());
                } else {
                    self.complain(Some(problem.into()));
                }
            }
        }
    }

    fn take(&mut self, kept: Kept) {
        self.kept = kept;
        self.model.recent = self.kept.logins();
        self.show_talk();
    }

    fn show_talk(&mut self) {
        self.model.settings.talk = if self.kept.push_to_talk {
            Talk::Key(self.kept.key.clone())
        } else {
            Talk::Voice
        };
    }

    fn complain(&mut self, problem: Option<String>) {
        if let Some(problem) = problem {
            tell(&mut self.model, Notice::Storage(problem));
        }
    }

    /// Back to the first page because of something on this side.
    fn give_up(&mut self, problem: String) {
        self.leave(Stage::Connect);
        self.complain(Some(problem));
    }

    /// Ends the connection and everything that is still on its way.
    fn leave(&mut self, stage: Stage) {
        self.attempt += 1;
        self.typed = None;
        self.hang_up();
        clear(&mut self.model, stage);
    }

    /// The rest happens on another thread, because it waits for the threads of the client.
    fn hang_up(&mut self) {
        let Some(call) = self.call.take() else {
            return;
        };
        call.client.disconnect();
        let thread = thread::Builder::new().name("brmble-leave".into());
        // Without a thread the call ends right here, and that takes a moment.
        self.leaving.extend(thread.spawn(move || drop(call)));
    }

    /// `account` is what the user answered about this server.
    fn open(&mut self, login: Login, typed: Option<Secret>, account: Option<String>) {
        self.leave(Stage::Connecting(login.server.clone()));
        if self.only_here && !is_here(&login.server) {
            return self.give_up("This version connects to this computer only".into());
        }
        self.files.send(Job::Open {
            attempt: self.attempt,
            login: login.clone(),
            account,
            typed: typed.clone(),
        });
        self.login = Some(login);
        self.typed = typed;
    }

    /// Everything that a connection needs is there.
    fn dial(&mut self, access: Access) {
        let Some(login) = &self.login else {
            return;
        };
        let config = ClientConfig {
            server: login.server.clone(),
            identity: access.identity,
            credentials: access.credentials,
            certificate: access.certificate,
            release: concat!("Brmble ", env!("CARGO_PKG_VERSION")).into(),
            voice: VoiceSettings {
                self_mute: self.muted,
                self_deaf: self.deafened,
                transmit_mode: TransmitMode::VoiceActivity,
                channel: None,
            },
        };
        match Client::start(config) {
            Ok(started) => {
                let Started {
                    client,
                    events,
                    voice_sender,
                    voice_receiver,
                } = started;
                client.connect();
                self.call = Some(Call {
                    client,
                    events,
                    _voice: (voice_sender, voice_receiver),
                    line: Line::new(),
                });
                self.complain(access.problem);
            }
            Err(error) => self.give_up(format!("The connection does not start: {error}")),
        }
    }

    fn pin(&mut self, certificate: Fingerprint) {
        if let Some(login) = &self.login {
            self.files.send(Job::Pin {
                attempt: self.attempt,
                server: login.server.clone(),
                certificate,
            });
        }
    }

    /// The server accepted us, so now it is worth to remember how.
    fn arrived(&mut self) {
        let Some(login) = &self.login else {
            return;
        };
        if let Some(typed) = self.typed.take() {
            let job = Job::KeepPassword(login.server.clone(), typed);
            self.files.send(job);
        }
        if self
            .kept
            .servers
            .first()
            .is_none_or(|first| !first.is(login))
        {
            self.kept.remember(login);
            self.keep();
        }
    }

    fn keep(&mut self) {
        self.model.recent = self.kept.logins();
        self.files.send(Job::Keep(self.kept.clone()));
    }

    /// Whether this has to wait for the settings, or for the answer about the old account. Without
    /// them it would save empty settings, or connect as somebody else.
    fn is_too_early(&self, intent: &Intent) -> bool {
        let answer = matches!(intent, Intent::OldAccount(_));
        match self.model.stage {
            Stage::Starting => !matches!(
                intent,
                Intent::Mute(_) | Intent::Deafen(_) | Intent::Close(_)
            ),
            Stage::OldAccount(_) => !answer && intent.is_about_connection(),
            _ => answer,
        }
    }

    fn handle(&mut self, intent: Intent) {
        if self.is_too_early(&intent) {
            return;
        }
        match intent {
            Intent::OldAccount(true) => {
                self.model.stage = Stage::Starting;
                self.files.send(Job::TakeOver(self.kept.clone()));
            }
            Intent::OldAccount(false) => {
                self.model.stage = Stage::Connect;
                self.kept.old_account = Some(false);
                self.keep();
            }
            Intent::Connect(login, Password(typed)) => {
                let typed = (!typed.is_empty()).then(|| Secret::new(typed));
                self.open(login, typed, None);
            }
            Intent::Again(login) => self.open(login, None, None),
            Intent::UseAccount(id) => self.use_account(id),
            Intent::Retry => self.retry(),
            Intent::Cancel | Intent::Change | Intent::RefuseCertificate | Intent::Leave => {
                self.leave(Stage::Connect);
            }
            Intent::TrustCertificate(shown) => self.trust(shown),
            Intent::Mute(on) => {
                if let Some(call) = &self.call {
                    call.client.set_self_mute(on);
                }
                self.muted = on;
            }
            Intent::Deafen(on) => {
                if let Some(call) = &self.call {
                    call.client.set_self_deaf(on);
                }
                self.deafened = on;
            }
            Intent::Join(channel) => {
                if let Some(call) = &self.call {
                    forget(&mut self.model, "channel");
                    call.client.join_channel(channel);
                }
            }
            Intent::PushToTalk(on) => {
                self.kept.push_to_talk = on;
                self.show_talk();
                self.keep();
            }
            Intent::Key(name) => {
                self.kept.key = Some(name);
                self.show_talk();
                self.keep();
            }
            Intent::Close(seen) => self.model.other_notices.retain(|notice| *notice != seen),
            // These need sound.
            Intent::Press
            | Intent::Release
            | Intent::Microphone(_)
            | Intent::Loudspeaker(_)
            | Intent::UseHeadset(_)
            | Intent::ShowLevel(_) => {}
        }
    }

    fn retry(&mut self) {
        match (&mut self.model.stage, &mut self.call) {
            (Stage::Reconnecting(..), Some(call)) => {
                call.line.retry_at = None;
                call.client.connect();
            }
            _ => {
                if let Some(login) = self.login.clone() {
                    self.open(login, None, None);
                }
            }
        }
    }

    /// Only for an account that the page shows.
    fn use_account(&mut self, id: String) {
        let Stage::Account { accounts, .. } = &self.model.stage else {
            return;
        };
        if accounts.iter().any(|account| account.id == id)
            && let Some(login) = self.login.clone()
        {
            let typed = self.typed.take();
            self.open(login, typed, Some(id));
        }
    }

    /// Only for the certificate that the user looked at.
    fn trust(&mut self, shown: Fingerprint) {
        let Stage::Certificate { server, new, .. } = &self.model.stage else {
            return;
        };
        if *new == shown {
            let server = server.clone();
            self.attempt += 1;
            self.files.send(Job::Trust {
                attempt: self.attempt,
                server: server.clone(),
                certificate: shown,
            });
            self.model.stage = Stage::Connecting(server);
        }
    }
}

/// Puts an event of the client into the model.
fn apply(
    model: &mut Model,
    line: &mut Line,
    server: Option<&ServerAddress>,
    event: Event,
    now: Instant,
) -> Option<Follow> {
    let online = model.stage == Stage::Online;
    let refused = mem::take(&mut line.refused);
    match event {
        Event::Connecting => line.retry_at = None,
        Event::CertificatePinned(certificate) => {
            tell(model, Notice::FirstVisit);
            return Some(Follow::Pin(certificate));
        }
        Event::User { session, mut user } => {
            cut(&mut user.name);
            let users = if online {
                &mut model.users
            } else {
                &mut line.users
            };
            users.insert(session, user);
        }
        Event::UserLeft(session) => {
            let users = if online {
                &mut model.users
            } else {
                &mut line.users
            };
            users.remove(&session);
            model.talking.remove(&session);
        }
        Event::Channel { id, mut channel } => {
            cut(&mut channel.name);
            let channels = if online {
                &mut model.channels
            } else {
                &mut line.channels
            };
            channels.insert(id, channel);
        }
        Event::ChannelRemoved(id) => {
            let channels = if online {
                &mut model.channels
            } else {
                &mut line.channels
            };
            channels.remove(&id);
        }
        Event::Online { session } => {
            model.users = mem::take(&mut line.users);
            model.channels = mem::take(&mut line.channels);
            model.talking.clear();
            model.me = session;
            model.server = server_name(model, server);
            model.stage = Stage::Online;
            // It starts there, and the client only tells when that changes.
            line.tunnel = Some(now);
            if !mem::replace(&mut line.was_online, true) {
                tell(model, Notice::NoSound);
            }
            return Some(Follow::Arrived);
        }
        Event::Offline {
            reason,
            error,
            retry_at,
        } => {
            line.users.clear();
            line.channels.clear();
            line.tunnel = None;
            model.talking.clear();
            return offline(model, line, server, Offline { reason, error }, retry_at);
        }
        Event::VoiceBlocked(blocked) => line.blocked = blocked,
        Event::Route(Route::Tunnel) => {
            line.tunnel.get_or_insert(now);
        }
        Event::Route(Route::Udp) => line.tunnel = None,
        Event::BandwidthLimit(_) => {}
        Event::PermissionDenied {
            kind,
            permission,
            channel,
            reason,
        } => {
            line.refused = true;
            let enter = permission == Some(ENTER);
            let text = refusal(model, kind, enter, channel, reason.as_deref());
            tell(model, Notice::Channel(text));
        }
        // The refusal just before this one says why.
        Event::JoinFailed {
            error: JoinError::Denied,
            ..
        } if refused => {}
        Event::JoinFailed { channel, error } => {
            let name = words::start(&model.channel_name(channel), 100);
            let text = match error {
                JoinError::UnknownChannel => "This channel is gone".into(),
                JoinError::Denied => format!("You may not enter {name}"),
                JoinError::NoAnswer => {
                    format!("The server did not answer when you wanted to enter {name}")
                }
            };
            tell(model, Notice::Channel(text));
        }
    }
    None
}

fn offline(
    model: &mut Model,
    line: &mut Line,
    server: Option<&ServerAddress>,
    offline: Offline,
    retry_at: Option<Time>,
) -> Option<Follow> {
    line.retry_at = retry_at;
    match (&offline.reason, server) {
        // Whoever asked for it changed the page already.
        (OfflineReason::Requested, _) => None,
        (
            OfflineReason::CertificateChanged {
                expected,
                presented,
            },
            Some(server),
        ) => {
            let stage = Stage::Certificate {
                server: server.clone(),
                old: *expected,
                new: *presented,
            };
            clear(model, stage);
            // What comes next is a first attempt again, without channels to go back to.
            line.was_online = false;
            None
        }
        _ if line.was_online && retry_at.is_some() => {
            model.stage = Stage::Reconnecting(offline, 0);
            None
        }
        _ if line.was_online => {
            clear(model, Stage::Ended(offline));
            Some(Follow::Drop)
        }
        // The client may try again, for example with a full server. Nobody waits for that on this
        // page, and a connection out of nothing would be a surprise.
        _ => {
            clear(model, Stage::Failed(offline));
            Some(Follow::Drop)
        }
    }
}

/// Nothing stays of a connection that is gone, except what is about this computer.
fn clear(model: &mut Model, stage: Stage) {
    let mut old = mem::take(model);
    old.other_notices
        .retain(|notice| matches!(notice, Notice::Storage(_)));
    *model = Model {
        stage,
        recent: old.recent,
        settings: old.settings,
        other_notices: old.other_notices,
        ..Model::default()
    };
}

/// There is one message of each kind.
fn tell(model: &mut Model, notice: Notice) {
    if !model.other_notices.contains(&notice) {
        forget(model, notice.kind());
        model.other_notices.push(notice);
    }
}

fn forget(model: &mut Model, kind: &str) {
    model.other_notices.retain(|notice| notice.kind() != kind);
}

fn cut(name: &mut String) {
    if let Some((end, _)) = name.char_indices().nth(LONGEST_NAME) {
        name.truncate(end);
        name.shrink_to_fit();
    }
}

/// Most servers call their root channel after themselves.
fn server_name(model: &Model, server: Option<&ServerAddress>) -> String {
    let root = model.channels.get(&ROOT_CHANNEL);
    let name = root.map(|root| words::clean(&root.name));
    name.filter(|name| !name.is_empty() && name != "Root")
        .or_else(|| server.map(words::shown))
        .unwrap_or_default()
}

fn refusal(
    model: &Model,
    kind: DenyType,
    enter: bool,
    channel: Option<u32>,
    reason: Option<&str>,
) -> String {
    let name = channel.map(|id| words::start(&model.channel_name(id), 100));
    let text = match (kind, name) {
        (DenyType::ChannelFull, Some(name)) => format!("{name} is full"),
        (DenyType::ChannelFull, None) => "This channel is full".into(),
        (DenyType::Permission, Some(name)) if enter => format!("You may not enter {name}"),
        (DenyType::Permission, Some(name)) => format!("You are not allowed to do that in {name}"),
        (DenyType::MissingCertificate, _) => "The server asks for a certificate for that".into(),
        _ => "The server does not allow that".into(),
    };
    let reason = reason.map(words::clean).filter(|text| !text.is_empty());
    match reason {
        Some(reason) => format!("{text}. The server says: \"{reason}\""),
        None => text,
    }
}

/// Rounded up, so that 0 means now.
fn seconds_until(time: Time, clock: &Clock) -> u64 {
    let left = time.saturating_sub(clock.now());
    left.as_millis().div_ceil(1000).try_into().unwrap_or(0)
}

/// Whether this address can only be this computer.
fn is_here(server: &ServerAddress) -> bool {
    server.host == "localhost"
        || server
            .host
            .parse()
            .is_ok_and(|address: IpAddr| address.is_loopback())
}

#[cfg(test)]
#[path = "worker/tests.rs"]
mod tests;
