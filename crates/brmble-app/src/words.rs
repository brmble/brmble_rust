//! What the window says when something goes wrong, and how it shows text from the network.

use brmble_client::{ConnectionError, OfflineReason, RejectType, ServerAddress};
use time::{OffsetDateTime, UtcOffset};

/// The port of Mumble.
pub const PORT: u16 = 64738;

/// Longer text from the network is cut. Nobody reads more than this in a window, and the window lays
/// it out again for every picture.
const LONGEST: usize = 4000;

/// Text from the network as the window may show it: on one line, without control characters and
/// without characters that change the order of the text around it, and not endless.
pub fn clean(text: &str) -> String {
    let letters = text
        .chars()
        .map(|letter| if letter.is_whitespace() { ' ' } else { letter })
        .filter(|letter| !letter.is_control() && !turns(*letter))
        .skip_while(|letter| *letter == ' ');
    let text: String = letters.take(LONGEST + 1).collect();
    start(text.trim_end(), LONGEST)
}

/// The first letters of a text, with a sign that there is more.
pub fn start(text: &str, letters: usize) -> String {
    match text.char_indices().nth(letters) {
        Some((end, _)) => format!("{}\u{2026}", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// Whether both are the address of one server, although somebody typed them in another way.
pub fn same_server(one: &str, other: &str) -> bool {
    one.trim() == other.trim()
        || matches!((address(one), address(other)), (Ok(one), Ok(other)) if one == other)
}

/// When something was written, for people. Both times are in milliseconds since 1970, and `zone` tells what the
/// clock of the user is ahead at such a time. Empty for a time that no calendar has.
pub fn when(at: u64, now: u64, zone: impl Fn(OffsetDateTime) -> UtcOffset) -> String {
    let here = |time: u64| {
        let time = i64::try_from(time / 1000).ok()?;
        let time = OffsetDateTime::from_unix_timestamp(time).ok()?;
        time.checked_to_offset(zone(time))
    };
    let (Some(at), Some(now)) = (here(at), here(now)) else {
        return String::new();
    };
    let clock = format!("{:02}:{:02}", at.hour(), at.minute());
    if at.date() == now.date() {
        clock
    } else if Some(at.date()) == now.date().previous_day() {
        format!("yesterday {clock}")
    } else if at.year() == now.year() {
        format!("{} {} {clock}", at.day(), at.month())
    } else {
        format!("{} {} {}, {clock}", at.day(), at.month(), at.year())
    }
}

/// With a large first letter: "F13", "Space", "A".
pub fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(letters).collect()
    })
}

/// Marks, embeddings, overrides and isolates for the direction of writing, and the byte order mark.
fn turns(letter: char) -> bool {
    matches!(
        letter,
        '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            | '\u{feff}'
    )
}

/// Why there is no connection.
#[derive(Debug, Clone, PartialEq)]
pub struct Offline {
    pub reason: OfflineReason,
    /// What went wrong underneath, if the reason is [`OfflineReason::ConnectionLost`].
    pub error: Option<ConnectionError>,
}

impl Offline {
    /// In one short sentence.
    pub fn title(&self) -> &'static str {
        match &self.reason {
            OfflineReason::Requested => "Disconnected",
            OfflineReason::CertificateChanged { .. } => "The server has another certificate",
            OfflineReason::Rejected { kind, .. } => match kind {
                RejectType::None => "The server refused the connection",
                RejectType::WrongVersion => "The server does not work with this version",
                RejectType::InvalidUsername => "The server does not accept this name",
                RejectType::WrongUserPw => "The password for this name is wrong",
                RejectType::WrongServerPw => "The password is wrong",
                RejectType::UsernameInUse => "Somebody with this name is already connected",
                RejectType::ServerFull => "The server is full",
                RejectType::NoCertificate => "The server asks for a certificate",
                RejectType::AuthenticatorFail => "The server cannot check accounts at the moment",
            },
            OfflineReason::Kicked { banned: false, .. } => "You were removed from the server",
            OfflineReason::Kicked { banned: true, .. } => "You were banned from the server",
            OfflineReason::LoggedInElsewhere => "You are connected from somewhere else",
            OfflineReason::ConnectionLost => match &self.error {
                Some(ConnectionError::NameLookup(_)) => "No server has this address",
                Some(ConnectionError::Unreachable(_)) => "The server does not answer",
                Some(ConnectionError::Tls(_)) => "There is no secure connection to the server",
                Some(
                    ConnectionError::Closed | ConnectionError::Broken(_) | ConnectionError::Stalled,
                )
                | None => "The connection was lost",
            },
            OfflineReason::TimedOut => "The server stopped answering",
            OfflineReason::Protocol(_) | OfflineReason::UnknownOwnSession => {
                "The server sent something that makes no sense"
            }
            OfflineReason::OpusUnsupported => "The server asks for a codec that is too old",
            OfflineReason::RestoringUdp => "Connecting again for faster voice",
        }
    }

    /// What else is known. Text from the server stands between quotes, because anybody can write it.
    pub fn detail(&self) -> Option<String> {
        let quoted = |text: &str| Some(clean(text)).filter(|text| !text.is_empty());
        match &self.reason {
            OfflineReason::Rejected { reason, .. } => {
                quoted(reason).map(|reason| format!("The server says: \"{reason}\""))
            }
            OfflineReason::Kicked { by, reason, .. } => {
                let by = by.as_deref().and_then(quoted).map(|by| start(&by, 100));
                match (by, quoted(reason)) {
                    (Some(by), Some(reason)) => Some(format!("By {by}: \"{reason}\"")),
                    (Some(by), None) => Some(format!("By {by}")),
                    (None, Some(reason)) => Some(format!("The reason: \"{reason}\"")),
                    (None, None) => None,
                }
            }
            OfflineReason::LoggedInElsewhere => {
                Some("The server allows one connection for each account.".into())
            }
            OfflineReason::ConnectionLost => self
                .error
                .as_ref()
                .map(|error| capital(&clean(&error.to_string()))),
            _ => None,
        }
    }
}

/// Reads what somebody typed: a name or an IP address, and a port behind it if it is not 64738. The
/// error is for people.
pub fn address(text: &str) -> Result<ServerAddress, &'static str> {
    let text = text.trim();
    let (host, port) = if let Some(inside) = text.strip_prefix('[') {
        // An IPv6 address with a port: [::1]:64738.
        let (host, rest) = inside
            .split_once(']')
            .ok_or("The address has a [ without a ]")?;
        let port = match rest {
            "" => None,
            _ => Some(
                rest.strip_prefix(':')
                    .ok_or("The address ends in a strange way")?,
            ),
        };
        (host, port)
    } else {
        match text.split_once(':') {
            // Two or more: an IPv6 address without a port.
            Some((_, rest)) if rest.contains(':') => (text, None),
            Some((host, port)) => (host, Some(port)),
            None => (text, None),
        }
    };
    if host.is_empty() {
        return Err("Fill in the address of the server");
    }
    if host
        .chars()
        .any(|letter| letter.is_whitespace() || "/\\@\"".contains(letter))
    {
        return Err("An address looks like voice.example.com, or like voice.example.com:64738");
    }
    let port = match port {
        None => PORT,
        Some(port) => match port.parse() {
            Ok(port) if port != 0 => port,
            _ => return Err("The port is a number from 1 to 65535"),
        },
    };
    Ok(ServerAddress {
        host: host.into(),
        port,
    })
}

/// The opposite of [`address`].
pub fn shown(server: &ServerAddress) -> String {
    let ServerAddress { host, port } = server;
    match (*port == PORT, host.contains(':')) {
        (true, _) => host.clone(),
        (false, true) => format!("[{host}]:{port}"),
        (false, false) => format!("{host}:{port}"),
    }
}

/// A fingerprint in groups of four digits, to compare it by eye.
pub fn fingerprint(bytes: &[u8]) -> String {
    let pairs = bytes
        .chunks(2)
        .map(|pair| pair.iter().map(|byte| format!("{byte:02x}")).collect());
    pairs.collect::<Vec<String>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::io::ErrorKind;

    use super::*;

    #[test]
    fn a_time_says_as_much_as_somebody_needs() {
        const HOUR: u64 = 3_600_000;
        // 1 January 2027, 01:30 in Greenwich.
        let now = 1_798_767_000_000;
        let ahead = |hours| move |_| UtcOffset::from_hms(hours, 0, 0).unwrap();
        let there = |back: u64| when(now - back * HOUR, now, ahead(1));
        assert_eq!(there(0), "02:30");
        assert_eq!(there(2), "00:30");
        assert_eq!(there(3), "yesterday 23:30");
        assert_eq!(there(27), "30 December 2026, 23:30");
        assert_eq!(when(now - 2 * HOUR, now, ahead(0)), "yesterday 23:30");
        let later = now + 48 * HOUR;
        assert_eq!(when(now, later, ahead(1)), "1 January 02:30");
        // Whoever writes can choose any time.
        assert_eq!(when(now, 0, ahead(1)), "1 January 2027, 02:30");
        assert_eq!(when(0, now, ahead(-12)), "31 December 1969, 12:00");
        for wild in [u64::MAX, 253_402_300_799_000, 1 << 62] {
            when(wild, now, ahead(14));
            when(now, wild, ahead(14));
        }
    }

    #[test]
    fn an_address_with_and_without_a_port() {
        let good = [
            ("voice.example.com", "voice.example.com", PORT),
            ("  voice.example.com:1234 ", "voice.example.com", 1234),
            ("127.0.0.1:64738", "127.0.0.1", PORT),
            ("::1", "::1", PORT),
            ("[::1]", "::1", PORT),
            ("[2001:db8::2]:65535", "2001:db8::2", 65535),
        ];
        for (text, host, port) in good {
            let server = address(text).unwrap();
            assert_eq!(
                server,
                ServerAddress {
                    host: host.into(),
                    port
                },
                "{text}"
            );
            assert_eq!(address(&shown(&server)), Ok(server), "{text}");
        }
        let bad = [
            "",
            "  ",
            ":64738",
            "a:",
            "a:0",
            "a:65536",
            "a:-1",
            "a:b",
            "[::1",
            "[]:1",
            "[::1]1",
            "https://a",
            "two words",
            "me@server",
        ];
        for text in bad {
            assert!(address(text).is_err(), "{text:?}");
        }
    }

    #[test]
    fn a_server_is_the_same_however_it_was_typed() {
        assert!(same_server("voice.example.com", " voice.example.com:64738"));
        assert!(same_server("half a", "half a"));
        for other in ["voice.example.co", "voice.example.com:1", "", "half a"] {
            assert!(!same_server("voice.example.com", other), "{other}");
        }
    }

    #[test]
    fn text_from_the_network_has_an_end() {
        let long = clean(&"\u{e9}1 ".repeat(1_000_000));
        assert_eq!(long.chars().count(), LONGEST + 1);
        assert!(long.starts_with("\u{e9}1 \u{e9}1") && long.ends_with("\u{2026}"));
        assert_eq!(clean(&"a".repeat(LONGEST)), "a".repeat(LONGEST));
        assert_eq!(start("two words", 4), "two\u{2026}");
        assert_eq!(start("two", 3), "two");
    }

    #[test]
    fn text_from_the_network_stays_on_its_line_and_in_its_order() {
        assert_eq!(clean("  a\r\nb\tc\u{2028}d\0\u{7} "), "a  b c d");
        assert_eq!(clean("ab\u{202e}cd\u{2066}ef\u{200f}\u{feff}"), "abcdef");
        // Letters of every language, and emoji that are made of parts, are left alone.
        for name in [
            "Žofie",
            "Борис",
            "محمد",
            "\u{1f469}\u{200d}\u{1f680}",
            "e\u{301}",
        ] {
            assert_eq!(clean(name), name);
        }
        assert_eq!(clean("\u{202e}\n"), "");
    }

    #[test]
    fn every_reason_has_words() {
        let rejected = |kind, reason: &str| OfflineReason::Rejected {
            kind,
            reason: reason.into(),
        };
        let kicked = |by: Option<&str>, reason: &str, banned| OfflineReason::Kicked {
            by: by.map(str::to_owned),
            reason: reason.into(),
            banned,
        };
        let cases = [
            (
                rejected(RejectType::ServerFull, ""),
                None,
                "The server is full",
                None,
            ),
            (
                rejected(RejectType::WrongServerPw, "no\u{202e}\nway"),
                None,
                "The password is wrong",
                Some("The server says: \"no way\""),
            ),
            (
                kicked(None, "", false),
                None,
                "You were removed from the server",
                None,
            ),
            (
                kicked(Some("Ann"), "noise", true),
                None,
                "You were banned from the server",
                Some("By Ann: \"noise\""),
            ),
            (
                OfflineReason::ConnectionLost,
                Some(ConnectionError::Unreachable(ErrorKind::TimedOut)),
                "The server does not answer",
                Some("Cannot reach the server: timed out"),
            ),
            (
                OfflineReason::ConnectionLost,
                None,
                "The connection was lost",
                None,
            ),
        ];
        for (reason, error, title, detail) in cases {
            let offline = Offline { reason, error };
            assert_eq!(offline.title(), title);
            assert_eq!(offline.detail().as_deref(), detail);
        }
    }

    #[test]
    fn a_fingerprint_can_be_compared_by_eye() {
        assert_eq!(fingerprint(&[0x0a, 0xff, 0x10, 0x02]), "0aff 1002");
        assert_eq!(fingerprint(&[7; 32]).split(' ').count(), 16);
    }
}
