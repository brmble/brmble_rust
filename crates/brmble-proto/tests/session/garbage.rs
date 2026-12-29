//! Whatever the network and the user do, the session does not panic, asks to be called at a later
//! time, and keeps its secrets.

use brmble_proto::control::{ControlMessage, tunnel_frame};
use brmble_proto::*;
use proptest::prelude::*;

use crate::rig::*;

#[derive(Debug, Clone)]
enum Step {
    Wait(u64),
    /// A frame of a known type with any content.
    Frame(u8, Vec<u8>),
    Raw(Vec<u8>),
    Datagram(Vec<u8>),
    /// Correctly encrypted, with any content.
    Encrypted(Vec<u8>),
    Tunnel(Vec<u8>),
    UserState {
        session: u32,
        channel: Option<u32>,
        flags: u8,
    },
    Lose,
    Connect,
    Disconnect,
    Mute(bool),
    Deaf(bool),
    Join(u32),
    Write(bool, u32, String),
    Speak(bool),
    Network {
        uplink: bool,
        downlink: bool,
        reachable: bool,
    },
    NewPort,
}

fn step() -> impl Strategy<Value = Step> {
    let bytes = || prop::collection::vec(any::<u8>(), 0..80);
    prop_oneof![
        8 => (0..40_000u64).prop_map(Step::Wait),
        2 => (0..27u8, bytes()).prop_map(|(kind, content)| Step::Frame(kind, content)),
        1 => bytes().prop_map(Step::Raw),
        2 => bytes().prop_map(Step::Datagram),
        2 => bytes().prop_map(Step::Encrypted),
        2 => bytes().prop_map(Step::Tunnel),
        2 => (0..12u32, prop::option::of(0..5u32), any::<u8>()).prop_map(
            |(session, channel, flags)| Step::UserState { session, channel, flags }
        ),
        1 => Just(Step::Lose),
        2 => Just(Step::Connect),
        1 => Just(Step::Disconnect),
        2 => any::<bool>().prop_map(Step::Mute),
        2 => any::<bool>().prop_map(Step::Deaf),
        2 => (0..5u32).prop_map(Step::Join),
        4 => (any::<bool>(), 0..12u32, ".{0,20}").prop_map(
            |(private, id, text)| Step::Write(private, id, text)
        ),
        6 => any::<bool>().prop_map(Step::Speak),
        2 => any::<[bool; 3]>().prop_map(|[uplink, downlink, reachable]| Step::Network {
            uplink, downlink, reachable
        }),
        1 => Just(Step::NewPort),
    ]
}

fn play(rig: &mut Rig, step: Step) {
    let now = rig.now;
    let session = &mut rig.session;
    match step {
        Step::Wait(milliseconds) => rig.run(ms(milliseconds)),
        Step::Frame(kind, content) => {
            let mut frame = vec![0, kind, 0, 0, 0, content.len() as u8];
            frame.extend(content);
            session.on_tcp(now, &frame);
        }
        Step::Raw(bytes) => session.on_tcp(now, &bytes),
        Step::Datagram(bytes) => session.on_udp(now, &bytes),
        Step::Encrypted(packet) => rig.server_datagram(&packet),
        Step::Tunnel(packet) => session.on_tcp(now, &tunnel_frame(&packet)),
        Step::UserState {
            session: id,
            channel,
            flags,
        } => {
            let ControlMessage::UserState(mut state) = user(id, "somebody", 0) else {
                unreachable!()
            };
            state.channel_id = channel;
            state.mute = Some(flags & 1 != 0);
            state.suppress = Some(flags & 2 != 0);
            state.self_mute = (flags & 4 != 0).then_some(flags & 8 != 0);
            session.on_tcp(now, &ControlMessage::from(state).to_frame());
        }
        Step::Lose => session.on_connection_lost(now),
        Step::Connect => session.connect(now),
        Step::Disconnect => session.disconnect(now),
        Step::Mute(on) => session.set_self_mute(now, on),
        Step::Deaf(on) => session.set_self_deaf(now, on),
        Step::Join(channel) => session.join_channel(now, channel),
        Step::Write(private, id, text) => {
            let target = match private {
                true => TextTarget::User {
                    session: id,
                    hash: None,
                },
                false => TextTarget::Channel(id),
            };
            session.send_text(now, TextId(0), target, &text);
        }
        Step::Speak(last) => {
            rig.speak_packet(last).ok();
        }
        Step::Network {
            uplink,
            downlink,
            reachable,
        } => {
            rig.server.uplink = uplink;
            rig.server.downlink = downlink;
            rig.server.reachable = reachable;
        }
        Step::NewPort => rig.server.client_port += 100,
    }
    rig.settle();
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 400, ..Default::default() })]

    #[test]
    fn session_survives_everything(steps in prop::collection::vec(step(), 1..80)) {
        let mut rig = Rig::new(config());
        rig.connect();
        for step in steps {
            let silent = {
                let voice = rig.session.voice_settings();
                voice.self_mute || voice.self_deaf
            };
            let before = rig.voice_sent();
            let speaking = matches!(step, Step::Speak(_));
            play(&mut rig, step);
            // `run` in the rig checks that every timeout lies in the future.
            prop_assert!(!(silent && speaking && rig.voice_sent() > before));
            if rig.session.own_session().is_none() {
                prop_assert!(rig.session.users().is_empty() || rig.session.next_timeout().is_some());
            }
        }

        // Once the network is fine and the user asks for it, everything works again.
        rig.server.uplink = true;
        rig.server.downlink = true;
        rig.server.reachable = true;
        rig.session.disconnect(rig.now);
        rig.session.join_channel(rig.now, LOBBY);
        rig.session.set_self_deaf(rig.now, false);
        rig.session.set_self_mute(rig.now, false);
        rig.connect();
        rig.run(secs(10));
        prop_assert_eq!(rig.route(), Route::Udp);
        prop_assert_eq!(rig.server.channel, LOBBY);
        prop_assert_eq!(rig.speak(), Ok(()));
        prop_assert!(rig.bob_speaks());
    }
}

#[test]
fn debug_output_hides_secrets() {
    let config = config();
    let text = format!("{config:?}");
    assert!(
        !text.contains("hunter2") && !text.contains("token\""),
        "{text}"
    );

    let mut session = Session::new(config);
    session.connect(secs(1));
    session.on_connected(secs(1), CERTIFICATE);
    let mut outputs = String::new();
    while let Some(output) = session.poll_output() {
        outputs += &format!("{output:?} ");
    }
    assert!(outputs.starts_with("Connect Tcp("), "{outputs}");
    assert!(!outputs.contains("hunter2") && !outputs.contains("104, 117, 110"));
}
