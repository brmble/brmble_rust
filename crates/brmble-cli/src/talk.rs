//! The program while it is connected.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::call::{Call, CallConfig, Format, Level, StartedCall, Transmit};
use brmble_client::process::{avoid_crash_reports, end_now};
use brmble_client::{
    AudioFormat, ClientConfig, Credentials, Event, Events, Fingerprint, Identity, OfflineReason,
    ReceivedText, TextFrom, TextPlace, TextTarget, Texts, TransmitMode, VoiceSettings, text,
};
use brmble_device::{
    Backend, Connection, DeviceId, Direction, Selection, Stats, Status, StreamConfig,
};

use crate::chat::Written;
use crate::files::Files;
use crate::options::{Error, Options, Sound, parse_mode};
use crate::show::{self, clean, kbps, report};
use crate::watch::Watch;

/// Time between two looks at everything.
const LOOK: Duration = Duration::from_millis(20);
/// Lines per second about packets that came too late. Who sends them decides how many there are.
const LATE_LINES: usize = 10;
/// After the time that was asked for, the process gets this long to end by itself.
const GRACE: Duration = Duration::from_secs(5);
/// Time for the end of a file to arrive.
const AFTER_FILE: Duration = Duration::from_millis(1500);
/// Time for the last packet of a check to be played.
const AFTER_CHECK: Duration = Duration::from_millis(300);

const COMMANDS: &str = "\
  (empty)        moves the key, or mutes if there is no key
  down, up       the key
  mute, unmute   our own voice
  deafen, hear   all voices
  mode MODE      voice, key or continuous
  join CHANNEL   goes to a channel
  say TEXT       writes to everybody in our channel
  older          shows older messages of the chat, if the server has one
  again          sends what did not leave once more
  volume N       of everybody, 1 is unchanged
  level NAME N   volume of one user
  who            who is here
  stats          delays and counters
  wait N         reads the next command after so many seconds
  quit";

pub fn talk(options: Options, backend: Arc<dyn Backend>) -> Result<(), Error> {
    avoid_crash_reports();
    let _limit = options.time.map(stop_after);
    let mut files = None;
    let (backend, microphone, loudspeaker) = match &options.sound {
        Sound::Files { from, to } => {
            let opened = files.insert(Files::open(from.as_deref(), to.as_deref())?);
            let fixed = |device: &Option<DeviceId>| device.clone().map(Selection::Fixed);
            let backend: Arc<dyn Backend> = opened.fake.clone();
            (
                backend,
                fixed(&opened.microphone),
                fixed(&opened.loudspeaker),
            )
        }
        Sound::Devices {
            microphone,
            loudspeaker,
            allow_bluetooth,
        } => {
            let microphone = match microphone {
                Some(microphone) if !allow_bluetooth => {
                    Some(without_bluetooth(&*backend, microphone)?)
                }
                microphone => microphone.clone(),
            };
            (backend, microphone, loudspeaker.clone())
        }
    };

    let mut config = CallConfig::default();
    let choose = |stream: Option<StreamConfig>, device: Option<Selection>| {
        let (stream, device) = (stream?, device?);
        Some(StreamConfig { device, ..stream })
    };
    config.microphone = choose(config.microphone, microphone);
    config.loudspeaker = choose(config.loudspeaker, loudspeaker);
    config.capture.transmit = options.transmit;
    config.capture.format = options.format;
    config.capture.noise_suppression = options.suppress_noise;
    config.copies = options.copies;
    if options.suppress_noise {
        println!("noise suppression is on");
    }
    if options.allows_bluetooth() {
        let headsets = backend.devices(Direction::Capture)?;
        config.bluetooth = headsets.into_iter().map(|device| device.id).collect();
    }
    let listening = CallConfig {
        microphone: None,
        volume: if options.audible { 1.0 } else { 0.0 },
        ..config.clone()
    };
    if options.check {
        config.loudspeaker = None;
        let volume = match options.audible {
            true => "can be heard",
            false => "plays silence",
        };
        println!("the loudspeaker belongs to the second user, and {volume}");
    }
    let mut me = Peer::start(
        &options,
        options.name.clone(),
        options.mute,
        backend.clone(),
        config,
    )?;
    let mut listener = match options.check {
        true => {
            let name = format!("{}-listener", options.name);
            Some(Peer::start(&options, name, true, backend, listening)?)
        }
        false => None,
    };
    match &listener {
        // We follow when this one is there, so every packet of ours has to arrive.
        Some(listener) => listener.call.connect(),
        None => me.call.connect(),
    }

    // The only thing that a check tells about the sound in the room, and only at the end. When there
    // was sound is nobody's business.
    let mut sound = Sounded(options.check.then_some(false));
    let mut ended = converse(&options, &mut me, &mut listener, &mut files, &mut sound);
    let sounded = sound.0 == Some(true);
    drop(sound);
    // Before the counters, so that nothing is said while they are read.
    me.call.set_muted(true);
    if listener.is_some() {
        thread::sleep(AFTER_CHECK);
    }
    println!("\n{}", me.report());
    if let Some(listener) = &listener {
        println!("What arrived at the other user\n{}", listener.report());
        println!("{}", show::way(&me.call.report(), &listener.call.report()));
        let verdict = verdict(&options, &me, listener, sounded);
        let (Ok(text) | Err(text)) = &verdict;
        println!("\nRESULT: {text}");
        if ended.is_ok() && verdict.is_err() {
            ended = Err("this check failed, see the result above".into());
        }
    }
    if let Some(chat) = me.chat.take() {
        chat.close();
    }
    drop(me);
    if let Some(files) = files {
        files.close()?;
    }
    ended
}

/// Whether a check proves something, or what went wrong.
fn verdict(options: &Options, me: &Peer, listener: &Peer, sounded: bool) -> Result<String, String> {
    let (from, to) = (me.call.report(), listener.call.report());
    let snapshots = (me.call.snapshot(), listener.call.snapshot());
    let utterances = from.sending.counters.utterances;
    let interrupted = match options.transmit {
        Transmit::Continuous => utterances.saturating_sub(1),
        _ => 0,
    };
    let lost = me.lost + listener.lost;
    let faults = show::faults(
        (&from, &snapshots.0),
        (&to, &snapshots.1),
        interrupted,
        lost,
    );
    show::verdict(&faults, &from, &to, sounded)
}

/// Whatever hangs, the microphone does not stay open: the process ends if this is not dropped soon
/// after `time`. It says so only with its code, 2. Whoever should read our output can be what hangs.
fn stop_after(time: Duration) -> Sender<()> {
    let (done, wait) = channel();
    thread::spawn(move || {
        if wait.recv_timeout(time + GRACE) == Err(RecvTimeoutError::Timeout) {
            end_now(2);
        }
    });
    done
}

/// The same device, unless it is the microphone of a Bluetooth headset. The default device is named
/// here, because it could become such a headset later.
fn without_bluetooth(backend: &dyn Backend, wanted: &Selection) -> Result<Selection, Error> {
    let id = match wanted {
        Selection::Fixed(id) => id.clone(),
        Selection::Default(role) => backend
            .default_device(Direction::Capture, *role)?
            .ok_or("there is no default microphone")?,
    };
    let devices = backend.devices(Direction::Capture)?;
    let device = devices.iter().find(|device| device.id == id);
    let device = device.ok_or_else(|| format!("there is no microphone {id}"))?;
    let name = clean(&device.name);
    match device.connection {
        Connection::Bluetooth => Err(format!(
            "{name} is a Bluetooth headset. Its microphone puts all sound of the headset in the \
             quality of a telephone. Add --allow-bluetooth if you want that"
        )
        .into()),
        connection => {
            println!("microphone: {name} ({connection:?})");
            Ok(Selection::Fixed(id))
        }
    }
}

fn arrived(arrived: bool) -> Result<(), Error> {
    arrived
        .then_some(())
        .ok_or_else(|| "that did not arrive, try again".into())
}

/// One user with a call.
struct Peer {
    name: String,
    host: String,
    call: Call,
    events: Events,
    texts: Texts,
    /// Of a Brmble server. Another one has none.
    chat: Option<Written>,
    identity: Identity,
    /// The other user of a check writes nothing and reads nothing.
    has_chat: bool,
    devices: Receiver<(Direction, brmble_device::Event)>,
    /// Names by session and by number.
    users: BTreeMap<u32, String>,
    channels: BTreeMap<u32, String>,
    online: bool,
    /// Times that the connection was lost.
    lost: u64,
    /// The channel to go to after the login.
    channel: Option<String>,
    trusts_anybody: bool,
    show_copies: bool,
    /// What we want to send.
    format: Format,
    allows_bluetooth: bool,
}

impl Peer {
    /// Opens the devices. Does not connect yet.
    fn start(
        options: &Options,
        name: String,
        mute: bool,
        backend: Arc<dyn Backend>,
        config: CallConfig,
    ) -> Result<Self, Error> {
        let identity = match &options.identity {
            // Two users cannot have the same one.
            Some(file) if name == options.name => Identity::from_pfx(&std::fs::read(file)?, "")?,
            _ => Identity::create()?,
        };
        let client = ClientConfig {
            server: options.server.clone(),
            identity: identity.clone(),
            credentials: Credentials {
                username: name.clone(),
                password: std::env::var("BRMBLE_PASSWORD").ok(),
                tokens: vec![],
            },
            certificate: options.certificate.map(Fingerprint),
            release: format!("Brmble {}", env!("CARGO_PKG_VERSION")),
            voice: VoiceSettings {
                self_mute: mute,
                self_deaf: false,
                transmit_mode: TransmitMode::VoiceActivity,
                channel: None,
            },
        };
        let StartedCall {
            call,
            events,
            texts,
            devices,
        } = Call::start(backend, client, config)?;
        Ok(Self {
            name,
            host: options.server.host.clone(),
            call,
            events,
            texts,
            chat: None,
            identity,
            has_chat: !options.check,
            devices,
            users: BTreeMap::new(),
            channels: BTreeMap::new(),
            online: false,
            lost: 0,
            channel: options.channel.clone(),
            trusts_anybody: options.certificate.is_none(),
            show_copies: options.show_copies,
            format: options.format,
            allows_bluetooth: options.allows_bluetooth(),
        })
    }

    fn report(&self) -> String {
        report(&self.call.report(), &self.call.snapshot())
    }

    /// Times that sound was missing at a device.
    fn dropouts(&self) -> u64 {
        let report = self.call.report();
        let devices = [report.microphone, report.loudspeaker];
        let faults = |stats: Stats| {
            stats.late + stats.underruns + stats.gaps + stats.dropped + stats.opened.max(1) - 1
        };
        devices
            .into_iter()
            .flatten()
            .map(|(_, stats)| faults(stats))
            .sum()
    }

    fn who(&self, session: u32) -> String {
        let name = self.users.get(&session);
        name.map_or_else(|| format!("user {session}"), |name| clean(name))
    }

    /// Follows what happens, and tells it if `aloud`.
    fn look(&mut self, aloud: bool) -> Result<(), Error> {
        while let Some(event) = self.events.try_recv() {
            let text = self.follow(event)?;
            if let Some(text) = text.filter(|_| aloud) {
                println!("{text}");
            }
        }
        if let Some(chat) = &mut self.chat {
            for text in chat.look(&self.call, &self.channels) {
                println!("{text}");
            }
        }
        if self.chat.as_ref().is_some_and(Written::is_over) {
            self.chat = self.chat.take().and_then(Written::again).transpose()?;
            if self.chat.is_none() {
                println!("the chat stops until the next connection");
            }
        }
        while let Some(text) = self.texts.try_recv() {
            let chat = self.chat.as_ref();
            let is_twice = chat.is_some_and(|chat| chat.shows(&text));
            if aloud && !is_twice {
                println!("{}", written(&text));
            }
        }
        while let Ok((direction, event)) = self.devices.try_recv() {
            use brmble_device::Event as Device;
            let what = match direction {
                Direction::Capture => "microphone",
                Direction::Playback => "loudspeaker",
            };
            println!(
                "{what}: {}",
                match event {
                    Device::Started(info) | Device::Period(info) => format!(
                        "{} Hz, {:.1} ms at a time",
                        info.rate,
                        info.time(info.period as usize).as_secs_f64() * 1e3
                    ),
                    Device::Stopped { why, .. } => format!("no sound, {why}"),
                    Device::Moving { to, .. } => format!("moves to {to}"),
                    Device::Slower { stretch } => format!("{stretch} times longer periods"),
                }
            );
        }
        // One that was switched on during the call. The answer was given at the start.
        if self.allows_bluetooth
            && let Some(headset) = self.call.bluetooth_question()
        {
            self.call.allow_bluetooth(headset.id);
        }
        Ok(())
    }

    /// Every line begins with our own words and never with a name. So nobody can choose a name that makes a line look
    /// like one of [`CopyNews`](brmble_client::CopyNews).
    fn follow(&mut self, event: Event) -> Result<Option<String>, Error> {
        Ok(Some(match event {
            Event::Connecting => "connecting".into(),
            Event::CertificatePinned(certificate) => {
                if !self.trusts_anybody {
                    return Ok(None);
                }
                let hex = certificate.0.map(|byte| format!("{byte:02x}")).concat();
                format!("the certificate of the server: {hex}")
            }
            Event::Online { .. } => {
                self.online = true;
                if let Some(wanted) = &self.channel {
                    self.join(wanted)?;
                }
                format!("connected as {}", self.name)
            }
            Event::Offline {
                reason,
                error,
                retry_at,
            } => {
                self.online = false;
                self.lost += 1;
                self.users.clear();
                self.channels.clear();
                let why = match (reason, error) {
                    (OfflineReason::ConnectionLost, Some(error)) => error.to_string(),
                    (reason, _) => format!("{reason:?}"),
                };
                let why = clean(&why);
                // Whoever answers next says again where the chat is. Nothing of this one goes there.
                for text in self.chat.take().map(Written::lose).unwrap_or_default() {
                    println!("{text}");
                }
                if retry_at.is_none() {
                    return Err(format!("the connection ended: {why}").into());
                }
                format!("the connection was lost: {why}. Trying again")
            }
            Event::VoiceBlocked(Some(why)) => format!("others cannot hear you: {why}"),
            Event::VoiceBlocked(None) => "others can hear you".into(),
            Event::Route(route) => format!("voice goes over {route:?}"),
            Event::BandwidthLimit(limit) => allowed(self.format, limit),
            Event::Copies(news) if self.show_copies => news.to_string(),
            Event::Copies(_) => return Ok(None),
            Event::User { session, user } => {
                let new = self.users.insert(session, user.name).is_none();
                if !new {
                    return Ok(None);
                }
                format!("on the server: {}", self.who(session))
            }
            Event::UserLeft(session) => {
                let text = format!("left the server: {}", self.who(session));
                self.users.remove(&session);
                text
            }
            Event::Channel { id, channel } => {
                self.channels.insert(id, channel.name);
                return Ok(None);
            }
            Event::ChannelRemoved(id) => {
                self.channels.remove(&id);
                return Ok(None);
            }
            Event::Welcome(html) => {
                self.find_chat(&html)?;
                format!("the server says: {}", clean(&text::from_html(&html).text))
            }
            Event::TextSent(_) => "your text left".into(),
            Event::TextNotSent { error, .. } => format!("your text did not leave: {error:?}"),
            Event::JoinFailed { error, .. } => format!("could not enter the channel: {error:?}"),
            Event::PermissionDenied { kind, reason, .. } => {
                let reason = clean(&reason.unwrap_or_default());
                format!("the server refused: {kind:?} {reason}")
            }
        }))
    }

    fn find_chat(&mut self, welcome: &str) -> Result<(), Error> {
        if self.has_chat && self.chat.is_none() {
            let found = Written::start(welcome, &self.host, &self.identity, &self.name);
            self.chat = found.transpose()?;
        }
        Ok(())
    }

    /// To everybody in our channel. The chat of the server tells it to plain Mumble users too.
    fn say(&mut self, text: &str) -> Result<(), Error> {
        let snapshot = self.call.snapshot();
        let own = snapshot.own_session;
        let user = own.and_then(|session| snapshot.users.get(&session));
        let channel = user.ok_or("not connected")?.channel;
        if let Some(chat) = self.chat.as_mut().filter(|_| Written::is_for(channel)) {
            chat.say(channel, text);
            return Ok(());
        }
        self.call
            .send_text(TextTarget::Channel(channel), text.into());
        Ok(())
    }

    fn join(&self, wanted: &str) -> Result<(), Error> {
        let mut channels = self.channels.iter();
        let channel = channels.find(|(_, name)| *name == wanted);
        let (id, _) = channel.ok_or_else(|| format!("there is no channel {}", clean(wanted)))?;
        self.call.join_channel(*id);
        Ok(())
    }
}

fn written(text: &ReceivedText) -> String {
    let who = match &text.from {
        TextFrom::User(author) => clean(&author.name),
        TextFrom::Server => "the server".into(),
        TextFrom::Unknown => "somebody who is not here".into(),
    };
    let to = match text.place {
        TextPlace::Private => " to you",
        TextPlace::Channel(_) | TextPlace::Tree(_) => "",
    };
    let pictures = match text.pictures {
        0 => String::new(),
        count => format!(" ({count} pictures)"),
    };
    format!("text of {who}{to}: {}{pictures}", clean(&text.text))
}

/// What the limit of the server means for us.
fn allowed(wanted: Format, limit: u32) -> String {
    let wanted = AudioFormat {
        bitrate: wanted.bitrate,
        frames_per_packet: wanted.frames_per_packet,
    };
    let shown = |format: AudioFormat| {
        let length = format.frames_per_packet * 10;
        format!("{} in packets of {length} ms", kbps(format.bitrate))
    };
    let text = format!("the server allows {} with overhead", kbps(limit));
    // The same choice as in the call.
    match wanted.quickest_within(limit) {
        format if format == wanted => text,
        format => format!(
            "{text}. That is TOO LITTLE for {}: we send {}",
            shown(wanted),
            shown(format)
        ),
    }
}

/// What was told about a peer last.
#[derive(Default, PartialEq, Clone)]
struct Shown {
    sending: bool,
    muted: bool,
    talking: BTreeSet<u32>,
}

impl Shown {
    fn of(call: &Call, sending: bool) -> Self {
        Self {
            sending,
            muted: call.is_muted(),
            talking: call.talking().into_iter().collect(),
        }
    }
}

/// The key, as this program holds it.
struct Keys {
    transmit: Transmit,
    down: bool,
    muted: bool,
    /// See [`Options::check`].
    check: bool,
}

/// Runs until the user quits, the time is over, or the file is.
fn converse(
    options: &Options,
    me: &mut Peer,
    listener: &mut Option<Peer>,
    files: &mut Option<Files>,
    sound: &mut Sounded,
) -> Result<(), Error> {
    let start = Instant::now();
    let mut end = options.time.map(|time| start + time);
    let typed = commands();
    let mut waiting = VecDeque::new();
    let mut paused_until = start;
    let mut keys = Keys {
        transmit: options.transmit,
        down: false,
        muted: options.mute,
        check: options.check,
    };
    if let Some(time) = options.time {
        println!("this ends by itself after {} s", time.as_secs_f64());
    }
    println!("type `help` for the commands");

    let mut shown = Shown {
        muted: true,
        ..Shown::default()
    };
    let mut heard_by_listener = false;
    let mut dropouts = [0, 0];
    let mut watch = Watch::default();
    let mut spoken = false;
    let mut follows = false;
    let mut corrected = String::new();
    let mut late = 0;
    let (mut told, mut untold) = (0, 0);
    for round in 0u64.. {
        me.look(true)?;
        if let Some(listener) = listener {
            listener.look(false)?;
            if !follows && listener.online {
                follows = true;
                me.call.connect();
            }
            let hears = !listener.call.talking().is_empty();
            if hears != heard_by_listener {
                heard_by_listener = hears;
                println!(
                    "    the other user {} you",
                    if hears { "hears" } else { "no longer hears" }
                );
            }
        }

        let meter = me.call.meter();
        let now = Shown::of(&me.call, meter.sending);
        if now != shown {
            tell(me, &shown, &now);
            shown = now;
        }
        if let Some(sound) = &mut sound.0 {
            *sound |= meter.peak > 0.0;
        }
        // Of whoever has the loudspeaker. Rare, and only then it says something.
        let hears = listener.as_ref().unwrap_or(me);
        if round % 50 == 0 {
            if untold > 0 {
                println!("and {untold} more packets that came too late");
            }
            (told, untold) = (0, 0);
        }
        let before = late;
        let mut packets = hears.call.late_packets(&mut late);
        packets.truncate(LATE_LINES - told);
        told += packets.len();
        untold += late - before - packets.len() as u64;
        for packet in &packets {
            let ours = me.call.snapshot().own_session == Some(packet.speaker);
            let handed = me.call.handed_over(packet.sequence).filter(|_| ours);
            let what = show::late(packet, &hears.who(packet.speaker), handed);
            println!("late at {:.1} s: {what}", start.elapsed().as_secs_f64());
        }
        // Once a second, and only what is new. The numbers are totals.
        if round % 50 == 0 {
            // Of whoever has the loudspeaker.
            let hears = listener.as_ref().unwrap_or(me);
            let now = show::corrected(&hears.call.report().receiving);
            if now != corrected && round > 0 {
                println!("delay at {:.1} s: {now}", start.elapsed().as_secs_f64());
            }
            corrected = now;
        }
        if options.check && round % 50 == 0 {
            let peers = [("ours", Some(&*me)), ("the other", listener.as_ref())];
            for (whose, peer) in peers {
                let now = peer.map(Peer::dropouts).unwrap_or_default();
                if now > dropouts[usize::from(whose != "ours")] {
                    dropouts[usize::from(whose != "ours")] = now;
                    println!(
                        "!!! {now} dropouts at {:.0} s, {whose}",
                        start.elapsed().as_secs_f64()
                    );
                }
            }
        }
        if let Some(listener) = listener
            && round % 50 == 0
        {
            let (from, to) = (me.call.report(), listener.call.report());
            // Whoever asked for no device gets no sound.
            let whole = from.microphone.is_some() && to.loudspeaker.is_some();
            let runs =
                |device: &Option<(Status, Stats)>| matches!(device, Some((Status::Running(_), _)));
            let open = keys.transmit == Transmit::Continuous || keys.down;
            watch.look(
                start.elapsed(),
                whole && open && !keys.muted,
                runs(&from.microphone) && runs(&to.loudspeaker),
                to.receiving.counters.from_packets,
                dropouts.iter().sum(),
            )?;
        }

        if let Some(files) = files {
            if round % 10 == 0 {
                files.write()?;
            }
            // As soon as others can hear it. Somebody who is muted waits for that.
            if !spoken && !shown.muted {
                spoken = true;
                let length = files.speak();
                if end.is_none() && !length.is_zero() {
                    end = Some(Instant::now() + length + AFTER_FILE);
                }
            }
        }

        waiting.extend(typed.try_iter());
        while Instant::now() >= paused_until
            && let Some(line) = waiting.pop_front()
        {
            match obey(&line, me, &mut keys) {
                Ok(Then::Go) => {}
                Ok(Then::Wait(time)) => paused_until = Instant::now() + time,
                Ok(Then::Quit) => return Ok(()),
                Err(error) => println!("{error}"),
            }
        }
        if end.is_some_and(|end| Instant::now() >= end) {
            return Ok(());
        }
        thread::sleep(LOOK);
    }
    Ok(())
}

/// Whether the microphone gave anything but zeros. Tells it at the end, however that comes.
struct Sounded(Option<bool>);

impl Drop for Sounded {
    fn drop(&mut self) {
        match self.0 {
            Some(true) => println!("\nthe microphone gave sound"),
            Some(false) => println!("\nthe microphone gave NO sound, only zeros or nothing"),
            None => {}
        }
    }
}

fn tell(me: &Peer, before: &Shown, now: &Shown) {
    if now.muted != before.muted {
        println!("{}", if now.muted { "--- muted" } else { "--- open" });
    }
    if now.sending != before.sending {
        println!(
            "{}",
            if now.sending {
                ">>> SENDING"
            } else {
                "<<< silent"
            }
        );
    }
    for session in now.talking.difference(&before.talking) {
        println!("    {} speaks", me.who(*session));
    }
    for session in before.talking.difference(&now.talking) {
        println!("    {} is done", me.who(*session));
    }
}

enum Then {
    Go,
    Wait(Duration),
    Quit,
}

/// What the user types, line by line. After the end of the input the program just goes on.
fn commands() -> Receiver<String> {
    let (sender, lines) = channel();
    thread::spawn(move || {
        for line in io::stdin().lines() {
            let Ok(line) = line else { return };
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    lines
}

fn obey(line: &str, me: &mut Peer, keys: &mut Keys) -> Result<Then, Error> {
    let line = line.trim();
    let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
    let rest = rest.trim();
    let call = &me.call;
    let command = match command {
        "" if keys.transmit == Transmit::PushToTalk => match keys.down {
            true => "up",
            false => "down",
        },
        "" if keys.muted => "unmute",
        "" => "mute",
        command => command,
    };
    match command {
        "down" => {
            keys.down = true;
            call.press();
        }
        "up" => {
            keys.down = false;
            call.release();
        }
        "mute" | "unmute" => {
            keys.muted = command == "mute";
            call.set_muted(keys.muted);
        }
        "deafen" => call.set_deafened(true),
        "hear" => call.set_deafened(false),
        "mode" => {
            let transmit = parse_mode(rest, keys.check)?;
            keys.transmit = transmit;
            arrived(call.set_transmit(transmit))?;
        }
        "join" => me.join(rest)?,
        "say" => me.say(rest)?,
        "older" => {
            let chat = me.chat.as_ref();
            chat.ok_or("this server has no chat of its own")?.older();
        }
        "again" => {
            let chat = me.chat.as_mut();
            chat.ok_or("this server has no chat of its own")?
                .say_again()?;
        }
        "volume" => arrived(call.set_volume(rest.parse()?))?,
        "level" => {
            let (name, volume) = rest.rsplit_once(' ').ok_or("level NAME N")?;
            let mut users = me.users.iter();
            let user = users.find(|(_, known)| *known == name.trim());
            let (session, _) = user.ok_or("there is nobody with that name")?;
            let level = Level {
                volume: volume.parse()?,
                ..Level::default()
            };
            call.set_level(*session, level);
        }
        "who" => {
            let snapshot = call.snapshot();
            for (session, user) in &snapshot.users {
                let channel = me.channels.get(&user.channel);
                let state = match (user.deaf || user.self_deaf, user.mute || user.self_mute) {
                    (true, _) => ", deafened",
                    (_, true) => ", muted",
                    _ => "",
                };
                let channel = channel.map_or_else(String::new, |name| clean(name));
                println!("  {} in {channel}{state}", me.who(*session));
            }
        }
        "stats" => println!("{}", me.report()),
        "wait" => return Ok(Then::Wait(Duration::try_from_secs_f64(rest.parse()?)?)),
        "help" => println!("{COMMANDS}"),
        "quit" => return Ok(Then::Quit),
        _ => return Err("not a command, see `help`".into()),
    }
    Ok(Then::Go)
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};

    use brmble_device::Role;
    use brmble_device::fake::{Fake, Spec};

    use super::*;

    #[test]
    fn a_limit_that_changes_what_we_send_is_told() {
        let wanted = Format {
            bitrate: 40_000,
            frames_per_packet: 1,
            copies: false,
        };
        let enough = "the server allows 68.8 kb/s with overhead";
        assert_eq!(allowed(wanted, 68_800), enough);
        let text = allowed(wanted, 64_000);
        assert!(text.starts_with("the server allows 64 kb/s with overhead."));
        assert!(text.contains("TOO LITTLE for 40 kb/s in packets of 10 ms"));
        assert!(
            text.ends_with("we send 35.2 kb/s in packets of 10 ms"),
            "{text}"
        );
        let text = allowed(wanted, 48_000);
        assert!(text.ends_with("in packets of 20 ms"), "{text}");
    }

    /// For the test below, in a process of its own.
    #[test]
    #[ignore = "hangs on purpose"]
    fn hangs() {
        let _limit = stop_after(Duration::ZERO);
        thread::spawn(|| {
            loop {
                eprintln!("nobody reads this");
            }
        });
        loop {
            println!("nor this");
        }
    }

    #[test]
    fn a_program_that_hangs_ends_although_nobody_reads_its_output() {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["talk::tests::hangs", "--exact", "--ignored", "--nocapture"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + 3 * GRACE;
        let ended = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            thread::sleep(LOOK);
        };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(ended.and_then(|status| status.code()), Some(2));
    }

    #[test]
    fn a_bluetooth_microphone_is_only_opened_on_request() {
        let fake = Fake::new(1);
        let add = |name, connection| {
            let spec = Spec {
                connection,
                ..Spec::default()
            };
            fake.add(Direction::Capture, name, spec)
        };
        let headset = add("headset", Connection::Bluetooth);
        let usb = add("usb", Connection::Usb);
        let default = Selection::Default(Role::Voice);
        assert!(without_bluetooth(&*fake, &default).is_err());
        fake.set_default(Direction::Capture, Some(&headset));
        assert!(without_bluetooth(&*fake, &default).is_err());
        assert!(without_bluetooth(&*fake, &Selection::Fixed(headset)).is_err());
        fake.set_default(Direction::Capture, Some(&usb));
        // By name, so that it does not follow the default to the headset.
        let fixed = Selection::Fixed(usb);
        assert_eq!(without_bluetooth(&*fake, &default).unwrap(), fixed);
        let unknown = Selection::Fixed(DeviceId("gone".into()));
        assert!(without_bluetooth(&*fake, &unknown).is_err());
        assert_eq!(fake.opened(&DeviceId("fake:usb".into())), 0);
    }
}
