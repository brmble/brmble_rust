//! What the server answers, and what it does not. It does no I/O and reads no clock: the time, an address and bytes come
//! in, and at most one packet goes out.
//!
//! **Without a valid code there is no answer at all.** An answer is always as large as the question, and only goes to an
//! address that proved that somebody is there, apart from the proof itself. Whoever has a code gets no more than its
//! limits, and all memory is taken at the start.
//!
//! **A packet that somebody copied does nothing.** A probe and a question about them count once. A hello with a proof
//! only changes something if the proof is newer than the last one that was used, and only somebody with the code can
//! sign a new one. What is copied and gets no answer does not take anything from the limits of the real client either.

use std::net::SocketAddrV4;
use std::time::Duration;

use ring::hmac;

use crate::code::Code;
use crate::packet::{
    Answer, Arrived, HISTORY, History, Key, NOTHING, Packet, Proof, Question, Trouble, Wrong,
    code_of, open, seal,
};

/// One hour, one probe every 10 ms.
pub const PROBES: u32 = 360_000;
/// A probe may be so many numbers after the highest one so far.
const AHEAD: u32 = 3_000;
/// A code is good for this long from its first use, so that a break can be made up for.
const LIFE: Duration = Duration::from_secs(75 * 60);
/// And for so many answers.
const ANSWERS: u32 = 400_000;
/// A code that is new needs this much time before the server ends.
const WHOLE: Duration = Duration::from_secs(61 * 60);
/// So many clients at the same time.
const PLACES: usize = 3;
/// Whoever is silent for this long gives the place to somebody else. A client gives up after 5 minutes.
const AWAY: Duration = Duration::from_secs(330);
const PROOF_LIFE: Duration = Duration::from_secs(30);
/// News about the ones that measure, and about what was refused.
const NEWS: Duration = Duration::from_secs(300);
const REFUSED_NEWS: Duration = Duration::from_secs(3600);

/// Whoever reads what comes in has to look this often. If it was longer, the program stood still, and what came in the
/// meantime is not from the moment that it is read. For a second after that no moment can be trusted.
const LATE: Duration = Duration::from_millis(20);
const NOT_TRUSTED: Duration = Duration::from_secs(1);

/// Packets of a second of every kind, for each code and for all together, and how many of those can be hellos.
const SPEED: u32 = 110;
const HELLOS: u32 = 2;
const SPEED_OF_ALL: u32 = 1_000;
/// So many may come at once. Wi-Fi and phones hold packets back for seconds and then let them all go, and those are the
/// seconds that say most about a line. After 10 s without an answer the client stops, and that is 1,000 packets.
const AT_ONCE: u32 = 1_000;

/// Not more than some speed, with some room to be early.
#[derive(Debug, Clone, Copy)]
struct Speed {
    each: Duration,
    early: Duration,
    /// When the next one would come if all came at that speed.
    next: Duration,
}

impl Speed {
    fn new(per_second: u32, at_once: u32) -> Self {
        let each = Duration::from_secs(1) / per_second;
        Self {
            each,
            early: each * (at_once - 1),
            next: Duration::ZERO,
        }
    }

    fn allows(&mut self, now: Duration) -> bool {
        let next = self.next.max(now);
        let allows = next - now <= self.early;
        if allows {
            self.next = next + self.each;
        }
        allows
    }
}

/// Why there was no answer. Only counted, because a stranger decides how often it happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refused {
    Size,
    Code,
    Signature,
    Form,
    Copied,
    Stranger,
    Number,
    TooMany,
}

const REFUSED: [(Refused, &str); 8] = [
    (Refused::Size, "of another size"),
    (Refused::Code, "without a code that is good"),
    (Refused::Signature, "with a wrong signature"),
    (Refused::Form, "of another form"),
    (Refused::Copied, "copied"),
    (Refused::Stranger, "from another address or run"),
    (Refused::Number, "with a number that cannot be"),
    (Refused::TooMany, "too many"),
];

/// One code and who uses it.
struct Place {
    number: u8,
    key: Key,
    /// When it was first used.
    begun: Option<Duration>,
    ended: bool,
    answers: u32,
    run: Option<u64>,
    address: Option<SocketAddrV4>,
    /// When the last proof that was used was made.
    proved: Option<u64>,
    heard: Duration,
    /// One bit for each probe.
    arrived: Box<[u8]>,
    /// One more than the highest that arrived.
    next: u32,
    /// The highest count of the questions about them.
    asked: Option<u32>,
    packets: Speed,
    hellos: Speed,
    /// Probes for which the limits had no room.
    limited: u32,
    /// Answers that did not leave.
    not_sent: u32,
    /// Over all runs.
    count: u32,
    told: Told,
}

/// What the log said about a code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Told {
    Nothing,
    Began(Duration),
    Ended,
}

impl Place {
    fn new(code: &Code) -> Self {
        Self {
            number: code.number,
            key: Key::new(&code.secret),
            begun: None,
            ended: false,
            answers: 0,
            run: None,
            address: None,
            proved: None,
            heard: Duration::ZERO,
            arrived: vec![0; PROBES as usize / 8].into(),
            next: 0,
            asked: None,
            packets: Speed::new(SPEED, AT_ONCE),
            hellos: Speed::new(HELLOS, 4),
            limited: 0,
            not_sent: 0,
            count: 0,
            told: Told::Nothing,
        }
    }

    fn is_over(&self, now: Duration) -> bool {
        let is_old = self.begun.is_some_and(|begun| now >= begun + LIFE);
        self.ended || is_old || self.answers >= ANSWERS
    }

    fn is_here(&self, now: Duration) -> bool {
        self.begun.is_some() && !self.is_over(now) && now < self.heard + AWAY
    }

    fn has(&self, probe: u32) -> bool {
        self.arrived[probe as usize / 8] >> (probe % 8) & 1 == 1
    }

    /// When this began, if it is the client that proved its address. After a long silence somebody else can have the
    /// place, so then it has to ask for one again.
    fn begun_by(&self, now: Duration, run: u64, from: SocketAddrV4) -> Result<Duration, Refused> {
        let is_known = self.run == Some(run) && self.address == Some(from) && self.is_here(now);
        self.begun.filter(|_| is_known).ok_or(Refused::Stranger)
    }

    /// A probe arrived. Returns which of the ones before it did.
    fn take(&mut self, now: Duration, number: u32) -> Result<History, Refused> {
        if number >= PROBES || number >= self.next.saturating_add(AHEAD) {
            return Err(Refused::Number);
        }
        if self.has(number) {
            return Err(Refused::Copied);
        }
        self.arrived[number as usize / 8] |= 1 << (number % 8);
        self.next = self.next.max(number + 1);
        self.heard = now;
        self.count += 1;
        Ok(self.before(number))
    }

    /// Which of the ones before this number arrived.
    fn before(&self, number: u32) -> History {
        let mut history = NOTHING;
        for bit in 0..HISTORY {
            let probe = (number + bit).checked_sub(HISTORY);
            if probe.is_some_and(|probe| self.has(probe)) {
                history[bit as usize / 8] |= 1 << (bit % 8);
            }
        }
        history
    }
}

pub struct Server {
    places: Vec<Place>,
    /// Signs the proofs. Nobody else has it, and it is gone when the server ends.
    proofs: hmac::Key,
    last_proof: u64,
    ends: Duration,
    /// The time of the day at the start, in seconds since 1970.
    clock: u64,
    all: Speed,
    /// Not read in time, if there is a count of that.
    dropped: Option<u32>,
    /// How often there was none, after there had been one.
    not_counted: u32,
    /// Who got the last answer, if it was more than a proof.
    answered: Option<usize>,
    looked: Option<Duration>,
    /// Before this, the moments can be too late.
    trusted: Duration,
    refused: [u64; REFUSED.len()],
    told_refused: Duration,
}

impl Server {
    /// `secret` is random and new for each start. `clock` is the time of the day, in seconds since 1970. Times count
    /// from now on.
    pub fn new(codes: &[Code], secret: &[u8; 32], clock: u64, lasts: Duration) -> Self {
        Self {
            places: codes.iter().map(Place::new).collect(),
            proofs: hmac::Key::new(hmac::HMAC_SHA256, secret),
            last_proof: 0,
            ends: lasts,
            clock,
            all: Speed::new(SPEED_OF_ALL, AT_ONCE * PLACES as u32),
            dropped: None,
            not_counted: 0,
            answered: None,
            looked: None,
            trusted: Duration::ZERO,
            refused: [0; REFUSED.len()],
            told_refused: Duration::ZERO,
        }
    }

    /// How many packets arrived here that nobody read in time, since the start. `None` if there is no count. A system can
    /// have none at all, but one that is gone can hide that packets got lost, so then it is as if they did.
    pub fn set_dropped(&mut self, count: Option<u64>) {
        match count {
            Some(count) => self.dropped = Some(count as u32),
            None if self.dropped.is_some() => self.not_counted = self.not_counted.wrapping_add(1),
            None => {}
        }
    }

    /// The last answer could not be sent. A proof is not missed by anybody who measures.
    pub fn not_sent(&mut self) {
        if let Some(n) = self.answered {
            self.places[n].not_sent = self.places[n].not_sent.wrapping_add(1);
        }
    }

    /// The loop that reads what comes in is here. Say so each time before [`receive`](Self::receive), and every few
    /// milliseconds if nothing comes in.
    pub fn looks(&mut self, now: Duration) {
        if self.looked.is_some_and(|looked| now > looked + LATE) {
            self.trusted = now + NOT_TRUSTED;
        }
        self.looked = Some(now);
    }

    fn trouble(&self, n: usize) -> Trouble {
        let place = &self.places[n];
        let dropped = self.dropped.unwrap_or_default();
        Trouble {
            dropped: dropped
                .wrapping_add(self.not_counted)
                .wrapping_add(place.not_sent),
            limited: place.limited,
        }
    }

    /// Nothing is answered any more.
    pub fn is_over(&self, now: Duration) -> bool {
        now >= self.ends
    }

    /// The answer to what came in, if it gets one.
    pub fn receive(&mut self, now: Duration, from: SocketAddrV4, bytes: &[u8]) -> Option<Packet> {
        if self.is_over(now) {
            return None;
        }
        self.answer(now, from, bytes).unwrap_or_else(|refused| {
            let place = REFUSED.iter().position(|(other, _)| *other == refused);
            self.refused[place.unwrap_or_default()] += 1;
            None
        })
    }

    fn answer(
        &mut self,
        now: Duration,
        from: SocketAddrV4,
        bytes: &[u8],
    ) -> Result<Option<Packet>, Refused> {
        let packet: &Packet = bytes.try_into().map_err(|_| Refused::Size)?;
        let is_it = |place: &Place| place.number == code_of(packet) && !place.is_over(now);
        let n = self.places.iter().position(is_it).ok_or(Refused::Code)?;
        let (run, question) = open(&self.places[n].key, packet).map_err(|wrong| match wrong {
            Wrong::Signature => Refused::Signature,
            Wrong::Form => Refused::Form,
        })?;
        // What the limits refuse gets no answer. A hello and a question change nothing then, and a probe did arrive.
        let answer = match question {
            Question::Hello { proof, next } => {
                match proof.filter(|proof| self.is_proof(now, from, n, proof)) {
                    Some(proof) => self.begin(now, from, n, run, proof, next)?,
                    None => {
                        self.allow(now, n, true)?;
                        Answer::Proof(self.prove(now, from, n))
                    }
                }
            }
            Question::Probe(number) => {
                let place = &mut self.places[n];
                let since = now.saturating_sub(place.begun_by(now, run, from)?);
                let before = place.take(now, number)?;
                self.allow(now, n, false).inspect_err(|_| {
                    // Not for the other kinds: those can be copies, and may not spoil what is measured.
                    self.places[n].limited = self.places[n].limited.wrapping_add(1);
                })?;
                Answer::Arrived(Arrived {
                    probe: number,
                    at: (since.as_micros() / 10) as u32,
                    late: now < self.trusted,
                    trouble: self.trouble(n),
                    before,
                })
            }
            Question::Ask { before, count } => {
                self.places[n].begun_by(now, run, from)?;
                if before > PROBES {
                    return Err(Refused::Number);
                }
                if self.places[n].asked.is_some_and(|last| count <= last) {
                    return Err(Refused::Copied);
                }
                self.allow(now, n, false)?;
                self.places[n].asked = Some(count);
                self.places[n].heard = now;
                Answer::History {
                    before,
                    arrived: self.places[n].before(before),
                    trouble: self.trouble(n),
                }
            }
            Question::End => {
                self.places[n].begun_by(now, run, from)?;
                self.places[n].ended = true;
                return Ok(None);
            }
        };
        self.answered = (!matches!(answer, Answer::Proof(_))).then_some(n);
        let place = &mut self.places[n];
        place.answers += 1;
        Ok(Some(seal(&place.key, place.number, run, &answer)))
    }

    /// Whether the limits have room for one more answer. Only for what gets one otherwise, so nobody can use them up
    /// with copied packets, apart from hellos without a proof.
    fn allow(&mut self, now: Duration, n: usize, is_hello: bool) -> Result<(), Refused> {
        let place = &mut self.places[n];
        // The own limits go first. Whoever sends too much takes nothing from the others then.
        let has_room = (!is_hello || place.hellos.allows(now))
            && place.packets.allows(now)
            && self.all.allows(now);
        has_room.then_some(()).ok_or(Refused::TooMany)
    }

    /// Somebody proved an address and wants to begin, or to go on.
    fn begin(
        &mut self,
        now: Duration,
        from: SocketAddrV4,
        n: usize,
        run: u64,
        proof: Proof,
        next: u32,
    ) -> Result<Answer, Refused> {
        if next > PROBES {
            return Err(Refused::Number);
        }
        let others = self.places.iter().enumerate();
        let others = others.filter(|(other, place)| *other != n && place.is_here(now));
        let others = others.count();
        let place = &self.places[n];
        let is_new = place.proved.is_none_or(|last| proof.at > last);
        if !is_new && (place.run != Some(run) || place.address != Some(from)) {
            return Err(Refused::Copied);
        }
        self.allow(now, n, true)?;
        let place = &mut self.places[n];
        let is_late = place.begun.is_none() && now + WHOLE > self.ends;
        if is_late || others >= PLACES {
            return Ok(Answer::No);
        }
        if is_new {
            if place.run != Some(run) {
                place.arrived.fill(0);
                place.next = 0;
                place.asked = None;
            }
            place.run = Some(run);
            place.address = Some(from);
            place.proved = Some(proof.at);
            place.next = place.next.max(next);
            place.heard = now;
        }
        let begun = *place.begun.get_or_insert(now);
        let left = (begun + LIFE).min(self.ends).saturating_sub(now);
        Ok(Answer::Begin {
            left: left.as_secs() as u32,
            clock: self.clock + now.as_secs(),
            trouble: self.trouble(n),
        })
    }

    fn sign(&self, from: SocketAddrV4, n: usize, at: u64) -> [u8; 15] {
        let mut signed = [0; 15];
        signed[..4].copy_from_slice(&from.ip().octets());
        signed[4..6].copy_from_slice(&from.port().to_be_bytes());
        signed[6] = self.places[n].number;
        signed[7..].copy_from_slice(&at.to_be_bytes());
        signed
    }

    /// No two proofs have the same time, so of two there is always one that is newer.
    fn prove(&mut self, now: Duration, from: SocketAddrV4, n: usize) -> Proof {
        let at = (now.as_micros() as u64).max(self.last_proof + 1);
        self.last_proof = at;
        let signed = hmac::sign(&self.proofs, &self.sign(from, n, at));
        let mut tag = [0; 32];
        tag.copy_from_slice(signed.as_ref());
        Proof { at, tag }
    }

    fn is_proof(&self, now: Duration, from: SocketAddrV4, n: usize, proof: &Proof) -> bool {
        let is_young = now <= Duration::from_micros(proof.at).saturating_add(PROOF_LIFE);
        let signed = self.sign(from, n, proof.at);
        is_young && hmac::verify(&self.proofs, &signed, &proof.tag).is_ok()
    }

    /// Lines for the log, without addresses and codes. How many there are only depends on the time and the number of
    /// codes, and not on what comes in. Ask every second or so, and once more at the end.
    pub fn news(&mut self, now: Duration) -> Vec<String> {
        let mut news = Vec::new();
        let ends = self.is_over(now);
        for place in &mut self.places {
            let Some(begun) = place.begun else { continue };
            let count = format!(
                "code {}: {} min, {} packets arrived, {} answers",
                place.number,
                now.saturating_sub(begun).as_secs() / 60,
                place.count,
                place.answers
            );
            match place.told {
                Told::Nothing => {
                    news.push(format!("code {}: begins", place.number));
                    place.told = Told::Began(now);
                }
                Told::Began(_) if ends || place.is_over(now) => {
                    news.push(format!("{count}, and ends"));
                    place.told = Told::Ended;
                }
                Told::Began(last) if now >= last + NEWS => {
                    news.push(count);
                    place.told = Told::Began(now);
                }
                Told::Began(_) | Told::Ended => {}
            }
        }
        if ends || now >= self.told_refused + REFUSED_NEWS {
            self.told_refused = now;
            let refused = self.refused.iter().zip(REFUSED);
            let refused = refused.filter(|(count, _)| **count > 0);
            let refused: Vec<String> = refused
                .map(|(count, (_, what))| format!("{count} {what}"))
                .collect();
            let refused = match refused.is_empty() {
                true => "nothing".into(),
                false => refused.join(", "),
            };
            news.push(format!(
                "not answered since the start: {refused}; not read in time: {}",
                self.dropped
                    .map_or("not known".into(), |count| count.to_string())
            ));
        }
        news
    }
}
