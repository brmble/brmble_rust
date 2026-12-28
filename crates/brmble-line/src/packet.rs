//! The form of a packet, the same size for every kind and in both directions.
//!
//! | Bytes | What |
//! |---|---|
//! | 0-31 | HMAC-SHA256 over the direction and all that follows, with the code as key |
//! | 32 | [`VERSION`] |
//! | 33 | The kind |
//! | 34 | The number of the code. The code itself is never sent |
//! | 35 | 0 |
//! | 36-43 | The run, a random number that the client makes when it starts |
//! | 44-103 | By kind. What is not used is 0, and has to be |

use ring::hmac;

use crate::code::Secret;

/// As much as our voice at 72 kb/s has with its encryption. The filter in front of the server lets no other size
/// through, so this cannot change without telling whoever manages it.
pub const SIZE: usize = 104;
pub type Packet = [u8; SIZE];

const VERSION: u8 = 1;
const TAG: usize = 32;
const CONTENT: usize = 44;

/// An answer says of this many probes before its own whether they arrived: the last 3.2 s.
pub const HISTORY: u32 = 320;

/// One bit for each of the [`HISTORY`] probes before some number. The oldest is the lowest bit of the first byte.
pub type History = [u8; HISTORY as usize / 8];
pub const NOTHING: History = [0; HISTORY as usize / 8];

/// It is part of what is signed, so nobody can send a packet back to where it came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToServer,
    ToClient,
}

/// Signs and checks packets with one code.
pub struct Key(hmac::Key);

impl Key {
    pub fn new(secret: &Secret) -> Self {
        Self(hmac::Key::new(hmac::HMAC_SHA256, secret.bytes()))
    }
}

/// What only the server can make for one address, to know that somebody is really there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proof {
    /// When it was made, in microseconds since the server started.
    pub at: u64,
    pub tag: [u8; TAG],
}

/// What a client sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Question {
    /// `next` is the number of the first probe that follows.
    Hello { proof: Option<Proof>, next: u32 },
    /// One every 10 ms, counted from 0.
    Probe(u32),
    /// Which of the probes before this number arrived? `count` is one more each time, so that a copy gets nothing.
    Ask { before: u32, count: u32 },
    /// The code is not needed any more.
    End,
}

/// What the server sends, at most one for each question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Proof(Proof),
    Begin {
        /// Seconds until this ends, whatever the client does.
        left: u32,
        /// The clock of the server, in seconds since 1970.
        clock: u64,
        trouble: Trouble,
    },
    /// There is no room, or the hour does not fit any more.
    No,
    Arrived(Arrived),
    History {
        before: u32,
        arrived: History,
        trouble: Trouble,
    },
}

/// What the server itself lost since it started, so that nobody takes it for the line. Only a change says something.
/// The counts start anew after 4,294,967,295.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Trouble {
    /// Packets that arrived and that it did not read in time, and answers that it could not send.
    pub dropped: u32,
    /// Probes that were too many.
    pub limited: u32,
}

/// A probe arrived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arrived {
    pub probe: u32,
    /// The moment, in steps of 10 microseconds since the code was first used.
    pub at: u32,
    /// The server just stood still, so that moment can be too late.
    pub late: bool,
    pub trouble: Trouble,
    pub before: History,
}

/// Fills a packet from the front, and reads one. Every kind fits, which the tests show.
struct Content<T>(T);

impl Content<&mut [u8]> {
    fn put(&mut self, bytes: &[u8]) {
        let all = std::mem::take(&mut self.0);
        let (here, rest) = all.split_at_mut(bytes.len());
        here.copy_from_slice(bytes);
        self.0 = rest;
    }

    fn put_trouble(&mut self, trouble: &Trouble) {
        self.put(&trouble.dropped.to_be_bytes());
        self.put(&trouble.limited.to_be_bytes());
    }
}

impl Content<&[u8]> {
    fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (here, rest) = self.0.split_first_chunk()?;
        self.0 = rest;
        Some(*here)
    }

    fn flag(&mut self) -> Option<bool> {
        match self.take()? {
            [0] => Some(false),
            [1] => Some(true),
            [_] => None,
        }
    }

    fn u32(&mut self) -> Option<u32> {
        self.take().map(u32::from_be_bytes)
    }

    fn u64(&mut self) -> Option<u64> {
        self.take().map(u64::from_be_bytes)
    }

    fn trouble(&mut self) -> Option<Trouble> {
        Some(Trouble {
            dropped: self.u32()?,
            limited: self.u32()?,
        })
    }

    fn proof(&mut self) -> Option<Proof> {
        Some(Proof {
            at: self.u64()?,
            tag: self.take()?,
        })
    }

    fn is_empty(&self) -> bool {
        self.0.iter().all(|byte| *byte == 0)
    }
}

/// What can be in a packet.
pub trait Message: Sized {
    const DIRECTION: Direction;
    fn write(&self, to: &mut [u8]) -> u8;
    fn read(kind: u8, from: &[u8]) -> Option<Self>;
}

impl Message for Question {
    const DIRECTION: Direction = Direction::ToServer;

    fn write(&self, to: &mut [u8]) -> u8 {
        let mut to = Content(to);
        match self {
            Self::Hello { proof, next } => {
                to.put(&next.to_be_bytes());
                if let Some(proof) = proof {
                    to.put(&proof.at.to_be_bytes());
                    to.put(&proof.tag);
                    return 2;
                }
                1
            }
            Self::Probe(number) => {
                to.put(&number.to_be_bytes());
                3
            }
            Self::Ask { before, count } => {
                to.put(&before.to_be_bytes());
                to.put(&count.to_be_bytes());
                4
            }
            Self::End => 5,
        }
    }

    fn read(kind: u8, from: &[u8]) -> Option<Self> {
        let mut from = Content(from);
        let question = match kind {
            1 => Self::Hello {
                next: from.u32()?,
                proof: None,
            },
            2 => Self::Hello {
                next: from.u32()?,
                proof: Some(from.proof()?),
            },
            3 => Self::Probe(from.u32()?),
            4 => Self::Ask {
                before: from.u32()?,
                count: from.u32()?,
            },
            5 => Self::End,
            _ => return None,
        };
        from.is_empty().then_some(question)
    }
}

impl Message for Answer {
    const DIRECTION: Direction = Direction::ToClient;

    fn write(&self, to: &mut [u8]) -> u8 {
        let mut to = Content(to);
        match self {
            Self::Proof(proof) => {
                to.put(&proof.at.to_be_bytes());
                to.put(&proof.tag);
                11
            }
            Self::Begin {
                left,
                clock,
                trouble,
            } => {
                to.put(&left.to_be_bytes());
                to.put(&clock.to_be_bytes());
                to.put_trouble(trouble);
                12
            }
            Self::No => 13,
            Self::Arrived(arrived) => {
                to.put(&arrived.probe.to_be_bytes());
                to.put(&arrived.at.to_be_bytes());
                to.put(&[arrived.late.into()]);
                to.put_trouble(&arrived.trouble);
                to.put(&arrived.before);
                14
            }
            Self::History {
                before,
                arrived,
                trouble,
            } => {
                to.put(&before.to_be_bytes());
                to.put(arrived);
                to.put_trouble(trouble);
                15
            }
        }
    }

    fn read(kind: u8, from: &[u8]) -> Option<Self> {
        let mut from = Content(from);
        let answer = match kind {
            11 => Self::Proof(from.proof()?),
            12 => Self::Begin {
                left: from.u32()?,
                clock: from.u64()?,
                trouble: from.trouble()?,
            },
            13 => Self::No,
            14 => Self::Arrived(Arrived {
                probe: from.u32()?,
                at: from.u32()?,
                late: from.flag()?,
                trouble: from.trouble()?,
                before: from.take()?,
            }),
            15 => Self::History {
                before: from.u32()?,
                arrived: from.take()?,
                trouble: from.trouble()?,
            },
            _ => return None,
        };
        from.is_empty().then_some(answer)
    }
}

/// What is signed: the direction and everything behind the signature.
fn signed(direction: Direction, packet: &Packet) -> [u8; 1 + SIZE - TAG] {
    let mut all = [0; 1 + SIZE - TAG];
    all[0] = match direction {
        Direction::ToServer => b'>',
        Direction::ToClient => b'<',
    };
    all[1..].copy_from_slice(&packet[TAG..]);
    all
}

/// Makes a packet.
pub fn seal<M: Message>(key: &Key, code: u8, run: u64, message: &M) -> Packet {
    let mut packet = [0; SIZE];
    packet[TAG] = VERSION;
    packet[TAG + 1] = message.write(&mut packet[CONTENT..]);
    packet[TAG + 2] = code;
    packet[TAG + 4..CONTENT].copy_from_slice(&run.to_be_bytes());
    let tag = hmac::sign(&key.0, &signed(M::DIRECTION, &packet));
    packet[..TAG].copy_from_slice(tag.as_ref());
    packet
}

/// Why a packet is not one of ours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrong {
    /// It was not made with this code, or something changed it, or it is for the other side.
    Signature,
    /// Whoever made it has the code but not this version, or it is no packet that we know.
    Form,
}

/// Which code a packet says it was made with. Nothing of it is checked yet.
pub fn code_of(packet: &Packet) -> u8 {
    packet[TAG + 2]
}

/// Checks a packet and says what is in it, with the run.
pub fn open<M: Message>(key: &Key, packet: &Packet) -> Result<(u64, M), Wrong> {
    let (tag, body) = packet.split_at(TAG);
    hmac::verify(&key.0, &signed(M::DIRECTION, packet), tag).map_err(|_| Wrong::Signature)?;
    let [VERSION, kind, _, 0, rest @ ..] = body else {
        return Err(Wrong::Form);
    };
    let (run, content) = rest.split_first_chunk().ok_or(Wrong::Form)?;
    let message = M::read(*kind, content).ok_or(Wrong::Form)?;
    Ok((u64::from_be_bytes(*run), message))
}

/// Whether the probe `number` is in what was said about the ones before `before`. `None` if it is not one of those.
pub fn has_arrived(history: &History, before: u32, number: u32) -> Option<bool> {
    let back = before
        .checked_sub(number)
        .filter(|back| (1..=HISTORY).contains(back))?;
    let bit = (HISTORY - back) as usize;
    Some(history[bit / 8] >> (bit % 8) & 1 == 1)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn key(n: u8) -> Key {
        Key::new(&Secret::of([n; 16]))
    }

    const PROOF: Proof = Proof {
        at: u64::MAX,
        tag: [255; TAG],
    };

    const TROUBLE: Trouble = Trouble {
        dropped: u32::MAX,
        limited: 4,
    };

    fn questions() -> Vec<Question> {
        vec![
            Question::Hello {
                proof: None,
                next: u32::MAX,
            },
            Question::Hello {
                proof: Some(PROOF),
                next: 7,
            },
            Question::Probe(359_999),
            Question::Ask {
                before: 320,
                count: u32::MAX,
            },
            Question::End,
        ]
    }

    fn answers() -> Vec<Answer> {
        vec![
            Answer::Proof(PROOF),
            Answer::Begin {
                left: 4500,
                clock: u64::MAX,
                trouble: TROUBLE,
            },
            Answer::No,
            Answer::Arrived(Arrived {
                probe: 1,
                at: 2,
                late: true,
                trouble: TROUBLE,
                before: [255; 40],
            }),
            Answer::History {
                before: 640,
                arrived: [9; 40],
                trouble: TROUBLE,
            },
        ]
    }

    #[test]
    fn everything_comes_out_as_it_went_in() {
        for question in questions() {
            let packet = seal(&key(1), 3, 77, &question);
            assert_eq!(code_of(&packet), 3);
            assert_eq!(open(&key(1), &packet), Ok((77, question)));
            assert_eq!(open::<Question>(&key(2), &packet), Err(Wrong::Signature));
            assert_eq!(open::<Answer>(&key(1), &packet), Err(Wrong::Signature));
        }
        for answer in answers() {
            let packet = seal(&key(1), 3, 77, &answer);
            assert_eq!(open(&key(1), &packet), Ok((77, answer)));
            assert_eq!(open::<Question>(&key(1), &packet), Err(Wrong::Signature));
        }
    }

    #[test]
    fn one_changed_bit_is_enough() {
        for question in questions() {
            let good = seal(&key(1), 3, 77, &question);
            for bit in 0..SIZE * 8 {
                let mut packet = good;
                packet[bit / 8] ^= 1 << (bit % 8);
                assert_eq!(open::<Question>(&key(1), &packet), Err(Wrong::Signature));
            }
        }
    }

    /// Signed well, so whoever sent it has the code.
    #[test]
    fn what_we_do_not_know_is_refused() {
        let sign = |mut packet: Packet| {
            let tag = hmac::sign(&key(1).0, &signed(Direction::ToServer, &packet));
            packet[..TAG].copy_from_slice(tag.as_ref());
            packet
        };
        let good = seal(&key(1), 3, 77, &Question::Probe(5));
        assert_eq!(sign(good), good);
        // The version, the kind, what has to be 0 in front, and what is behind the number.
        for (place, value) in [(32, 2), (33, 0), (33, 14), (35, 1), (48, 1), (103, 1)] {
            let mut packet = good;
            packet[place] = value;
            assert_eq!(
                open::<Question>(&key(1), &sign(packet)),
                Err(Wrong::Form),
                "{place}"
            );
        }
    }

    #[test]
    fn the_history_ends_before_its_number() {
        let mut history = [0; 40];
        history[0] = 1;
        history[39] = 128;
        assert_eq!(has_arrived(&history, 1000, 680), Some(true));
        assert_eq!(has_arrived(&history, 1000, 681), Some(false));
        assert_eq!(has_arrived(&history, 1000, 999), Some(true));
        for other in [0, 679, 1000, 1001, u32::MAX] {
            assert_eq!(has_arrived(&history, 1000, other), None);
        }
        assert_eq!(has_arrived(&history, 0, 0), None);
        assert_eq!(has_arrived(&history, u32::MAX, u32::MAX - 1), Some(true));
    }

    proptest! {
        #[test]
        fn nothing_that_comes_in_is_trusted(bytes in proptest::array::uniform32(any::<u8>()), at in 0..73usize) {
            let mut packet = [0; SIZE];
            packet[at..at + 32].copy_from_slice(&bytes);
            prop_assert_eq!(open::<Question>(&key(1), &packet), Err(Wrong::Signature));
            prop_assert_eq!(open::<Answer>(&key(1), &packet), Err(Wrong::Signature));
        }

        #[test]
        fn no_content_makes_it_panic(kind: u8, content in proptest::collection::vec(any::<u8>(), 0..70)) {
            let question = Question::read(kind, &content);
            let answer = Answer::read(kind, &content);
            prop_assert!(question.is_none() || answer.is_none());
        }
    }
}
