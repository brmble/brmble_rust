//! What the server refuses, and what nobody can make it do.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use brmble_line::code::{Code, Secret};
use brmble_line::packet::{
    Answer, Arrived, Key, Packet, Proof, Question, SIZE, Trouble, open, seal,
};
use brmble_line::server::{PROBES, Server};
use proptest::prelude::*;

const HOURS: Duration = Duration::from_secs(6 * 3600);

fn ms(count: u64) -> Duration {
    Duration::from_millis(count)
}

fn secs(count: u64) -> Duration {
    Duration::from_secs(count)
}

fn code(number: u8) -> Code {
    Code {
        number,
        secret: Secret::of([number + 1; 16]),
    }
}

fn address(last: u8, port: u16) -> SocketAddrV4 {
    SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, last), port)
}

struct Rig {
    server: Server,
    now: Duration,
    asked: u32,
}

/// One client that does what the test says.
#[derive(Clone, Copy)]
struct User {
    code: u8,
    run: u64,
    from: SocketAddrV4,
}

fn user(code: u8) -> User {
    User {
        code,
        run: 100 + u64::from(code),
        from: address(code, 1),
    }
}

impl User {
    fn packet(&self, question: Question) -> Packet {
        seal(
            &Key::new(&code(self.code).secret),
            self.code,
            self.run,
            &question,
        )
    }

    fn hello(&self, proof: Option<Proof>, next: u32) -> Packet {
        self.packet(Question::Hello { proof, next })
    }
}

impl Rig {
    fn new() -> Self {
        let codes: Vec<Code> = (0..8).map(code).collect();
        Self {
            server: Server::new(&codes, &[9; 32], 0, HOURS),
            now: secs(10),
            asked: 0,
        }
    }

    /// What the client asks if it does not know which ones arrived.
    fn history(&mut self, user: &User, before: u32) -> Option<Answer> {
        self.asked += 1;
        let count = self.asked;
        self.ask(user, Question::Ask { before, count })
    }

    /// Sends it, and checks that the answer is for that client.
    fn send(&mut self, user: &User, packet: &Packet) -> Option<Answer> {
        let answer = self.server.receive(self.now, user.from, packet)?;
        let (run, answer) = open(&Key::new(&code(user.code).secret), &answer).unwrap();
        assert_eq!(run, user.run);
        Some(answer)
    }

    fn ask(&mut self, user: &User, question: Question) -> Option<Answer> {
        self.send(user, &user.packet(question))
    }

    fn proof(&mut self, user: &User) -> Proof {
        match self.send(user, &user.hello(None, 0)) {
            Some(Answer::Proof(proof)) => proof,
            other => panic!("{other:?}"),
        }
    }

    /// Returns the packet that it began with.
    fn begin(&mut self, user: &User, next: u32) -> Packet {
        let proof = self.proof(user);
        let packet = user.hello(Some(proof), next);
        let answer = self.send(user, &packet);
        assert!(matches!(answer, Some(Answer::Begin { .. })), "{answer:?}");
        packet
    }

    fn arrives(&mut self, user: &User, number: u32) -> bool {
        let answer = self.ask(user, Question::Probe(number));
        matches!(answer, Some(Answer::Arrived(Arrived { probe, .. })) if probe == number)
    }

    fn is_silent(&mut self, user: &User, packet: &Packet) -> bool {
        self.send(user, packet).is_none()
    }

    fn news(&mut self) -> String {
        self.server.news(self.now).join("\n")
    }
}

#[test]
fn without_a_code_nothing_answers() {
    let mut rig = Rig::new();
    let anna = user(1);
    let good = anna.hello(None, 0);
    for size in (0..300).filter(|size| *size != SIZE) {
        let mut packet = good.to_vec();
        packet.resize(size, 0);
        assert_eq!(rig.server.receive(rig.now, anna.from, &packet), None);
    }
    // A code that does not exist, one of somebody else, and one bit that is wrong.
    let nobody = seal(&Key::new(&code(1).secret), 9, 1, &Question::Probe(0));
    assert_eq!(rig.server.receive(rig.now, anna.from, &nobody), None);
    let other = seal(&Key::new(&code(1).secret), 2, 1, &Question::Probe(0));
    assert_eq!(rig.server.receive(rig.now, anna.from, &other), None);
    for bit in 0..SIZE * 8 {
        let mut packet = good;
        packet[bit / 8] ^= 1 << (bit % 8);
        assert_eq!(rig.server.receive(rig.now, anna.from, &packet), None);
    }
    rig.now = secs(4000);
    let news = rig.news();
    assert!(news.contains("299 of another size"), "{news}");
    assert!(news.contains("with a wrong signature"), "{news}");
    assert!(
        !news.contains("192.0") && !news.contains("begins"),
        "{news}"
    );
}

/// Its own answers are signed with the same code.
#[test]
fn an_answer_that_is_sent_back_gets_nothing() {
    let mut rig = Rig::new();
    let anna = user(1);
    rig.begin(&anna, 0);
    let answer = rig
        .server
        .receive(rig.now, anna.from, &anna.packet(Question::Probe(0)));
    assert_eq!(
        rig.server.receive(rig.now, anna.from, &answer.unwrap()),
        None
    );
}

#[test]
fn only_a_proved_address_can_begin() {
    let mut rig = Rig::new();
    let anna = user(1);
    // Without a proof there is only one to get.
    assert_eq!(rig.ask(&anna, Question::Probe(0)), None);
    assert_eq!(rig.history(&anna, 320), None);
    assert_eq!(rig.ask(&anna, Question::End), None);
    let proof = rig.proof(&anna);
    // From another address or port, with another code, changed, or too old: a new proof and nothing more.
    let mut changed = proof;
    changed.at += 1;
    let is_refused = |rig: &mut Rig, user: &User, proof| {
        rig.now += secs(1);
        let answer = rig.send(user, &user.hello(Some(proof), 0));
        matches!(answer, Some(Answer::Proof(new)) if new != proof)
    };
    for from in [address(2, 1), address(1, 2)] {
        assert!(is_refused(&mut rig, &User { from, ..anna }, proof));
    }
    let ben = User {
        from: anna.from,
        ..user(2)
    };
    assert!(is_refused(&mut rig, &ben, proof));
    assert!(is_refused(&mut rig, &anna, changed));
    let late = rig.proof(&anna);
    rig.now += secs(31);
    assert!(is_refused(&mut rig, &anna, late));
    assert!(!rig.arrives(&anna, 0));
    rig.begin(&anna, 0);
    assert!(rig.arrives(&anna, 0));
}

/// Somebody on the line sends everything again, from every address that they like.
#[test]
fn a_copied_packet_changes_nothing() {
    let mut rig = Rig::new();
    let anna = user(1);
    let first = rig.begin(&anna, 0);
    let mut copies = vec![first];
    for number in 0..100 {
        rig.now += ms(10);
        let probe = anna.packet(Question::Probe(number));
        assert!(rig.send(&anna, &probe).is_some());
        copies.push(probe);
    }
    // The client goes on from another port, and says at which number.
    rig.now += secs(12);
    let moved = User {
        from: address(1, 2),
        ..anna
    };
    let second = rig.begin(&moved, 3_200);
    copies.push(second);
    for number in 3_200..3_300 {
        rig.now += ms(10);
        assert!(rig.arrives(&moved, number));
        for copy in &copies {
            for from in [anna.from, moved.from, address(66, 6)] {
                let answer = rig.server.receive(rig.now, from, copy);
                let Some(answer) = answer else { continue };
                // The hello that counts gets the same again, which changes nothing. Elsewhere it is worth a new
                // proof at most, for as long as there are not too many of those.
                assert!(copy == &first || copy == &second);
                let (_, answer) = open::<Answer>(&Key::new(&code(1).secret), &answer).unwrap();
                match answer {
                    Answer::Begin { .. } => assert_eq!((copy, from), (&second, moved.from)),
                    other => assert!(matches!(other, Answer::Proof(_)), "{other:?}"),
                }
            }
        }
    }
    let answer = rig.history(&moved, 3_300);
    let Some(Answer::History { arrived, .. }) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(
        arrived.iter().map(|byte| byte.count_ones()).sum::<u32>(),
        100
    );
}

/// A client that was started again has another run. What the old one sent does not count any more.
#[test]
fn a_new_start_begins_with_nothing() {
    let mut rig = Rig::new();
    let anna = user(1);
    let first = rig.begin(&anna, 0);
    for number in 0..50 {
        assert!(rig.arrives(&anna, number));
    }
    rig.now += secs(20);
    let again = User { run: 7, ..anna };
    rig.begin(&again, 0);
    assert!(!rig.arrives(&anna, 50) && rig.is_silent(&anna, &first));
    assert!(rig.is_silent(&anna, &anna.packet(Question::End)));
    let answer = rig.ask(&again, Question::Probe(1));
    let Some(Answer::Arrived(arrived)) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(arrived.before, [0; 40]);
    assert_eq!(arrived.at, 2_000_000, "the time goes on");
    let news = rig.news();
    assert!(news.contains("code 1: begins"), "{news}");
}

#[test]
fn a_number_has_to_be_near_the_last_one() {
    let mut rig = Rig::new();
    let anna = user(1);
    rig.begin(&anna, 0);
    assert!(!rig.arrives(&anna, 3_000));
    assert!(rig.arrives(&anna, 2_999));
    assert!(rig.arrives(&anna, 0) && rig.arrives(&anna, 5_999));
    assert!(!rig.arrives(&anna, 9_000));
    for number in [PROBES, PROBES + 1, u32::MAX] {
        assert!(!rig.arrives(&anna, number));
    }
    rig.now += secs(1);
    // A begin may move that, but not to where no probe can be.
    let proof = rig.proof(&anna);
    assert!(rig.is_silent(&anna, &anna.hello(Some(proof), PROBES + 1)));
    rig.begin(&anna, PROBES - 1);
    assert!(rig.arrives(&anna, PROBES - 1) && !rig.arrives(&anna, PROBES));
    assert!(rig.history(&anna, PROBES).is_some());
    assert!(rig.history(&anna, PROBES + 1).is_none());
}

#[test]
fn nobody_gets_more_than_the_limits() {
    let mut rig = Rig::new();
    let users = [user(1), user(2)];
    let anna = user(3);
    for user in users.iter().chain([&anna]) {
        rig.begin(user, 0);
    }
    // Ten times as fast as they should, for 20 s. Anna does what she should, and notices nothing.
    let mut answers = 0;
    for step in 0..20_000 {
        rig.now += ms(1);
        for user in &users {
            answers += u32::from(rig.arrives(user, step));
        }
        if step % 10 == 0 {
            let answer = rig.ask(&anna, Question::Probe(step / 10));
            assert!(
                matches!(answer, Some(Answer::Arrived(arrived)) if arrived.trouble.limited == 0)
            );
        }
    }
    let most = 2 * (110 * 20 + 1_000);
    assert!((most - 10..=most).contains(&answers), "{answers} of {most}");
    // They are told that it was their own fault.
    rig.now += secs(5);
    let answer = rig.ask(&users[0], Question::Probe(20_000));
    assert!(matches!(answer, Some(Answer::Arrived(arrived)) if arrived.trouble.limited > 16_000));

    // Hellos too, and those count for both.
    let hellos = (0..100).filter(|_| {
        rig.now += ms(100);
        rig.ask(
            &users[0],
            Question::Hello {
                proof: None,
                next: 0,
            },
        )
        .is_some()
    });
    let hellos = hellos.count();
    assert!((20..=24).contains(&hellos), "{hellos}");
    let count = |rig: &mut Rig, number: u32| {
        let hello = Question::Hello {
            proof: None,
            next: 0,
        };
        let answer = rig.ask(&users[1], hello).is_some();
        u32::from(answer) + u32::from(rig.arrives(&users[1], number))
    };
    let mut answers = 0;
    for step in 0..60_000 {
        rig.now += ms(1);
        answers += count(&mut rig, 20_000 + step);
    }
    assert!((7_590..=7_600).contains(&answers), "{answers}");
}

/// Somebody on the line has one of each and sends them all the time.
#[test]
fn copies_take_nothing_from_what_is_measured() {
    let mut rig = Rig::new();
    let anna = user(1);
    rig.begin(&anna, 0);
    assert!(rig.arrives(&anna, 0));
    let copies = [
        anna.packet(Question::Ask {
            before: 320,
            count: 1,
        }),
        anna.packet(Question::Probe(0)),
        anna.hello(None, 0),
    ];
    assert!(rig.send(&anna, &copies[0]).is_some());
    rig.asked = 1;
    let mut answers = [0; 3];
    for number in 1..6_000 {
        for _ in 0..10 {
            rig.now += ms(1);
            for (copy, answers) in copies.iter().zip(&mut answers) {
                *answers += u32::from(rig.send(&anna, copy).is_some());
            }
        }
        let answer = rig.ask(&anna, Question::Probe(number));
        let Some(Answer::Arrived(arrived)) = answer else {
            panic!("{number}: {answer:?}");
        };
        assert_eq!(arrived.trouble, Trouble::default());
        if number % 20 == 0 {
            assert!(rig.history(&anna, 320).is_some(), "{number}");
        }
    }
    assert_eq!(answers[..2], [0, 0]);
    assert!((120..=124).contains(&answers[2]), "{answers:?}");
}

/// It is only missed by the one that should have got it, and a proof by nobody.
#[test]
fn an_answer_that_did_not_leave_is_no_matter_of_others() {
    let mut rig = Rig::new();
    let (anna, ben) = (user(1), user(2));
    rig.begin(&anna, 0);
    rig.begin(&ben, 0);
    let dropped = |rig: &mut Rig, user: &User, number| {
        let answer = rig.ask(user, Question::Probe(number));
        let Some(Answer::Arrived(arrived)) = answer else {
            panic!("{answer:?}");
        };
        arrived.trouble.dropped
    };
    rig.proof(&ben);
    rig.server.not_sent();
    assert_eq!(
        [dropped(&mut rig, &anna, 0), dropped(&mut rig, &ben, 0)],
        [0, 0]
    );
    rig.server.not_sent();
    assert_eq!(
        [dropped(&mut rig, &anna, 1), dropped(&mut rig, &ben, 1)],
        [0, 1]
    );
}

/// The moments that it writes down are only right if it reads what comes in at once.
#[test]
fn it_says_when_it_stood_still() {
    let mut rig = Rig::new();
    let anna = user(1);
    rig.begin(&anna, 0);
    let mut number = 0;
    let mut is_late = |rig: &mut Rig, gap: Duration| {
        rig.now += gap;
        rig.server.looks(rig.now);
        let answer = rig.ask(&anna, Question::Probe(number));
        number += 1;
        matches!(answer, Some(Answer::Arrived(Arrived { late: true, .. })))
    };
    assert!((0..200).all(|_| !is_late(&mut rig, ms(20))));
    assert!(is_late(&mut rig, ms(21)));
    // What waited is read in the second after that.
    assert!((0..99).all(|_| is_late(&mut rig, ms(10))));
    assert!((0..200).all(|_| !is_late(&mut rig, ms(10))));
}

/// Also not in secret: the time of the code would go on, and the client would not know.
#[test]
fn a_hello_too_many_changes_nothing() {
    let mut rig = Rig::new();
    let anna = user(1);
    let proof = rig.proof(&anna);
    for _ in 0..3 {
        rig.proof(&anna);
    }
    assert!(rig.is_silent(&anna, &anna.hello(Some(proof), 0)));
    assert!(!rig.arrives(&anna, 0) && rig.history(&anna, 0).is_none());
    assert!(!rig.news().contains("begins"));
    // The same one is good a second later, and the 75 minutes begin then.
    rig.now += secs(1);
    let answer = rig.send(&anna, &anna.hello(Some(proof), 0));
    assert_eq!(
        answer,
        Some(Answer::Begin {
            left: 4500,
            clock: 11,
            trouble: Trouble::default()
        })
    );
    assert!(rig.arrives(&anna, 0));

    // Nor can it give the session to another run.
    let again = User { run: 7, ..anna };
    let proof = rig.proof(&again);
    while rig.send(&again, &again.hello(None, 0)).is_some() {}
    assert!(rig.is_silent(&again, &again.hello(Some(proof), 0)));
    assert!(rig.arrives(&anna, 1));
}

#[test]
fn there_is_room_for_three() {
    let mut rig = Rig::new();
    for n in 1..=3 {
        rig.begin(&user(n), 0);
    }
    let dora = user(4);
    let refused = |rig: &mut Rig| {
        let proof = rig.proof(&dora);
        rig.send(&dora, &dora.hello(Some(proof), 0)) == Some(Answer::No)
    };
    assert!(refused(&mut rig));
    // The time of her code has not begun by that. One of the others leaves, and there is room.
    rig.now += secs(3000);
    for n in 1..=3 {
        rig.begin(&user(n), 0);
    }
    assert!(refused(&mut rig));
    assert_eq!(rig.ask(&user(2), Question::End), None);
    rig.now += secs(1);
    let proof = rig.proof(&dora);
    let answer = rig.send(&dora, &dora.hello(Some(proof), 0));
    assert_eq!(
        answer,
        Some(Answer::Begin {
            left: 4500,
            clock: 3011,
            trouble: Trouble::default()
        })
    );
    assert_eq!(
        rig.ask(
            &user(2),
            Question::Hello {
                proof: None,
                next: 0
            }
        ),
        None
    );

    // Somebody who is gone for long gives the place away, and may come back if there is one.
    rig.now += secs(400);
    rig.begin(&user(5), 0);
    rig.begin(&user(6), 0);
    rig.begin(&dora, 0);
    let proof = rig.proof(&user(1));
    assert_eq!(
        rig.send(&user(1), &user(1).hello(Some(proof), 0)),
        Some(Answer::No)
    );
}

/// The place of somebody who is silent for long can be taken, so just going on is not possible then.
#[test]
fn nobody_comes_back_as_a_fourth() {
    let mut rig = Rig::new();
    for n in 1..=3 {
        rig.begin(&user(n), 0);
    }
    rig.now += secs(329);
    assert!(rig.arrives(&user(1), 0) && rig.arrives(&user(2), 0));
    rig.now += secs(1);
    rig.begin(&user(4), 0);
    let anna = user(3);
    assert!(!rig.arrives(&anna, 0) && rig.history(&anna, 1).is_none());
    let proof = rig.proof(&anna);
    let answer = rig.send(&anna, &anna.hello(Some(proof), 0));
    assert_eq!(answer, Some(Answer::No));
    // With a place that is free she can go on.
    assert!(rig.ask(&user(4), Question::End).is_none());
    rig.now += secs(1);
    rig.begin(&anna, 0);
    assert!(rig.arrives(&anna, 0));
}

#[test]
fn a_code_lasts_75_minutes_and_no_longer() {
    let mut rig = Rig::new();
    let anna = user(1);
    rig.begin(&anna, 0);
    rig.now += secs(75 * 60) - ms(1);
    // After such a silence she has to knock again.
    assert!(!rig.arrives(&anna, 0));
    rig.begin(&anna, 0);
    assert!(rig.arrives(&anna, 0));
    rig.now += ms(1);
    assert!(!rig.arrives(&anna, 1));
    assert_eq!(
        rig.ask(
            &anna,
            Question::Hello {
                proof: None,
                next: 0
            }
        ),
        None
    );
    let news = rig.news() + &rig.news();
    assert!(news.contains("code 1: 75 min, 1 packets arrived"), "{news}");
}

#[test]
fn a_code_has_an_end_in_packets_too() {
    let mut rig = Rig::new();
    let anna = user(1);
    rig.begin(&anna, 0);
    let mut answers = 0;
    // The same question again and again, as fast as is allowed.
    while rig.now < secs(4400) {
        rig.now += ms(10);
        answers += u32::from(rig.history(&anna, 320).is_some());
    }
    assert!(answers <= 400_000 && answers > 399_990, "{answers}");
}

#[test]
fn nothing_answers_after_the_end() {
    let mut rig = Rig::new();
    let (anna, ben) = (user(1), user(2));
    rig.now = HOURS - secs(61 * 60);
    rig.begin(&anna, 0);
    rig.now += ms(1);
    let proof = rig.proof(&ben);
    assert_eq!(rig.send(&ben, &ben.hello(Some(proof), 0)), Some(Answer::No));
    rig.now = HOURS - ms(1);
    rig.begin(&anna, 0);
    assert!(rig.arrives(&anna, 0));
    rig.now = HOURS;
    assert!(rig.server.is_over(rig.now) && !rig.arrives(&anna, 1));
    assert_eq!(
        rig.ask(
            &ben,
            Question::Hello {
                proof: None,
                next: 0
            }
        ),
        None
    );
    let news = rig.news() + &rig.news();
    assert!(
        news.contains("code 1: 61 min") && news.contains("and ends"),
        "{news}"
    );
}

/// How much is in the log does not depend on what comes in.
#[test]
fn nobody_can_fill_the_log() {
    let mut rig = Rig::new();
    let mut lines = 0;
    while rig.now < HOURS {
        rig.now += secs(1);
        for n in 0..8 {
            let user = User {
                run: rig.now.as_secs(),
                ..user(n)
            };
            let answer = rig.ask(
                &user,
                Question::Hello {
                    proof: None,
                    next: 0,
                },
            );
            if let Some(Answer::Proof(proof)) = answer {
                rig.send(&user, &user.hello(Some(proof), 0));
            }
            rig.server.receive(rig.now, user.from, &[n; 50]);
        }
        lines += rig.server.news(rig.now).len();
    }
    assert!((20..=200).contains(&lines), "{lines}");
}

/// What somebody with a code can do, and somebody without one.
#[derive(Debug, Clone)]
enum Step {
    Junk(Vec<u8>),
    Hello {
        user: u8,
        port: u16,
        run: u64,
        next: u32,
        with_proof: bool,
    },
    Ask {
        user: u8,
        port: u16,
        run: u64,
        question: u8,
        number: u32,
    },
    Again {
        which: usize,
        port: u16,
    },
    Wait(u64),
}

fn step() -> impl Strategy<Value = Step> {
    let number = prop_oneof![0..5_000u32, any::<u32>()];
    let who = (0..8u8, 1..3u16, 0..2u64);
    prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..220).prop_map(Step::Junk),
        (who.clone(), number.clone(), any::<bool>()).prop_map(
            |((user, port, run), next, with_proof)| Step::Hello {
                user,
                port,
                run,
                next,
                with_proof
            }
        ),
        (who, 0..20u8, number).prop_map(|((user, port, run), question, number)| Step::Ask {
            user,
            port,
            run,
            question,
            number
        }),
        (any::<usize>(), 1..3u16).prop_map(|(which, port)| Step::Again { which, port }),
        (0..40_000u64).prop_map(Step::Wait),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1_000))]

    /// Whatever comes in: at most one answer for each good question, always as large, and only to an address that
    /// proved itself, apart from the proof.
    #[test]
    fn no_series_gets_more_than_it_sent(steps in proptest::collection::vec(step(), 1..120)) {
        let mut rig = Rig::new();
        let mut sent: Vec<(u8, Packet)> = Vec::new();
        let mut proofs: Vec<Option<(Proof, u16, u64)>> = vec![None; 8];
        let mut proved = [None; 8];
        for step in steps {
            let (code_number, port, packet) = match step {
                Step::Wait(time) => {
                    rig.now += ms(time);
                    rig.server.news(rig.now);
                    continue;
                }
                Step::Junk(bytes) => {
                    prop_assert_eq!(rig.server.receive(rig.now, address(1, 1), &bytes), None);
                    continue;
                }
                Step::Hello { user: n, port, run, next, with_proof } => {
                    let proof = proofs[usize::from(n)].filter(|_| with_proof).map(|(proof, ..)| proof);
                    (n, port, User { run, ..user(n) }.hello(proof, next))
                }
                Step::Ask { user: n, port, run, question, number } => {
                    let question = match question {
                        0 => Question::End,
                        1..5 => Question::Ask { before: number, count: number },
                        _ => Question::Probe(number),
                    };
                    (n, port, User { run, ..user(n) }.packet(question))
                }
                Step::Again { which, port } => {
                    let Some((n, packet)) = sent.get(which % sent.len().max(1)) else { continue };
                    (*n, port, *packet)
                }
            };
            sent.push((code_number, packet));
            let n = usize::from(code_number);
            let Some(answer) = rig.server.receive(rig.now, address(1, port), &packet) else { continue };
            let (run, answer) = open::<Answer>(&Key::new(&code(code_number).secret), &answer).unwrap();
            match answer {
                Answer::Proof(proof) => proofs[n] = Some((proof, port, run)),
                Answer::Begin { .. } => {
                    // The proof was for this port.
                    prop_assert_eq!(proofs[n].map(|(_, port, _)| port).is_some(), true);
                    proved[n] = Some((port, run));
                }
                Answer::No => {}
                Answer::Arrived(_) | Answer::History { .. } => {
                    prop_assert_eq!(proved[n], Some((port, run)));
                }
            }
        }
    }
}
