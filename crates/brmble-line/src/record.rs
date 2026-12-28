//! The file with numbers that a client writes, line by line, and that is read again to work with it.
//!
//! It is text, so that whoever sends it on can see what is in it. It has no address, no code, no date and no name, and
//! nothing about the computer.
//!
//! ```text
//! brmble-line 1
//! code 3, wifi, 104 bytes every 10 ms
//! began at 19:14:07 UTC by the clock of the server
//! #    at why late up-base down-base up down
//!    0.00 ok 0.4 0.00 12.31 000001..02 010000--00
//! break 61.20 12.50
//! end: the whole hour; 360000 sent, ...
//! ```
//!
//! A line of numbers has 100 packets, a second if nothing holds it up. For each packet and direction there are two
//! characters, see [`Mark`].

use std::fmt;
use std::str::FromStr;

/// Packets in a line.
pub const LINE: usize = 100;

/// What happened to one packet in one direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    /// So many ms above the lowest delay in this line. More than [`Mark::MOST`] is written as that.
    After(u16),
    /// It never came.
    Lost,
    /// It came, but nobody knows when: the answer to it got lost.
    Came,
    /// Nothing went that way, because the one that it would answer did not come, or nobody knows whether that did.
    NoAnswer,
    /// There was no connection until the end, so nobody knows.
    Unknown,
    /// The client did not send it. After a break the numbers go on with a new line.
    NotSent,
}

const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

impl Mark {
    pub const MOST: u16 = 36 * 36 - 1;

    fn written(self) -> [u8; 2] {
        match self {
            Self::After(ms) => {
                let ms = usize::from(ms.min(Self::MOST));
                [DIGITS[ms / 36], DIGITS[ms % 36]]
            }
            Self::Lost => *b"..",
            Self::Came => *b"++",
            Self::NoAnswer => *b"--",
            Self::Unknown => *b"??",
            Self::NotSent => *b"__",
        }
    }

    fn read(text: [u8; 2]) -> Option<Self> {
        let digit = |byte: u8| DIGITS.iter().position(|digit| *digit == byte);
        Some(match &text {
            b".." => Self::Lost,
            b"++" => Self::Came,
            b"--" => Self::NoAnswer,
            b"??" => Self::Unknown,
            b"__" => Self::NotSent,
            [high, low] => Self::After((digit(*high)? * 36 + digit(*low)?) as u16),
        })
    }
}

/// Why a line is not all that the line did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Why {
    /// The server did not read all in time. The losses do not count.
    pub server_dropped: bool,
    /// The server got too many probes. The losses do not count.
    pub server_limited: bool,
    /// The server stood still for more than 20 ms. The delays do not count.
    pub server_late: bool,
    /// The client sent more than 20 ms late. The delays do not count.
    pub client_late: bool,
    /// The computer slept, or stood still for a second or more. The losses do not count.
    pub client_stopped: bool,
    /// It ended before the server could say what it lost itself. The losses do not count.
    pub not_checked: bool,
}

/// One of the fields of [`Why`].
type Field = fn(&mut Why) -> &mut bool;

const WHY: [(&str, Field); 6] = [
    ("server-drop", |why| &mut why.server_dropped),
    ("server-limit", |why| &mut why.server_limited),
    ("server-late", |why| &mut why.server_late),
    ("client-late", |why| &mut why.client_late),
    ("client-stopped", |why| &mut why.client_stopped),
    ("not-checked", |why| &mut why.not_checked),
];

impl Why {
    pub fn losses_count(&self) -> bool {
        !(self.server_dropped || self.server_limited || self.client_stopped || self.not_checked)
    }

    pub fn delays_count(&self) -> bool {
        self.losses_count() && !(self.server_late || self.client_late)
    }
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut why = *self;
        let words = WHY.iter().filter(|(_, is)| *is(&mut why));
        let words: Vec<&str> = words.map(|(word, _)| *word).collect();
        f.write_str(&if words.is_empty() {
            "ok".into()
        } else {
            words.join("+")
        })
    }
}

impl FromStr for Why {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, ()> {
        let mut why = Self::default();
        if text != "ok" {
            for word in text.split('+') {
                let (_, is) = WHY.iter().find(|(other, _)| *other == word).ok_or(())?;
                *is(&mut why) = true;
            }
        }
        Ok(why)
    }
}

/// [`LINE`] packets.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// When the first one left, in seconds since the measurement began.
    pub at: f64,
    pub why: Why,
    /// The latest that one was sent, in ms.
    pub late: f64,
    /// The lowest delay on the way there and on the way back, in ms. Both have the difference between two clocks in
    /// them, so only how they change says something.
    pub base: [f64; 2],
    pub there: [Mark; LINE],
    pub back: [Mark; LINE],
}

/// What a file has between its head and its end.
#[derive(Debug, Clone, PartialEq)]
pub enum Entry {
    Line(Box<Line>),
    /// Nothing was sent from this moment on, for so many seconds: there was no connection, or the computer slept.
    Break {
        at: f64,
        length: f64,
    },
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let line = match self {
            Self::Line(line) => line,
            Self::Break { at, length } => return write!(f, "break {at:.2} {length:.2}"),
        };
        let marks = |marks: &[Mark; LINE]| -> String {
            let bytes = marks.iter().flat_map(|mark| mark.written());
            bytes.map(char::from).collect()
        };
        let [there, back] = line.base;
        write!(
            f,
            "{:7.2} {} {:.1} {there:.2} {back:.2} {} {}",
            line.at,
            line.why,
            line.late,
            marks(&line.there),
            marks(&line.back)
        )
    }
}

fn number(text: &str) -> Option<f64> {
    text.parse().ok().filter(|number: &f64| number.is_finite())
}

fn marks(text: &str) -> Option<[Mark; LINE]> {
    let (pairs, rest) = text.as_bytes().as_chunks();
    if pairs.len() != LINE || !rest.is_empty() {
        return None;
    }
    let mut marks = [Mark::Lost; LINE];
    for (mark, pair) in marks.iter_mut().zip(pairs) {
        *mark = Mark::read(*pair)?;
    }
    Some(marks)
}

fn entry(line: &str) -> Option<Entry> {
    let words: Vec<&str> = line.split_whitespace().collect();
    match words[..] {
        ["break", at, length] => Some(Entry::Break {
            at: number(at)?,
            length: number(length)?,
        }),
        [at, why, late, base, base_back, there, back] => Some(Entry::Line(Box::new(Line {
            at: number(at)?,
            why: why.parse().ok()?,
            late: number(late)?,
            base: [number(base)?, number(base_back)?],
            there: marks(there)?,
            back: marks(back)?,
        }))),
        _ => None,
    }
}

const FIRST: &str = "brmble-line 1";
const NAMES: &str = "#    at why late up-base down-base up down";
const BEGAN: &str = "began at ";
const CLOCK: &str = " UTC by the clock of the server";

/// How the computer is connected, as the one in front of it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Cable,
    Wifi,
    Phone,
}

impl Connection {
    pub const ALL: [(Self, &str); 3] = [
        (Self::Cable, "cable"),
        (Self::Wifi, "wifi"),
        (Self::Phone, "phone"),
    ];

    pub fn name(self) -> &'static str {
        let mut all = Self::ALL.iter();
        all.find(|(other, _)| *other == self)
            .map_or("", |(_, name)| name)
    }
}

/// The first lines of a file. `clock` is in seconds since 1970, and only the time of the day is written.
pub fn head(code: u8, connection: Connection, clock: u64) -> String {
    let (hours, minutes, seconds) = (clock / 3600 % 24, clock / 60 % 60, clock % 60);
    format!(
        "{FIRST}\ncode {code}, {}, 104 bytes every 10 ms\n\
         {BEGAN}{hours:02}:{minutes:02}:{seconds:02}{CLOCK}\n{NAMES}\n",
        connection.name()
    )
}

/// A file that was read again.
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub code: u8,
    pub connection: Connection,
    /// Seconds since midnight, UTC, by the clock of the server.
    pub began: u32,
    pub entries: Vec<Entry>,
    /// How it ended, in words. A file has none if the window was closed.
    pub end: Option<String>,
}

impl Record {
    /// Reads a file. The error says in which line something is wrong. The last line may be cut off.
    pub fn parse(file: &str) -> Result<Self, String> {
        let wrong = |line: usize| format!("line {line} is not what it should be");
        let mut lines = (1..).zip(file.lines());
        let mut next = |line: usize| lines.next().map(|(_, text)| text).ok_or(wrong(line));
        if next(1)? != FIRST {
            return Err("this is no file of a line test, or of another version".into());
        }
        let about = next(2)?.strip_prefix("code ").and_then(|line| {
            let mut words = line.split(", ");
            let code = words.next()?.parse().ok()?;
            let connection = words.next()?;
            let mut all = Connection::ALL.into_iter();
            all.find(|(_, name)| *name == connection)
                .map(|(connection, _)| (code, connection))
        });
        let (code, connection) = about.ok_or(wrong(2))?;
        let clock = next(3)?.strip_prefix(BEGAN);
        let clock = clock.and_then(|line| line.strip_suffix(CLOCK));
        let clock: Option<Vec<u32>> = clock
            .into_iter()
            .flat_map(|clock| clock.split(':'))
            .map(|part| part.parse().ok().filter(|part| *part < 60))
            .collect();
        let Some([hours, minutes, seconds]) = clock.as_deref() else {
            return Err(wrong(3));
        };
        let began = hours * 3600 + minutes * 60 + seconds;
        next(4)?;
        let (mut entries, mut end) = (Vec::new(), None);
        let last = file.lines().count();
        for (n, line) in lines {
            if let Some(words) = line.strip_prefix("end: ") {
                end = Some(words.to_owned());
            } else if let Some(entry) = entry(line) {
                entries.push(entry);
            } else if n != last || file.ends_with('\n') {
                return Err(wrong(n));
            }
        }
        Ok(Self {
            code,
            connection,
            began,
            entries,
            end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn some_line() -> Line {
        let mut line = Line {
            at: 12.34,
            why: Why {
                server_late: true,
                client_stopped: true,
                ..Why::default()
            },
            late: 1200.5,
            base: [0.25, -3.5],
            there: [Mark::After(0); LINE],
            back: [Mark::After(Mark::MOST); LINE],
        };
        let others = [
            Mark::Lost,
            Mark::Came,
            Mark::NoAnswer,
            Mark::Unknown,
            Mark::NotSent,
            Mark::After(35),
            Mark::After(36),
        ];
        line.there[93..].copy_from_slice(&others);
        line
    }

    #[test]
    fn a_file_can_be_read_again() {
        let entries = vec![
            Entry::Line(Box::new(some_line())),
            Entry::Break {
                at: 61.2,
                length: 12.5,
            },
            Entry::Line(Box::new(Line {
                why: Why::default(),
                ..some_line()
            })),
        ];
        let clock = 1_800_000_000 / 86_400 * 86_400 + 19 * 3600 + 14 * 60 + 7;
        let mut file = head(3, Connection::Wifi, clock);
        for entry in &entries {
            file += &format!("{entry}\n");
        }
        let open = Record::parse(&file).unwrap();
        assert_eq!((open.code, open.connection), (3, Connection::Wifi));
        assert_eq!(open.began, 19 * 3600 + 14 * 60 + 7);
        assert_eq!((&open.entries, open.end), (&entries, None));
        assert!(!file.contains("2027"), "no date: {file}");

        // The window was closed in the middle of a line.
        let cut = &file[..file.len() - 50];
        assert_eq!(Record::parse(cut).unwrap().entries, entries[..2]);
        assert!(Record::parse(&format!("{cut}\n")).is_err());
        file += "end: the whole hour\n";
        let whole = Record::parse(&file).unwrap();
        assert_eq!(whole.end.as_deref(), Some("the whole hour"));
    }

    #[test]
    fn a_delay_that_is_too_long_is_the_longest() {
        assert_eq!(Mark::After(5000).written(), *b"zz");
        assert_eq!(Mark::read(*b"zz"), Some(Mark::After(1295)));
        for other in [*b"A0", *b".0", *b"0+", *b"  "] {
            assert_eq!(Mark::read(other), None);
        }
    }

    #[test]
    fn what_counts_depends_on_what_went_wrong() {
        let why = |text: &str| text.parse::<Why>().unwrap();
        assert!(why("ok").losses_count() && why("ok").delays_count());
        let late = why("client-late+server-late");
        assert!(late.losses_count() && !late.delays_count());
        for word in [
            "server-drop",
            "server-limit",
            "client-stopped",
            "not-checked",
        ] {
            assert!(!why(word).losses_count() && !why(word).delays_count());
            assert_eq!(why(word).to_string(), word);
        }
        assert!("ok+ok".parse::<Why>().is_err() && "".parse::<Why>().is_err());
    }
}
