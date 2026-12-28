//! The packets of a call with the switch for copies, and the same packets without the copies in them.
//! `compare/decoders.py` gives both to other versions of libopus.
//!
//! `cargo run --release -p brmble-testkit --example two_ways -- SPEECH.wav TRACE.json PACKETS.txt`
//!
//! One line for each packet: its number in units of 10 ms, whether it arrived, and its bytes with and without the copy.

use std::error::Error;
use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

use brmble_engine::codec::copies::{MAX_OPENED, Opened};
use brmble_engine::codec::{Application, EncoderConfig};
use brmble_testkit::network::Network;
use brmble_testkit::sim::{Live, Speech, When, read_wav};
use brmble_testkit::trace::Trace;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [speech, trace, packets] = arguments.as_slice() else {
        return Err("SPEECH.wav TRACE.json PACKETS.txt".into());
    };
    let speech = read_wav(Path::new(speech))?;
    let length = Duration::from_millis(speech.len() as u64 / 48);
    let network = Network::new(&Trace::read(Path::new(trace))?, 0)?;
    let mut said = Speech::new(speech, length);
    said.voice_activity = true;
    said.config = EncoderConfig {
        application: Application::LowDelay,
        ..EncoderConfig::mumble(72_000)
    };
    let live = Live::talk(&said, 1, &network, None, When::Switch)?;
    let mut text = String::new();
    let mut room = [0; MAX_OPENED];
    for packet in &live.talkers[0].packets {
        let came = !network.decide(packet.sent.as_micros() as i64).lost;
        let without = match Opened::of(&packet.opus) {
            Some(opened) => opened.carrier(&mut room).ok_or("a packet is too large")?,
            None => &packet.opus,
        };
        let (with, without) = (hex(&packet.opus), hex(without));
        let came = u8::from(came);
        writeln!(text, "{} {came} {with} {without}", packet.sequence)?;
    }
    std::fs::write(packets, text)?;
    Ok(())
}
