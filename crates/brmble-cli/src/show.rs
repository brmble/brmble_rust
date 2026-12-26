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
    use super::*;

    #[test]
    fn names_cannot_steer_the_terminal() {
        assert_eq!(clean("José 中"), "José 中");
        assert_eq!(clean("a\u{1b}[2J\nb\u{202e}c\u{9b}d"), "a?[2J?b?c?d");
        assert_eq!(clean(&"x".repeat(5000)).len(), 200);
    }
}
