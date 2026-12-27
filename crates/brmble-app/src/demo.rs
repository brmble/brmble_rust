//! A made-up server and a worker that plays the engine, until there is a real one. Nothing here opens
//! a device or a connection.

use std::time::{Duration, Instant};

use brmble_client::{Channel, ROOT_CHANNEL, User, VoiceBlocked};
use futures::channel::mpsc::Receiver;

use crate::link::{Back, Closed, Front, Intent, link};
use crate::model::{Model, Voice};

/// How long a round of the worker waits for an intent.
const ROUND: Duration = Duration::from_millis(20);
const ROOK: u32 = 2;

/// What the window can be asked to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scene {
    /// Voice activation, and we say nothing.
    Ready,
    Sending,
    Muted,
    Deafened,
    /// Push-to-talk.
    Key,
    /// An administrator muted us.
    Kept,
    NoMicrophone,
    /// The worker stops after the first round.
    Hang,
}

impl Scene {
    pub const ALL: [(&str, Self); 8] = [
        ("ready", Self::Ready),
        ("sending", Self::Sending),
        ("muted", Self::Muted),
        ("deafened", Self::Deafened),
        ("key", Self::Key),
        ("kept", Self::Kept),
        ("no-microphone", Self::NoMicrophone),
        ("hang", Self::Hang),
    ];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .find(|(known, _)| *known == name)
            .map(|(_, scene)| *scene)
    }

    pub fn model(self) -> Model {
        let mut model = night_shift();
        let mut voice = Voice::default();
        match self {
            Self::Ready | Self::Hang => {}
            Self::Sending => voice.sending = true,
            Self::Muted => (voice.silent, voice.muted) = (true, true),
            Self::Deafened => (voice.silent, voice.deafened) = (true, true),
            Self::Key => voice.key = Some("Mouse 4".into()),
            Self::Kept => {
                (voice.silent, voice.blocked) = (true, Some(VoiceBlocked::ServerMuted));
            }
            Self::NoMicrophone => voice.no_microphone = true,
        }
        if let Some(rook) = model.users.get_mut(&ROOK) {
            rook.self_mute = voice.muted || voice.deafened;
            rook.self_deaf = voice.deafened;
            rook.mute = self == Self::Kept;
        }
        model.voice = Some(voice);
        model
    }
}

/// The server of the design mockups.
fn night_shift() -> Model {
    let mut model = Model {
        server: "Night Shift".into(),
        me: ROOK,
        ..Model::default()
    };
    let mut channel = |id, name: &str, parent, position| {
        model.channels.insert(
            id,
            Channel {
                name: name.into(),
                parent,
                position,
            },
        );
    };
    channel(ROOT_CHANNEL, "Night Shift", None, 0);
    channel(1, "Lobby", Some(ROOT_CHANNEL), 0);
    channel(2, "Deep Dive", Some(ROOT_CHANNEL), 1);
    channel(3, "Ranked", Some(ROOT_CHANNEL), 2);
    channel(4, "Practice", Some(3), 0);
    channel(5, "Raid Planning", Some(ROOT_CHANNEL), 3);
    channel(6, "AFK", Some(ROOT_CHANNEL), 4);
    channel(7, "Music", Some(ROOT_CHANNEL), 5);

    let mut user = |session, name: &str, channel, self_mute, self_deaf| {
        let user = User {
            name: name.into(),
            channel,
            self_mute,
            self_deaf,
            mute: false,
            deaf: false,
            suppress: false,
            hash: None,
        };
        model.users.insert(session, user);
    };
    user(1, "Fennel", 2, false, false);
    user(ROOK, "Rook", 2, false, false);
    user(3, "Tilde", 2, false, false);
    user(4, "Juno", 2, true, false);
    user(5, "Moss", 2, true, true);
    user(6, "Pike", 1, false, false);
    user(7, "Wren", 1, false, false);
    user(8, "Quill", 3, false, false);
    user(9, "Dove", 3, false, false);
    user(10, "Sable", 4, true, false);
    user(11, "Hazel", 5, false, false);
    user(12, "Ash", 6, true, true);
    model.talking.insert(1);
    model
}

/// Starts the worker.
pub fn start(scene: Scene) -> std::io::Result<(Front, Receiver<()>)> {
    let (front, back, changes) = link(scene.model(), Instant::now());
    let thread = std::thread::Builder::new().name("brmble-app".into());
    thread.spawn(move || {
        run(scene, back);
    })?;
    Ok((front, changes))
}

/// Gives what is left when the window is gone.
fn run(scene: Scene, mut back: Back) -> Model {
    let mut model = scene.model();
    let mut handled = 0;
    loop {
        back.publish(&model, handled, Instant::now());
        if scene == Scene::Hang {
            // It keeps its side, so the window can only notice that the signs stop.
            loop {
                std::thread::park();
            }
        }
        match back.wait(ROUND) {
            Ok(None) => {}
            Ok(Some((number, intent))) => {
                handle(&mut model, intent);
                handled = number;
            }
            Err(Closed) => {
                handle(&mut model, Intent::Mute(true));
                return model;
            }
        }
    }
}

/// What the engine and the server would do.
fn handle(model: &mut Model, intent: Intent) {
    let Some(voice) = &mut model.voice else {
        return;
    };
    let kept = voice.blocked.is_some();
    match intent {
        Intent::Mute(on) => voice.muted = on,
        Intent::Deafen(on) => voice.deafened = on,
        Intent::Press => voice.sending = voice.key.is_some() && !voice.silent,
        Intent::Release => voice.sending = false,
        Intent::Join(channel) => {
            if let Some(user) = model.users.get_mut(&model.me)
                && model.channels.contains_key(&channel)
            {
                user.channel = channel;
            }
        }
        Intent::Leave => {
            model.voice = None;
            return;
        }
    }
    voice.silent = kept || voice.muted || voice.deafened;
    voice.sending &= !voice.silent;
    if let Some(user) = model.users.get_mut(&model.me) {
        user.self_mute = voice.muted || voice.deafened;
        user.self_deaf = voice.deafened;
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::model::VoiceState;

    #[test]
    fn a_wish_comes_back_as_a_model() {
        let (mut front, _changes) = start(Scene::Sending).unwrap();
        let start = Instant::now();
        front.send(Intent::Mute(true), start);
        while front.asked_to_mute().is_some() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "the worker does not answer"
            );
            std::thread::sleep(Duration::from_millis(1));
            front.is_known(Instant::now());
        }
        let voice = front.model().voice.clone().unwrap();
        assert_eq!(voice.state(true), VoiceState::Muted);
        assert!(!voice.sending);
    }

    #[test]
    fn nobody_hears_us_after_the_window_is_gone() {
        let now = Instant::now();
        let (mut front, back, _changes) = link(Scene::Key.model(), now);
        front.send(Intent::Press, now);
        drop(front);
        let model = run(Scene::Key, back);
        let voice = model.voice.unwrap();
        assert!(voice.silent && !voice.sending);
        let (mut front, back, _changes) = link(Scene::Sending.model(), now);
        front.send(Intent::Mute(false), now);
        drop(front);
        let voice = run(Scene::Sending, back).voice.unwrap();
        assert!(voice.silent && !voice.sending);
    }

    #[test]
    fn the_talk_button_does_not_open_a_mute() {
        let mut model = Scene::Key.model();
        handle(&mut model, Intent::Press);
        assert!(model.voice.as_ref().unwrap().sending);
        handle(&mut model, Intent::Mute(true));
        assert!(!model.voice.as_ref().unwrap().sending);
        handle(&mut model, Intent::Press);
        assert!(!model.voice.as_ref().unwrap().sending);
    }
}
