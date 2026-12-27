//! How things look on the screen.

use std::fmt::Write;
use std::time::Duration;

use brmble_client::Snapshot;
use brmble_client::call::Report;
use brmble_device::{Stats, Status};

/// Text from the network or a device, without anything that could steer the terminal.
pub fn clean(text: &str) -> String {
    let safe = |character: char| match character {
        character if character.is_control() => '?',
        // These change the direction of the text around them.
        '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => '?',
        character => character,
    };
    text.chars().take(200).map(safe).collect()
}

/// All delays and counters.
pub fn report(report: &Report, snapshot: &Snapshot) -> String {
    let mut text = String::new();
    let (sending, receiving) = (&report.sending, &report.receiving);
    let counters = &sending.counters;
    let mut line = |line: String| {
        text.push_str(&line);
        text.push('\n');
    };
    line(format!(
        "Sending: {} packets of {} ms in {} utterances, {} kb/s",
        counters.packets,
        sending.format.frames_per_packet * 10,
        counters.utterances,
        sending.format.bitrate / 1000
    ));
    line(format!("  from the microphone  {}", sending.microphone));
    line(format!("  waiting, encoding    {}", sending.waited));
    line(format!("  to the network       {}", sending.queued));
    line(format!(
        "  lost: {} samples by the device, {} packets by us, {} utterances broken off",
        counters.lost,
        sending.refused + snapshot.voice_late,
        sending.broken_off
    ));
    let heard = &receiving.counters;
    line(format!(
        "Receiving: {} packets in {} utterances",
        heard.packets, heard.spurts
    ));
    line(format!("  waiting for others   {}", receiving.buffered));
    line(format!("  until it is heard    {}", receiving.loudspeaker));
    line(format!("  work in each round   {}", receiving.round));
    let frames = |samples: u64| samples as f64 / 480.0;
    line(format!(
        "  frames of 10 ms: {:.0} from packets, {:.1} repaired from the next one, {:.1} concealed \
         ({:.1} of them deep)",
        frames(heard.from_packets),
        frames(heard.from_fec),
        frames(heard.deep + heard.plain),
        frames(heard.deep)
    ));
    line(format!(
        "  packets: {} late, {} twice, {} strays, {} invalid, {} never played, {} without room",
        heard.late,
        heard.duplicates,
        heard.strays,
        heard.invalid,
        heard.discarded + snapshot.voice_overflow,
        heard.no_room
    ));
    let statistics = &snapshot.statistics;
    let trip = statistics.udp_round_trip.or(statistics.tcp_round_trip);
    let trip = trip.map_or("unknown".into(), |trip| format!("{:.1} ms", ms(trip)));
    line(format!(
        "Network: {:?}, there and back {trip}; {} packets lost to us, {} to the server",
        statistics.route, statistics.received.lost, statistics.received_by_server.lost
    ));
    for (name, device) in [
        ("Microphone", &report.microphone),
        ("Loudspeaker", &report.loudspeaker),
    ] {
        if let Some((status, stats)) = device {
            line(format!("{name}: {}", self::device(status, stats)));
        }
    }
    text
}

/// Everything that went wrong on the way from one user to the other, each with its number. Empty only
/// if every sample got there in time. `interrupted` counts what the user should have sent but did not.
pub fn faults(
    (from, sender): (&Report, &Snapshot),
    (to, listener): (&Report, &Snapshot),
    interrupted: u64,
    reconnects: u64,
) -> Vec<String> {
    let mut found = vec![];
    let mut count = |number: u64, what: &str| {
        if number > 0 {
            found.push(format!("{number} {what}"));
        }
    };
    for (name, device) in [
        ("microphone", &from.microphone),
        ("loudspeaker", &to.loudspeaker),
    ] {
        let Some((status, stats)) = device else {
            continue;
        };
        count(
            stats.late,
            &format!("times the {name} got its sound too late from Windows"),
        );
        count(
            stats.starved,
            &format!("frames of silence for that at the {name}"),
        );
        count(stats.gaps, &format!("gaps in the {name}"));
        count(stats.lost, &format!("frames lost in them at the {name}"));
        count(
            stats.underruns,
            &format!("times that our sound for the {name} was late"),
        );
        count(
            stats.missed,
            &format!("frames of silence for that at the {name}"),
        );
        count(
            stats.dropped,
            &format!("frames of the {name} that we did not read in time"),
        );
        count(
            stats.opened.saturating_sub(1),
            &format!("times the {name} was opened again"),
        );
        let away = !matches!(status, Status::Running(_));
        count(away.into(), &format!("{name} that does not run at the end"));
    }

    let (sending, heard) = (&from.sending, &to.receiving.counters);
    count(
        sending.counters.lost,
        "samples missing between the microphone and the encoder",
    );
    count(
        sending.counters.failed,
        "packets that the encoder did not make",
    );
    count(
        sending.refused,
        "packets for which the network thread was too slow",
    );
    count(sending.broken_off, "utterances broken off");
    count(interrupted, "times that sending stopped by itself");
    count(
        sender.voice_late,
        "packets that waited too long for the tunnel",
    );
    count(
        sender.voice_rejected,
        "packets sent while voice was not possible",
    );
    count(reconnects, "times that a connection was lost");
    let refused = heard.late + heard.strays + heard.invalid + heard.no_room;
    let gone = sending
        .counters
        .packets
        .saturating_sub(heard.packets + refused);
    count(gone, "packets that never reached the other user");
    let dropped = listener.statistics.dropped;
    count(dropped.unknown_speaker, "of them from somebody unknown");
    let broken = dropped.malformed + dropped.oversized + dropped.undecryptable;
    count(broken, "of them broken or not to be decrypted");
    count(
        listener.voice_overflow,
        "packets for which the playout thread was too slow",
    );
    count(heard.late, "packets too late");
    count(heard.duplicates, "packets twice");
    count(heard.strays, "packets that did not fit");
    count(heard.invalid, "packets that were invalid");
    count(heard.no_room, "packets of too many talkers");
    count(heard.discarded, "packets that came but were never played");
    count(heard.from_fec, "samples repaired from the next packet");
    count(heard.deep + heard.plain, "samples concealed");
    found
}

/// The delay from the microphone of one user to the loudspeaker of the other, without the network.
pub fn way(from: &Report, to: &Report) -> String {
    let (sending, receiving) = (&from.sending, &to.receiving);
    if receiving.loudspeaker.count == 0 {
        return "No delay to tell, because nothing was played".into();
    }
    // What the encoder looks ahead: less for a high bit rate, because then it only has one mode.
    let ahead = if sending.format.bitrate >= 64_000 {
        2.5
    } else {
        6.5
    };
    let packet = f64::from(sending.format.frames_per_packet) * 10.0;
    let parts = [
        sending.microphone.mean,
        sending.waited.mean,
        sending.queued.mean,
        receiving.buffered.mean,
        receiving.loudspeaker.mean,
    ];
    let ours: f64 = parts.into_iter().map(ms).sum();
    format!(
        "From the microphone to the loudspeaker: {:.1} ms on average. That is {packet} ms for a packet, \
         {ahead} for the encoder and {ours:.1} for all parts above, without the network and without \
         what the hardware adds before Windows has the sound",
        packet + ahead + ours
    )
}

fn device(status: &Status, stats: &Stats) -> String {
    let mut text = match status {
        Status::Running(info) => format!(
            "{} frames of {} Hz at a time ({:.1} ms), {:.1} ms to the outside",
            info.period,
            info.rate,
            ms(info.time(info.period as usize)),
            ms(info.latency)
        ),
        Status::Stopped { why, .. } => format!("no sound, {why}"),
        Status::Starting => "starting".into(),
        Status::Closed => "closed".into(),
    };
    let _ = match stats.is_clean() {
        true => write!(text, "; no dropouts"),
        false => write!(
            text,
            "; DROPOUTS: device late {} times ({} frames), sound late {} times ({} frames), \
             recording lost {} times ({} frames), {} frames not read",
            stats.late,
            stats.starved,
            stats.underruns,
            stats.missed,
            stats.gaps,
            stats.lost,
            stats.dropped
        ),
    };
    if stats.slowest > Duration::ZERO {
        let _ = write!(text, "; slowest round {:.1} ms", ms(stats.slowest));
    }
    text
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1e3
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use brmble_client::call::{Call, CallConfig};
    use brmble_client::{
        ClientConfig, Credentials, Identity, ServerAddress, TransmitMode, VoiceSettings,
    };
    use brmble_device::Direction;
    use brmble_device::fake::{Fake, Spec};

    use super::*;

    /// Of a call that opened its devices and did nothing else.
    fn unused() -> (Report, Snapshot) {
        let fake = Fake::new(1);
        let _clock = fake.follow_real_time().unwrap();
        for (direction, name) in [
            (Direction::Capture, "microphone"),
            (Direction::Playback, "speaker"),
        ] {
            let device = fake.add(direction, name, Spec::default());
            fake.set_default(direction, Some(&device));
        }
        let client = ClientConfig {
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
        };
        let started = Call::start(Arc::clone(&fake) as _, client, CallConfig::default()).unwrap();
        let runs =
            |device: &Option<(Status, Stats)>| matches!(device, Some((Status::Running(_), _)));
        let mut report = started.call.report();
        while !runs(&report.microphone) || !runs(&report.loudspeaker) {
            thread::sleep(Duration::from_millis(5));
            report = started.call.report();
        }
        // This computer can be busy, and that is not what these tests are about.
        for (_, stats) in [&mut report.microphone, &mut report.loudspeaker]
            .into_iter()
            .flatten()
        {
            *stats = Stats {
                opened: 1,
                ..Stats::default()
            };
        }
        report.sending.counters = Default::default();
        report.receiving.counters = Default::default();
        (report, started.call.client().snapshot())
    }

    #[test]
    fn every_fault_makes_a_check_fail_and_is_named() {
        type Change = fn(&mut Report, &mut Snapshot);
        fn microphone(report: &mut Report) -> &mut Stats {
            &mut report.microphone.as_mut().unwrap().1
        }
        fn loudspeaker(report: &mut Report) -> &mut Stats {
            &mut report.loudspeaker.as_mut().unwrap().1
        }
        let (report, snapshot) = unused();
        let look = |report: &Report, snapshot: &Snapshot| {
            faults((report, snapshot), (report, snapshot), 0, 0)
        };
        assert_eq!(look(&report, &snapshot), [""; 0]);

        let changes: [Change; 31] = [
            |report, _| microphone(report).gaps = 7,
            |report, _| microphone(report).lost = 7,
            |report, _| microphone(report).dropped = 7,
            |report, _| microphone(report).opened = 8,
            |report, _| loudspeaker(report).late = 7,
            |report, _| loudspeaker(report).starved = 7,
            |report, _| loudspeaker(report).underruns = 7,
            |report, _| loudspeaker(report).missed = 7,
            |report, _| loudspeaker(report).opened = 8,
            |report, _| report.sending.counters.lost = 7,
            |report, _| report.sending.counters.failed = 7,
            |report, _| report.sending.counters.packets = 7,
            |report, _| report.sending.refused = 7,
            |report, _| report.sending.broken_off = 7,
            |report, _| report.receiving.counters.late = 7,
            |report, _| report.receiving.counters.duplicates = 7,
            |report, _| report.receiving.counters.strays = 7,
            |report, _| report.receiving.counters.invalid = 7,
            |report, _| report.receiving.counters.no_room = 7,
            |report, _| report.receiving.counters.discarded = 7,
            |report, _| report.receiving.counters.from_fec = 7,
            |report, _| report.receiving.counters.deep = 7,
            |report, _| report.receiving.counters.plain = 7,
            |_, snapshot| snapshot.voice_late = 7,
            |_, snapshot| snapshot.voice_rejected = 7,
            |_, snapshot| snapshot.voice_overflow = 7,
            |_, snapshot| snapshot.statistics.dropped.malformed = 7,
            |_, snapshot| snapshot.statistics.dropped.oversized = 7,
            |_, snapshot| snapshot.statistics.dropped.undecryptable = 7,
            |_, snapshot| snapshot.statistics.dropped.unknown_speaker = 7,
            |report, _| report.loudspeaker.as_mut().unwrap().0 = Status::Closed,
        ];
        for (index, change) in changes.into_iter().enumerate() {
            let (mut report, mut snapshot) = (report.clone(), snapshot.clone());
            change(&mut report, &mut snapshot);
            let found = look(&report, &snapshot);
            let number = if index == 30 { "1 " } else { "7 " };
            assert!(
                found.len() == 1 && found[0].starts_with(number),
                "{index}: {found:?}"
            );
        }
        let pair = (&report, &snapshot);
        assert_eq!(faults(pair, pair, 7, 0).len(), 1);
        assert_eq!(faults(pair, pair, 0, 7).len(), 1);
    }

    #[test]
    fn names_cannot_steer_the_terminal() {
        assert_eq!(clean("José 中"), "José 中");
        assert_eq!(clean("a\u{1b}[2J\nb\u{202e}c\u{9b}d"), "a?[2J?b?c?d");
        assert_eq!(clean(&"x".repeat(5000)).len(), 200);
    }
}
