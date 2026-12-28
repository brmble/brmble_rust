//! How things look on the screen.

use std::fmt::Write;
use std::time::Duration;

use brmble_client::call::{LatePacket, ReceivingReport, Report, Times};
use brmble_client::{Snapshot, Time};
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

const ROUNDING: &str =
    "  (p50, p95 and p99 are rounded up: to 0.01 ms, and to 0.25 ms from 2 ms on)";

/// A bit rate for people: "72 kb/s" or "35.2 kb/s".
pub fn kbps(bitrate: u32) -> String {
    match bitrate % 1000 {
        0 => format!("{} kb/s", bitrate / 1000),
        _ => format!("{:.1} kb/s", f64::from(bitrate) / 1000.0),
    }
}

/// What the playout did to have the right delay. None of this is a dropout, and little of it is heard.
pub fn corrected(receiving: &ReceivingReport) -> String {
    let heard = &receiving.counters;
    format!(
        "{} changes of speed, {} samples shorter by playing faster, {} longer by playing slower, {} cut \
         out or repeated, {} taken back before they were played",
        heard.speed_changes, heard.faster, heard.slower, heard.stretched, heard.taken_back
    )
}

/// Where a packet that came too late lost its time. `handed` is when the network thread of the sender
/// got it, if he is here as well. The rhythm is the 10 ms for each number, so a sender who is uneven counts
/// in it as well.
pub fn late(packet: &LatePacket, who: &str, handed: Option<Time>) -> String {
    let ms = |from: Time, to: Time| {
        let ms = (to.as_secs_f64() - from.as_secs_f64()) * 1e3;
        // Not "-0.0".
        if ms.abs() < 0.05 { 0.0 } else { ms }
    };
    let mut text = format!("packet {} of {who} came too late:", packet.sequence);
    if let Some(handed) = handed {
        let _ = write!(text, " {:.1} ms on its way,", ms(handed, packet.arrival));
    }
    let _ = match packet.due.map(|due| ms(due, packet.arrival)) {
        Some(behind) => {
            let side = if behind < 0.0 { "ahead of" } else { "behind" };
            let behind = behind.abs();
            write!(
                text,
                " {behind:.1} ms {side} the rhythm of the second before it,"
            )
        }
        None => write!(text, " none in the second before it to compare with,"),
    };
    let waited = ms(packet.arrival, packet.taken);
    let _ = write!(text, " then {waited:.1} ms here until it was taken");
    text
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
    let copies = |count: u64, what: &str| match count {
        0 => String::new(),
        _ => format!(", {count} of them {what}"),
    };
    line(format!(
        "Sending: {} packets of {} ms in {} utterances, {}{}",
        counters.packets,
        sending.format.frames_per_packet * 10,
        counters.utterances,
        kbps(sending.format.bitrate),
        copies(counters.copies, "with a copy of an older one")
    ));
    line(format!("  from the microphone  {}", sending.microphone));
    line(format!("  until it is encoded  {}", sending.waited));
    line(
        "                       (counted from the microphone too, so it contains the line above)"
            .into(),
    );
    line(format!("  to the network       {}", sending.queued));
    line(format!(
        "  lost: {} samples by the device, {} packets by us, {} utterances broken off",
        counters.lost,
        sending.refused + snapshot.voice_late,
        sending.broken_off
    ));
    let heard = &receiving.counters;
    line(format!(
        "Receiving: {} packets in {} utterances{}",
        heard.packets,
        heard.spurts,
        copies(heard.copies, "first as a copy in a later one")
    ));
    line(format!("  waiting for others   {}", receiving.buffered));
    line(format!("  until it is heard    {}", receiving.loudspeaker));
    line(format!("  work in each round   {}", receiving.round));
    line(ROUNDING.into());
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
    line(format!("  changes of the delay: {}", corrected(receiving)));
    if receiving.unheard > 0 {
        line(format!(
            "  {:.0} of these frames came while there was no loudspeaker, and nobody heard them",
            frames(receiving.unheard)
        ));
    }
    let statistics = &snapshot.statistics;
    let trip = statistics.udp_round_trip.or(statistics.tcp_round_trip);
    let trip = trip.map_or("unknown".into(), |trip| format!("{:.1} ms", ms(trip)));
    line(format!(
        "Network: {:?}, there and back {trip}; {} UDP packets lost on the way to us and {} on the way \
         to the server, voice and pings together",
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
    count(
        heard.copies,
        "packets that came first as a copy in a later one",
    );
    let dropped = listener.statistics.dropped;
    count(dropped.unknown_speaker, "of them from somebody unknown");
    let broken = dropped.malformed + dropped.oversized + dropped.undecryptable;
    count(broken, "of them broken or not to be decrypted");
    count(
        listener.voice_overflow,
        "packets for which the playout thread was too slow",
    );
    count(heard.late, "packets too late");
    count(heard.duplicates, "packets twice or after their copy");
    count(heard.strays, "packets that did not fit");
    count(heard.invalid, "packets that were invalid");
    count(heard.no_room, "packets of too many talkers");
    count(heard.discarded, "packets that came but were never played");
    count(heard.from_fec, "samples repaired from the next packet");
    count(heard.deep + heard.plain, "samples concealed");
    if to.loudspeaker.is_some() {
        count(
            to.receiving.unheard,
            "samples that came while there was no loudspeaker",
        );
    }
    found
}

/// What a check proves. Everything but a call that was heard without any fault is an error, also a
/// call in which nothing was said. `sound` is whether the microphone ever gave anything but zeros.
/// They arrive as well as a voice does, and prove nothing about the microphone.
pub fn verdict(
    faults: &[String],
    from: &Report,
    to: &Report,
    sound: bool,
) -> Result<String, String> {
    let mut faults = faults.to_vec();
    if from.microphone.is_some() && !sound {
        faults.push("the microphone gave no sound, only zeros or nothing".into());
    }
    if !faults.is_empty() {
        return Err(format!("FAILED\n  {}", faults.join("\n  ")));
    }
    let sent = from.sending.counters.packets;
    let why = match (&from.microphone, &to.loudspeaker) {
        (None, _) => "there was no microphone",
        (_, None) => "there was no loudspeaker",
        _ if sent == 0 => "nothing was sent",
        _ => {
            return Ok(format!(
                "good. All {sent} packets were heard in time, and no device lost anything"
            ));
        }
    };
    Err(format!("NOTHING WAS TESTED, because {why}"))
}

/// The delay from the microphone of one user to the loudspeaker of the other, without the network.
pub fn way(from: &Report, to: &Report) -> String {
    let (sending, receiving) = (&from.sending, &to.receiving);
    // Rounds of silence are in the time of the loudspeaker too, but `buffered` needs a packet.
    if receiving.buffered.count == 0 || receiving.loudspeaker.count == 0 {
        return "No delay to tell, because nothing was played".into();
    }
    // What the encoder looks ahead, at every bit rate.
    let ahead = 2.5;
    let packet = f64::from(sending.format.frames_per_packet) * 10.0;
    // `microphone` is a part of `waited`.
    let parts = [
        &sending.waited,
        &sending.queued,
        &receiving.buffered,
        &receiving.loudspeaker,
    ];
    let ours: f64 = parts.iter().map(|part| part.mean).sum();
    let total = packet + ahead + ours;
    let cannot_be = |times: &Times| times.impossible > 0;
    if parts.into_iter().any(cannot_be) {
        return format!(
            "From the microphone to the loudspeaker: NOT MEASURED. It would be {total:.1} ms, but some \
             of the times above cannot be true"
        );
    }
    if cannot_be(&sending.microphone) {
        return format!(
            "From the microphone to the loudspeaker: NOT MEASURED, but more than {total:.1} ms. The \
             microphone says that its sound is younger than it can be, by at least {:.2} ms",
            -sending.microphone.least
        );
    }
    format!(
        "From the microphone to the loudspeaker: {total:.1} ms on average. That is {packet} ms for a \
         packet, {ahead} for the encoder and {ours:.1} for the parts above, without the network and \
         without what the hardware adds before Windows has the sound"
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

        let changes: [Change; 33] = [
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
            |report, _| report.receiving.counters.copies = 7,
            |report, _| report.receiving.counters.late = 7,
            |report, _| report.receiving.counters.duplicates = 7,
            |report, _| report.receiving.counters.strays = 7,
            |report, _| report.receiving.counters.invalid = 7,
            |report, _| report.receiving.counters.no_room = 7,
            |report, _| report.receiving.counters.discarded = 7,
            |report, _| report.receiving.counters.from_fec = 7,
            |report, _| report.receiving.counters.deep = 7,
            |report, _| report.receiving.counters.plain = 7,
            |report, _| report.receiving.unheard = 7,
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
            let number = if index == 32 { "1 " } else { "7 " };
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
    fn only_a_call_that_was_heard_is_good() {
        let (mut report, _) = unused();
        let look = |report: &Report| verdict(&[], report, report, true);
        assert!(look(&report).unwrap_err().contains("nothing was sent"));
        report.sending.counters.packets = 7;
        assert!(look(&report).unwrap().contains("All 7 packets"));
        let faults = ["1 fault".to_owned()];
        assert!(verdict(&faults, &report, &report, true).is_err());
        let zeros = verdict(&[], &report, &report, false).unwrap_err();
        assert!(zeros.contains("FAILED") && zeros.contains("only zeros"));
        let mut without = report.clone();
        without.loudspeaker = None;
        assert!(look(&without).unwrap_err().contains("NOTHING WAS TESTED"));
        report.microphone = None;
        assert!(look(&report).unwrap_err().contains("NOTHING WAS TESTED"));
    }

    /// The time of the microphone is in the sum once, and a sum of times that cannot be is none.
    #[test]
    fn the_delay_is_only_shown_when_it_was_measured() {
        let (mut report, snapshot) = unused();
        let times = |mean| Times {
            count: 9,
            mean,
            ..Times::default()
        };
        // The loudspeaker only had rounds of silence.
        report.receiving.loudspeaker = times(8.0);
        assert!(way(&report, &report).contains("nothing was played"));
        report.sending.microphone = times(3.0);
        report.sending.waited = times(4.0);
        report.sending.queued = times(0.5);
        report.receiving.buffered = times(10.0);
        report.receiving.loudspeaker = times(8.0);
        let shown = way(&report, &report);
        assert!(shown.contains(": 35.0 ms on average"), "{shown}");

        report.sending.microphone.impossible = 1;
        report.sending.microphone.least = -9.9;
        let shown = way(&report, &report);
        assert!(shown.contains("NOT MEASURED, but more than 35.0 ms"));
        assert!(shown.contains("at least 9.90 ms"), "{shown}");
        assert!(super::report(&report, &snapshot).contains("NOT RIGHT, 1 of 9"));

        report.receiving.loudspeaker.impossible = 1;
        let shown = way(&report, &report);
        assert!(
            shown.contains("NOT MEASURED. It would be 35.0 ms"),
            "{shown}"
        );
    }

    #[test]
    fn a_late_packet_says_where_it_lost_its_time() {
        let at = Duration::from_micros;
        let mut packet = LatePacket {
            speaker: 7,
            sequence: 4711,
            due: Some(at(1_000_000)),
            arrival: at(1_023_140),
            taken: at(1_023_400),
        };
        assert_eq!(
            late(&packet, "anna", Some(at(999_500))),
            "packet 4711 of anna came too late: 23.6 ms on its way, 23.1 ms behind the rhythm of the second \
             before it, then 0.3 ms here until it was taken"
        );
        // It followed too soon on those before it. The two clocks can differ by a few microseconds.
        (packet.due, packet.taken) = (Some(at(1_024_640)), at(1_023_130));
        assert_eq!(
            late(&packet, "anna", None),
            "packet 4711 of anna came too late: 1.5 ms ahead of the rhythm of the second before it, then \
             0.0 ms here until it was taken"
        );
        packet.taken = at(1_023_400);
        packet.due = None;
        assert_eq!(
            late(&packet, "anna", None),
            "packet 4711 of anna came too late: none in the second before it to compare with, then 0.3 ms \
             here until it was taken"
        );
    }

    #[test]
    fn names_cannot_steer_the_terminal() {
        assert_eq!(clean("José 中"), "José 中");
        assert_eq!(clean("a\u{1b}[2J\nb\u{202e}c\u{9b}d"), "a?[2J?b?c?d");
        assert_eq!(clean(&"x".repeat(5000)).len(), 200);
    }
}
