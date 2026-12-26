//! Command line of the headless peer, see `brmble_testkit::peer`.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::process::ExitCode;
use std::time::Duration;

use brmble_client::{
    ClientConfig, Credentials, Identity, ServerAddress, TransmitMode, VoiceSettings,
};
use brmble_testkit::peer::{self, PeerConfig, Record};
use lexopt::prelude::*;

const HELP: &str = "\
A user without a screen: sends Opus packets at exact times and records what it hears.

brmble-peer --server HOST:PORT --name NAME [OPTIONS]

  --channel NAME      channel to join
  --wait-for NAME     start when this user is in the channel; may be repeated
  --send FILE         packets to send, one JSON object per line:
                      {\"at_us\": 0, \"sequence\": 0, \"last\": false, \"opus\": \"hex\"}
  --record FILE       where to write what happens, one JSON object per line
  --duration SECONDS  time from start to end; default: one second after the last packet
  --mute              be muted
  --identity FILE     PFX without password; default: a new user

The password of the server comes from the variable BRMBLE_PASSWORD, so that the list of processes
does not show it. Prints one line when everything is ready and the first packet is about to leave.
";

type Error = Box<dyn std::error::Error>;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("brmble-peer: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Error> {
    let mut server = None;
    let mut name = None;
    let mut channel = None;
    let mut wait_for = Vec::new();
    let mut packets = Vec::new();
    let mut output: Box<dyn Write> = Box::new(io::sink());
    let mut duration = None;
    let mut mute = false;
    let mut identity = None;

    let mut arguments = lexopt::Parser::from_env();
    while let Some(argument) = arguments.next()? {
        match argument {
            Long("server") => server = Some(parse_server(&arguments.value()?.string()?)?),
            Long("name") => name = Some(arguments.value()?.string()?),
            Long("channel") => channel = Some(arguments.value()?.string()?),
            Long("wait-for") => wait_for.push(arguments.value()?.string()?),
            Long("send") => {
                packets = peer::read_packets(BufReader::new(File::open(arguments.value()?)?))?;
            }
            Long("record") => {
                output = Box::new(BufWriter::new(File::create(arguments.value()?)?));
            }
            Long("duration") => duration = Some(arguments.value()?.parse()?),
            Long("mute") => mute = true,
            Long("identity") => {
                let file = fs::read(arguments.value()?)?;
                identity = Some(Identity::from_pfx(&file, "")?);
            }
            Short('h') | Long("help") => {
                print!("{HELP}");
                return Ok(());
            }
            other => return Err(other.unexpected().into()),
        }
    }

    let last = packets.last().map_or(0, |packet| packet.at_us);
    let config = PeerConfig {
        client: ClientConfig {
            server: server.ok_or("--server is missing")?,
            identity: match identity {
                Some(identity) => identity,
                None => Identity::create()?,
            },
            credentials: Credentials {
                username: name.ok_or("--name is missing")?,
                password: std::env::var("BRMBLE_PASSWORD").ok(),
                tokens: vec![],
            },
            // A server for a test is new every time.
            certificate: None,
            release: format!("brmble-peer {}", env!("CARGO_PKG_VERSION")),
            voice: VoiceSettings {
                self_mute: mute,
                self_deaf: false,
                transmit_mode: TransmitMode::Continuous,
                channel: None,
            },
        },
        channel,
        wait_for,
        duration: match duration {
            Some(seconds) => Duration::try_from_secs_f64(seconds)?,
            None => Duration::from_micros(last) + Duration::from_secs(1),
        },
    };
    peer::run(config, packets, &mut |record| {
        serde_json::to_writer(&mut output, &record)?;
        output.write_all(b"\n")?;
        if let Record::Start { .. } = record {
            println!("{}", serde_json::to_string(&record)?);
        }
        Ok(())
    })?;
    output.flush()?;
    Ok(())
}

fn parse_server(text: &str) -> Result<ServerAddress, Error> {
    let (host, port) = text.rsplit_once(':').ok_or("--server needs a port")?;
    Ok(ServerAddress {
        host: host.trim_matches(['[', ']']).into(),
        port: port.parse()?,
    })
}
