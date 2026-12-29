//! What the user typed.

use std::ffi::OsString;
use std::net::ToSocketAddrs;
use std::path::PathBuf;
use std::time::Duration;

use brmble_client::ServerAddress;
use brmble_client::call::{Format, SendCopies, Transmit};
use brmble_device::{DeviceId, Role, Selection};
use lexopt::prelude::*;

pub const HELP: &str = "\
Voice on a Mumble server, without a user interface.

brmble devices
    Lists microphones and loudspeakers. Opens none of them.

brmble talk --server HOST[:PORT] --name NAME DEVICES [OPTIONS]
    Connects and talks.

brmble check --name NAME DEVICES [OPTIONS]
    The whole way from a real microphone to a real loudspeaker, between two users who are both here.
    It only connects to a server on this computer (--server 127.0.0.1:64738), stops by itself after
    30 seconds (--seconds, at most 3600), starts with the key up, and writes no sound to disk. The
    loudspeaker plays silence, unless you add --audible. The output does not tell when there was sound
    in the room, so --mode voice is not possible. It stops early if nothing arrives for 10 seconds, or
    after three minutes in a row with dropouts.

DEVICES
  --microphone ID     from `brmble devices`, or `default`, or `none`
  --loudspeaker ID    the same. No device is ever chosen without being asked for
  --allow-bluetooth   allow the microphone of a Bluetooth headset. That puts the whole headset in
                      the quality of a telephone
  --from FILE         a WAV file instead of a microphone: one channel at 48 kHz
  --to FILE           a WAV file instead of a loudspeaker. No sound card is used with these two

OPTIONS
  --channel NAME      channel to join
  --mode MODE         when to send: `voice` when somebody speaks (default), `key` while the key is
                      down, or `continuous`
  --bitrate N         kb/s of the voice, without overhead; default 72. The server may allow less, and
                      then it says so
  --packet N          length of a packet: 10 (default), 20, 40 or 60 ms
  --copies WHEN       send every packet twice, the second time along with a later one: `never` (default),
                      `loss` while the server misses much of what we send, or `always` for a test.
                      A packet does not get larger, so both have less quality. Listeners with a
                      client that does not know this hear the lower quality, and nothing else changes
  --show-copies       tell what the server says about our packets, about every five seconds, and when
                      copies begin and end by that, also if `--copies` sends none. These lines have
                      times since the start and numbers, and no names or addresses
  --suppress-noise    make steady noise softer in what is sent, such as that of a fan. Clicks of keys
                      stay. It adds 10 ms of delay, and is off without this
  --mute              start muted
  --seconds N         stop after this time
  --identity FILE     PFX without password; default: a new user
  --certificate HEX   SHA-256 of the certificate of the server. Without it any server is trusted,
                      and its certificate is shown

The password of the server comes from the variable BRMBLE_PASSWORD, so that the list of processes
does not show it.

While it runs it reads commands, one per line. An empty line moves the key, or mutes if there is no
key. `help` shows the others.
";

/// The port of Mumble.
const PORT: u16 = 64738;
const CHECK_TIME: Duration = Duration::from_secs(30);
const LONGEST_CHECK: Duration = Duration::from_secs(3600);

pub type Error = Box<dyn std::error::Error>;

#[derive(Debug, PartialEq)]
pub enum Command {
    Help,
    Devices,
    Talk(Box<Options>),
}

impl Options {
    /// Whether the user agreed to the microphone of a Bluetooth headset.
    pub fn allows_bluetooth(&self) -> bool {
        matches!(
            self.sound,
            Sound::Devices {
                allow_bluetooth: true,
                ..
            }
        )
    }
}

#[derive(Debug, PartialEq)]
pub enum Sound {
    /// `None` is a call without that device.
    Devices {
        microphone: Option<Selection>,
        loudspeaker: Option<Selection>,
        allow_bluetooth: bool,
    },
    Files {
        from: Option<PathBuf>,
        to: Option<PathBuf>,
    },
}

#[derive(Debug, PartialEq)]
pub struct Options {
    pub server: ServerAddress,
    pub name: String,
    pub channel: Option<String>,
    pub transmit: Transmit,
    /// The best that we send. The server can make it less.
    pub format: Format,
    pub copies: SendCopies,
    pub show_copies: bool,
    pub suppress_noise: bool,
    pub mute: bool,
    pub sound: Sound,
    pub time: Option<Duration>,
    pub identity: Option<PathBuf>,
    pub certificate: Option<[u8; 32]>,
    /// A second user has the loudspeaker. The process ends at `time`, whatever happens.
    pub check: bool,
    /// What the second user hears can be heard in the room.
    pub audible: bool,
}

/// `None` for a device means that nobody said anything about it.
type Choice = Option<Option<Selection>>;

pub fn parse(arguments: impl IntoIterator<Item = OsString>) -> Result<Command, Error> {
    let mut arguments = lexopt::Parser::from_args(arguments);
    let check = match arguments.next()? {
        None | Some(Short('h') | Long("help")) => return Ok(Command::Help),
        Some(Value(word)) if word == "help" => return Ok(Command::Help),
        Some(Value(word)) if word == "devices" => {
            return match arguments.next()? {
                None => Ok(Command::Devices),
                Some(other) => Err(other.unexpected().into()),
            };
        }
        Some(Value(word)) if word == "talk" => false,
        Some(Value(word)) if word == "check" => true,
        Some(other) => return Err(other.unexpected().into()),
    };

    let (mut server, mut name, mut channel) = (None, None, None);
    let (mut microphone, mut loudspeaker): (Choice, Choice) = (None, None);
    let (mut from, mut to) = (None, None);
    let mut transmit = None;
    let mut format = Format::default();
    let mut copies = SendCopies::default();
    let (mut time, mut identity, mut certificate) = (None, None, None);
    let (mut mute, mut allow_bluetooth, mut audible) = (false, false, false);
    let (mut suppress_noise, mut show_copies) = (false, false);
    while let Some(argument) = arguments.next()? {
        match argument {
            Long("server") => server = Some(parse_server(&arguments.value()?.string()?)?),
            Long("name") => name = Some(arguments.value()?.string()?),
            Long("channel") => channel = Some(arguments.value()?.string()?),
            Long("microphone") => {
                microphone = Some(parse_device(arguments.value()?.string()?));
            }
            Long("loudspeaker") => {
                loudspeaker = Some(parse_device(arguments.value()?.string()?));
            }
            Long("allow-bluetooth") => allow_bluetooth = true,
            Long("from") if !check => from = Some(PathBuf::from(arguments.value()?)),
            Long("to") if !check => to = Some(PathBuf::from(arguments.value()?)),
            Long("mode") => transmit = Some(parse_mode(&arguments.value()?.string()?, check)?),
            Long("bitrate") => format.bitrate = parse_bitrate(&arguments.value()?.string()?)?,
            Long("packet") => {
                format.frames_per_packet = parse_packet(&arguments.value()?.string()?)?;
            }
            Long("copies") => copies = parse_copies(&arguments.value()?.string()?)?,
            Long("show-copies") => show_copies = true,
            Long("suppress-noise") => suppress_noise = true,
            Long("mute") => mute = true,
            Long("audible") if check => audible = true,
            Long("seconds") => {
                time = Some(Duration::try_from_secs_f64(arguments.value()?.parse()?)?);
            }
            Long("identity") => identity = Some(PathBuf::from(arguments.value()?)),
            Long("certificate") => {
                certificate = Some(parse_certificate(&arguments.value()?.string()?)?);
            }
            Short('h') | Long("help") => return Ok(Command::Help),
            other => return Err(other.unexpected().into()),
        }
    }

    let possible = format.possible();
    if possible != format {
        return Err(format!(
            "packets of {} ms have room for {} kb/s at most",
            format.frames_per_packet * 10,
            possible.bitrate / 1000
        )
        .into());
    }
    if copies != SendCopies::Never && format.against_loss() == format {
        return Err("--copies only goes with the usual --bitrate and --packet".into());
    }
    let sound = match (microphone, loudspeaker) {
        (None, None) if from.is_some() || to.is_some() => Sound::Files { from, to },
        (Some(microphone), Some(loudspeaker)) if from.is_none() && to.is_none() => Sound::Devices {
            microphone,
            loudspeaker,
            allow_bluetooth,
        },
        (Some(_), Some(_)) => return Err("files and devices do not go together".into()),
        _ => {
            return Err(
                "say which --microphone and which --loudspeaker, `none` if you want none".into(),
            );
        }
    };
    let mut options = Options {
        server: match server {
            Some(server) => server,
            None if check => parse_server("127.0.0.1")?,
            None => return Err("--server is missing".into()),
        },
        name: name.ok_or("--name is missing")?,
        channel,
        transmit: transmit.unwrap_or(match check {
            true => Transmit::PushToTalk,
            false => Transmit::VoiceActivation,
        }),
        format,
        copies,
        show_copies,
        suppress_noise,
        mute,
        sound,
        time,
        identity,
        certificate,
        check,
        audible,
    };
    if check {
        let time = options.time.unwrap_or(CHECK_TIME);
        if time > LONGEST_CHECK {
            return Err("a check takes at most 3600 seconds".into());
        }
        options.time = Some(time);
        options.server = only_here(&options.server)?;
    }
    Ok(Command::Talk(Box::new(options)))
}

fn parse_server(text: &str) -> Result<ServerAddress, Error> {
    // An IPv6 address has colons of its own, and needs brackets before a port.
    let (host, port) = match text.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => (host, port.parse()?),
        _ => (text, PORT),
    };
    let host = host.trim_matches(['[', ']']);
    if host.is_empty() {
        return Err("the server has no name".into());
    }
    Ok(ServerAddress {
        host: host.into(),
        port,
    })
}

/// The same server by its address, if it is on this computer. Otherwise nothing may connect to it.
fn only_here(server: &ServerAddress) -> Result<ServerAddress, Error> {
    let addresses = (server.host.as_str(), server.port).to_socket_addrs()?;
    let addresses: Vec<_> = addresses.map(|address| address.ip()).collect();
    match addresses.first() {
        // The address and not the name, which could mean something else a moment later.
        Some(first) if addresses.iter().all(|address| address.is_loopback()) => Ok(ServerAddress {
            host: first.to_string(),
            port: server.port,
        }),
        _ => Err(format!("{server} is not on this computer, and `check` goes nowhere else").into()),
    }
}

fn parse_device(text: String) -> Option<Selection> {
    match text.as_str() {
        "none" => None,
        "default" => Some(Selection::Default(Role::Voice)),
        _ => Some(Selection::Fixed(DeviceId(text))),
    }
}

pub fn parse_mode(text: &str, check: bool) -> Result<Transmit, Error> {
    match text {
        "voice" if check => {
            Err("`check` would tell when there was sound in the room with `voice`".into())
        }
        "voice" => Ok(Transmit::VoiceActivation),
        "key" => Ok(Transmit::PushToTalk),
        "continuous" => Ok(Transmit::Continuous),
        _ => Err("the mode is `voice`, `key` or `continuous`".into()),
    }
}

/// In bits per second. What Opus can do, so that nobody measures something else than was asked for.
fn parse_copies(text: &str) -> Result<SendCopies, Error> {
    match text {
        "never" => Ok(SendCopies::Never),
        "loss" => Ok(SendCopies::AgainstLoss),
        "always" => Ok(SendCopies::Always),
        _ => Err("--copies is never, loss or always".into()),
    }
}

fn parse_bitrate(text: &str) -> Result<u32, Error> {
    match text.parse() {
        Ok(kilobits @ 8..=510) => Ok(kilobits * 1000),
        _ => Err("the bit rate is a whole number from 8 to 510, in kb/s".into()),
    }
}

/// In units of 10 ms.
fn parse_packet(text: &str) -> Result<u32, Error> {
    match text {
        "10" => Ok(1),
        "20" => Ok(2),
        "40" => Ok(4),
        "60" => Ok(6),
        _ => Err("a packet is 10, 20, 40 or 60 ms long".into()),
    }
}

fn parse_certificate(text: &str) -> Result<[u8; 32], Error> {
    let digits: Vec<u32> = text
        .chars()
        .filter(|character| *character != ':')
        .map(|character| character.to_digit(16).ok_or("not a hexadecimal number"))
        .collect::<Result<_, _>>()?;
    let (pairs, rest) = digits.as_chunks::<2>();
    let bytes: Vec<u8> = pairs.iter().map(|[a, b]| (a * 16 + b) as u8).collect();
    match (<[u8; 32]>::try_from(bytes), rest) {
        (Ok(bytes), []) => Ok(bytes),
        _ => Err("a certificate has 64 hexadecimal digits".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(OsString::from)).map_err(|error| error.to_string())
    }

    fn options(line: &str) -> Options {
        match read(line) {
            Ok(Command::Talk(options)) => *options,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn no_device_is_used_without_being_asked_for() {
        for line in [
            "talk --server a --name b",
            "talk --server a --name b --microphone default",
            "talk --server a --name b --loudspeaker none",
            "talk --server a --name b --from x.wav --loudspeaker default",
            "talk --server a --name b --from x.wav --microphone none --loudspeaker none",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
        let line = "talk --server a --name b --microphone default --loudspeaker none";
        let expected = Sound::Devices {
            microphone: Some(Selection::Default(Role::Voice)),
            loudspeaker: None,
            allow_bluetooth: false,
        };
        assert_eq!(options(line).sound, expected);
        let files = Sound::Files {
            from: Some("x.wav".into()),
            to: None,
        };
        assert_eq!(
            options("talk --server a --name b --from x.wav").sound,
            files
        );
    }

    #[test]
    fn a_check_stays_on_this_computer_and_ends() {
        let devices = "--name b --microphone default --loudspeaker none";
        let check = options(&format!("check {devices}"));
        assert!(check.check);
        assert_eq!(check.server.to_string(), "127.0.0.1:64738");
        assert_eq!(check.time, Some(CHECK_TIME));
        assert_eq!(check.transmit, Transmit::PushToTalk);
        let check = options(&format!("check {devices} --server [::1]:5 --seconds 3600"));
        assert_eq!(check.server.to_string(), "[::1]:5");
        assert!(!check.audible);

        for wrong in [
            "--server 192.0.2.1",
            "--server 192.0.2.1:64738",
            "--server 0.0.0.0",
            "--server [2001:db8::1]:64738",
            "--seconds 3601",
            "--seconds inf",
            "--mode voice",
            "--from x.wav",
            "--to x.wav",
        ] {
            assert!(
                read(&format!("check {devices} {wrong}")).is_err(),
                "{wrong}"
            );
        }
    }

    #[test]
    fn only_a_format_that_the_encoder_makes_is_taken() {
        let talk = "talk --server a --name b --from x.wav";
        assert_eq!(options(talk).format, Format::default());
        for (line, bitrate, frames_per_packet) in [
            ("--bitrate 40", 40_000, 1),
            ("--packet 20", 72_000, 2),
            ("--bitrate 8 --packet 60", 8_000, 6),
            ("--packet 60 --bitrate 128", 128_000, 6),
            ("--bitrate 510", 510_000, 1),
        ] {
            let expected = Format {
                bitrate,
                frames_per_packet,
                copies: false,
            };
            assert_eq!(options(&format!("{talk} {line}")).format, expected);
        }
        for wrong in [
            "--bitrate 7",
            "--bitrate 511",
            "--bitrate 40000",
            "--bitrate 40.5",
            "--bitrate -40",
            "--packet 1",
            "--packet 30",
            "--packet 129 --bitrate 60",
            "--packet 60 --bitrate 129",
            "--bitrate 510 --packet 20",
        ] {
            assert!(read(&format!("{talk} {wrong}")).is_err(), "{wrong}");
        }
        let error = read(&format!("{talk} --bitrate 200 --packet 40")).unwrap_err();
        assert_eq!(error, "packets of 40 ms have room for 192 kb/s at most");
    }

    #[test]
    fn copies_are_only_sent_if_asked_for() {
        let talk = "talk --server a --name b --from x.wav";
        assert_eq!(options(talk).copies, SendCopies::Never);
        for (word, copies) in [
            ("never", SendCopies::Never),
            ("loss", SendCopies::AgainstLoss),
            ("always", SendCopies::Always),
        ] {
            assert_eq!(options(&format!("{talk} --copies {word}")).copies, copies);
        }
        for wrong in [
            "--copies",
            "--copies yes",
            "--copies loss --bitrate 64",
            "--packet 20 --copies always",
        ] {
            assert!(read(&format!("{talk} {wrong}")).is_err(), "{wrong}");
        }
        assert!(read(&format!("{talk} --copies never --bitrate 64")).is_ok());
    }

    #[test]
    fn noise_is_only_suppressed_if_asked_for() {
        let talk = "talk --server a --name b --from x.wav";
        assert!(!options(talk).suppress_noise);
        assert!(options(&format!("{talk} --suppress-noise")).suppress_noise);
        assert!(!options(talk).show_copies);
        assert!(options(&format!("{talk} --show-copies")).show_copies);
        assert!(read(&format!("{talk} --suppress-noise=yes")).is_err());
    }

    #[test]
    fn servers_and_certificates_are_read() {
        let server = |text| parse_server(text).map(|server| (server.host, server.port));
        assert_eq!(server("a.example").unwrap(), ("a.example".into(), PORT));
        assert_eq!(server("a.example:5").unwrap(), ("a.example".into(), 5));
        assert_eq!(server("[::1]:5").unwrap(), ("::1".into(), 5));
        assert_eq!(server("[::1]").unwrap(), ("::1".into(), PORT));
        assert_eq!(server("::1").unwrap(), ("::1".into(), PORT));
        assert!(server("a:99999").is_err() && server(":5").is_err());

        let hex = "0f".repeat(32);
        assert_eq!(parse_certificate(&hex).unwrap(), [15; 32]);
        let with_colons = vec!["0F"; 32].join(":");
        assert_eq!(parse_certificate(&with_colons).unwrap(), [15; 32]);
        for wrong in ["", "0f", "zz", &hex[1..], &format!("{hex}0")] {
            assert!(parse_certificate(wrong).is_err(), "{wrong}");
        }
    }
}
