//! The chat with a real connection to an imagined server.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use brmble_client::chat::{
    Certificate, Chat, ChatConfig, Conversation, End, News, NotSent, Sending, State, Stop, View,
};
use brmble_client::{Fingerprint, Identity};
use brmble_testkit::fake_chat::{FRIEND, FakeChat, Fault, Handshake};
use brmble_testkit::fake_server::ServerCertificate;

const HERE: Conversation = Conversation::Channel(1);
/// Far longer than anything takes on a busy machine.
const LONG: Duration = Duration::from_secs(30);

/// Far shorter than a request lasts by itself.
const SOON: Duration = Duration::from_secs(10);

struct Bench {
    server: FakeChat,
    identity: Identity,
    chat: Chat,
    /// All news so far.
    news: Vec<News>,
}

fn start(server: &FakeChat, identity: &Identity, certificate: Option<Fingerprint>) -> Chat {
    let chat = Chat::start(ChatConfig {
        api: server.api(),
        identity: identity.clone(),
        name: "us".into(),
        certificate,
    })
    .unwrap();
    chat.set_channels(BTreeSet::from([0, 1, 2]));
    chat.open(Some(HERE));
    chat
}

impl Bench {
    fn new() -> Self {
        let server = FakeChat::start().unwrap();
        let identity = Identity::create().unwrap();
        let chat = start(&server, &identity, None);
        Self {
            server,
            identity,
            chat,
            news: Vec::new(),
        }
    }

    /// The first messages are there, and the server knows us.
    fn ready() -> Self {
        let mut bench = Self::new();
        bench.until("it works", |bench| {
            bench.is_live() && bench.view().is_some() && bench.state() == Some(State::Works)
        });
        bench
    }

    fn until(&mut self, what: &str, is_true: impl Fn(&Self) -> bool) {
        let end = Instant::now() + LONG;
        while !is_true(self) {
            assert!(
                Instant::now() < end,
                "never: {what}, {:?}",
                self.news.last()
            );
            let news = self.chat.news(Duration::from_millis(50));
            self.news.extend(news);
        }
    }

    fn state(&self) -> Option<State> {
        self.news.last().map(|news| news.state)
    }

    fn is_live(&self) -> bool {
        self.news.last().is_some_and(|news| news.is_live)
    }

    fn certificates(&self) -> Vec<Certificate> {
        self.news
            .iter()
            .filter_map(|news| news.certificate)
            .collect()
    }

    fn view(&self) -> Option<Arc<View>> {
        self.chat.view(&HERE)
    }

    fn texts(&self) -> Vec<String> {
        let lines = self.view().map(|view| view.lines.clone());
        let lines = lines.unwrap_or_default().into_iter();
        lines.filter_map(|line| line.text).collect()
    }

    fn unread(&self) -> usize {
        self.view().map_or(0, |view| view.unread.count)
    }

    fn user(&self) -> String {
        FakeChat::user(self.identity.hash())
    }

    fn asked(&self, part: &str) -> usize {
        let asked = self.server.asked();
        asked
            .iter()
            .filter(|asked| asked.path.contains(part))
            .count()
    }

    fn starts_again(&mut self) {
        let certificate = self.server.certificate().fingerprint();
        self.news.clear();
        self.chat = start(&self.server, &self.identity, Some(certificate));
    }
}

#[test]
fn messages_go_both_ways() {
    let mut bench = Bench::ready();
    bench.server.write(1, FRIEND, "hello");
    bench.until("it arrives", |bench| bench.texts() == ["hello"]);
    assert_eq!(bench.unread(), 1);
    let line = bench.view().unwrap().lines[0].clone();
    assert!(!line.is_ours && line.user.as_deref() == Some(FRIEND));

    let number = bench.chat.send(HERE, "hello too".into());
    bench.until("ours is there", |bench| {
        bench.texts() == ["hello", "hello too"] && bench.view().unwrap().unsent.is_empty()
    });
    assert_eq!(bench.server.texts(1), ["hello", "hello too"]);
    let stored: Vec<_> = bench.news.iter().flat_map(|news| &news.stored).collect();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        (stored[0].number, stored[0].text.as_str()),
        (number, "hello too")
    );
    // Ours says nothing about what is before it. The window tells what the user saw, and the server hears that.
    assert_eq!(bench.unread(), 1);
    let last = bench.view().unwrap().lines[1].id.clone();
    bench.chat.read(HERE, last);
    bench.until("it is read", |bench| {
        bench.unread() == 0 && bench.server.unread(1, &bench.user()) == 0
    });
}

#[test]
fn what_is_new_is_known_after_a_restart() {
    let mut bench = Bench::ready();
    bench.server.write(1, FRIEND, "one");
    bench.until("it arrives", |bench| bench.unread() == 1);
    let last = bench.view().unwrap().lines[0].id.clone();
    bench.chat.read(HERE, last);
    // The program ends at once.
    let next = start(&bench.server, &bench.identity, None);
    let start = Instant::now();
    std::mem::replace(&mut bench.chat, next).close();
    assert!(
        start.elapsed() < Duration::from_millis(1500),
        "{:?}",
        start.elapsed()
    );
    assert_eq!(bench.server.unread(1, &bench.user()), 0);
    for number in 0..35 {
        bench.server.write(1, FRIEND, &format!("later {number}"));
    }
    bench.starts_again();
    bench.until("it counts", |bench| bench.unread() == 35);
    // Older ones only come when somebody wants them.
    bench.chat.older(HERE);
    bench.until("all are there", |bench| bench.texts().len() == 36);
    let view = bench.view().unwrap();
    assert!(view.is_start && !view.has_older && !view.waits_for_older);
    // The old client reads it.
    bench.server.read(1, &bench.user());
    bench.until("nothing is new", |bench| bench.unread() == 0);
}

/// Only whom the user looks at has its lines in the window.
#[test]
fn another_conversation_has_a_number_and_no_lines() {
    let mut bench = Bench::ready();
    let other = Conversation::Channel(2);
    bench.server.write(2, FRIEND, "over here");
    let view = |bench: &Bench| bench.chat.view(&other);
    bench.until("it counts", |bench| {
        view(bench).is_some_and(|view| view.unread.count == 1)
    });
    let closed = view(&bench).unwrap();
    assert_eq!(closed.lines, []);
    bench.chat.open(Some(other.clone()));
    bench.until("it has lines", |bench| {
        view(bench).unwrap().lines.len() == 1
    });
    assert_eq!(
        closed.newest.as_ref(),
        Some(&view(&bench).unwrap().lines[0].id)
    );
    assert_eq!(bench.view().unwrap().lines, []);
}

/// The certificate is who we are, and the token is a secret.
#[test]
fn the_token_is_only_in_a_header() {
    let mut bench = Bench::ready();
    bench.chat.send(HERE, "hello".into());
    bench.until("it arrives", |bench| bench.texts() == ["hello"]);
    let asked = bench.server.asked();
    for asked in &asked {
        assert_eq!(
            asked.identity,
            Some(bench.identity.hash()),
            "{}",
            asked.path
        );
        assert!(!asked.address.contains("secret"), "{}", asked.address);
        assert_eq!(
            asked.has_token,
            asked.path.starts_with("/_matrix/"),
            "{}",
            asked.path
        );
    }
    assert!(bench.asked("/sync") > 0 && bench.asked("/ws") == 1);
    let connections = bench.server.handshakes().len();
    assert!(
        connections <= 5 && connections < asked.len(),
        "{connections} for {}",
        asked.len()
    );
    let shown = format!("{:?} {:?} {:?}", bench.news, bench.view(), bench.chat);
    assert!(
        !shown.contains("hello") && !shown.contains("secret"),
        "{shown}"
    );
}

/// The rights change, and the server says so through the WebSocket.
#[test]
fn a_no_takes_a_channel_away_at_once() {
    let mut bench = Bench::ready();
    bench.server.write(1, FRIEND, "not for everybody");
    bench.until("it arrives", |bench| bench.unread() == 1);
    bench.server.allow(1, false);
    bench.until("it is gone", |bench| bench.view().is_none());
    bench.chat.send(HERE, "hello?".into());
    bench.until("it says why", |bench| {
        let view = bench.view();
        view.is_some_and(|view| view.unsent[0].sending == Sending::Failed(NotSent::NoRoom))
    });
    assert_eq!(bench.server.texts(1), ["not for everybody"]);
    bench.server.allow(1, true);
    bench.until("it is back", |bench| bench.texts() == ["not for everybody"]);
    // It had no room, and now it has one.
    let number = bench.view().unwrap().unsent[0].number;
    bench.chat.send_again(number);
    bench.until("it left", |bench| bench.texts().len() == 2);
}

#[test]
fn a_message_that_cannot_leave_can_be_taken_back() {
    let mut bench = Bench::ready();
    let empty = bench.chat.send(HERE, "  ".into());
    bench.until("it says why", |bench| {
        let unsent = bench.view().unwrap().unsent.clone();
        unsent
            .first()
            .is_some_and(|it| it.number == empty && it.sending == Sending::Failed(NotSent::Empty))
    });
    bench.chat.take_back(empty);
    bench.until("it is gone", |bench| {
        bench.view().unwrap().unsent.is_empty()
    });
}

/// While it is away, nobody may send Mumble texts: the server would copy them.
#[test]
fn a_websocket_that_ends_comes_back() {
    let mut bench = Bench::ready();
    bench.server.end_sockets();
    bench.until("it knows", |bench| !bench.is_live());
    bench.until("it is back", |bench| bench.is_live());
    assert_eq!(bench.asked("/ws"), 2);
}

/// Nobody told us that the rights changed meanwhile.
#[test]
fn after_the_websocket_was_away_the_rights_are_asked_again() {
    let mut bench = Bench::ready();
    bench.server.end_sockets();
    bench.until("it knows", |bench| !bench.is_live());
    bench.server.allow(1, false);
    bench.until("it is gone", |bench| bench.view().is_none());
}

/// The WebSocket opens while the history is on its way, and then the rights are asked again.
#[test]
fn the_history_comes_once_at_the_start() {
    let server = FakeChat::start().unwrap();
    server.write(1, FRIEND, "hello");
    server.hold_all(&["/sync", "/ws"]);
    let identity = Identity::create().unwrap();
    let chat = start(&server, &identity, None);
    let mut bench = Bench {
        server,
        identity,
        chat,
        news: Vec::new(),
    };
    bench.until("the history is asked", |bench| {
        bench.asked("/sync") == 1 && bench.asked("/ws") == 1
    });
    assert_eq!(bench.asked("/channel-access"), 1);
    bench.server.hold(Some("/sync"));
    bench.until("the rights are asked again", |bench| {
        bench.is_live() && bench.asked("/channel-access") == 2
    });
    bench.server.hold(None);
    bench.until("it is there", |bench| bench.texts() == ["hello"]);
    let asked = bench.server.asked();
    let whole = asked
        .iter()
        .filter(|asked| asked.path.ends_with("/sync") && !asked.address.contains("since="));
    assert_eq!(whole.count(), 1);
}

/// Voice comes in on the same line, and what is on its way stands before it.
#[test]
fn the_server_can_send_little_at_once() {
    let mut bench = Bench::ready();
    // What a system lets through grows with what it takes in. The next request shows how much it is then.
    for count in 1..=40 {
        bench.server.write(1, FRIEND, &"a long story ".repeat(1200));
        bench.until("it arrives", |bench| bench.texts().len() == count);
    }
    let asked = bench.server.asked().into_iter();
    let windows: Vec<_> = asked.map(|asked| asked.window).collect();
    let is_small = |window: &Option<u32>| window.is_some_and(|window| window <= 8192);
    assert!(windows.iter().all(is_small), "{windows:?}");
}

/// Each change of the rights makes a new question for news.
#[test]
fn only_one_question_waits() {
    let mut bench = Bench::ready();
    // The first positions, one for each room, are an answer to all of them. So those have to be over.
    bench.until("it told the positions", |bench| {
        bench.asked("/read_markers") == 2
    });
    for _ in 0..5 {
        let asked = bench.asked("/sync");
        bench.server.allow(2, true);
        bench.until("it asks again", |bench| bench.asked("/sync") > asked);
    }
    let start = Instant::now();
    bench.until("the old ones are gone", |bench| bench.server.waiting() == 1);
    // By themselves they would last for half a minute.
    assert!(start.elapsed() < Duration::from_secs(10));
}

#[test]
fn a_token_that_ends_is_renewed() {
    let mut bench = Bench::ready();
    let before = bench.asked("/auth/token");
    bench.server.revoke();
    bench.server.write(1, FRIEND, "still there?");
    bench.until("it goes on", |bench| bench.texts() == ["still there?"]);
    assert_eq!(bench.asked("/auth/token"), before + 1);
}

/// Each of these lasts for a while, and after it everything is as before.
#[test]
fn a_bad_server_costs_nothing_but_time() {
    let somewhere = FakeChat::start().unwrap();
    let elsewhere = format!("https://{}:{}/", somewhere.api().host, somewhere.api().port);
    let faults = [
        Fault::Status(502),
        Fault::Status(429),
        Fault::Redirect(elsewhere),
        Fault::Garbage,
        Fault::Endless,
        Fault::Broken,
        Fault::Slow(Duration::from_millis(300)),
    ];
    let mut bench = Bench::ready();
    let mut texts = Vec::new();
    for (number, fault) in faults.into_iter().enumerate() {
        bench.server.set_fault(Some(fault.clone()));
        let text = format!("ours {number}");
        bench.chat.send(HERE, text.clone());
        texts.push(text);
        let asked = bench.server.asked().len();
        bench.until("it asks", |bench| bench.server.asked().len() > asked + 1);
        if fault == Fault::Endless {
            // Only the question for news takes much of it. It can be from before the fault, and wait for something new.
            bench.server.read(2, &bench.user());
            bench.until("much of it left", |bench| bench.server.endless() >> 20 >= 1);
        }
        bench.server.set_fault(None);
        bench.until(&format!("it works after {fault:?}"), |bench| {
            bench.texts() == texts
        });
    }
    assert_eq!(bench.server.texts(1), texts, "each one once");
    let endless = bench.server.endless() >> 20;
    assert!((1..200).contains(&endless), "{endless} MiB");
    assert_eq!(somewhere.handshakes(), [], "nobody followed the redirect");
}

/// The server is not there at all, and the call goes on without it.
#[test]
fn a_silent_server_holds_nobody_up() {
    let bench = Bench::ready();
    bench.server.set_fault(Some(Fault::Silent));
    let start = Instant::now();
    for _ in 0..100 {
        bench.chat.send(HERE, "hello".into());
        bench.chat.older(HERE);
        bench.chat.view(&HERE);
    }
    assert!(start.elapsed() < Duration::from_secs(1));
    // The end does not wait for it either.
    let start = Instant::now();
    bench.chat.close();
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_server_without_chat_is_not_asked_again() {
    let server = FakeChat::start().unwrap();
    server.set_fault(Some(Fault::Status(404)));
    let identity = Identity::create().unwrap();
    let chat = start(&server, &identity, None);
    let mut bench = Bench {
        server,
        identity,
        chat,
        news: Vec::new(),
    };
    bench.until("it stops", |bench| {
        bench.state() == Some(State::Stopped(Stop::NoChat))
    });
    let asked = bench.server.asked().len();
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!((bench.server.asked().len(), bench.asked("/ws")), (asked, 0));
}

#[test]
fn another_certificate_stops_the_chat_until_the_user_says_yes() {
    let mut bench = Bench::ready();
    let first = bench.server.certificate().fingerprint();
    assert_eq!(bench.certificates(), [Certificate::First(first)]);
    let other = ServerCertificate::create();
    bench.server.set_certificate(other.clone());
    bench.until("it sees that", |bench| bench.certificates().len() > 1);
    assert_eq!(
        bench.certificates()[1],
        Certificate::Other(other.fingerprint())
    );
    let knocks = bench.server.knocks();
    std::thread::sleep(Duration::from_millis(3500));
    // One can have been on its way.
    assert!(bench.server.knocks() <= knocks + 1, "it goes on trying");
    // Whoever that is does not even get to know who we are.
    let is_other = |it: &Handshake| it.shown == other.fingerprint();
    assert!(!bench.server.handshakes().iter().any(is_other));
    // He says yes, so the next one knows it.
    bench.starts_again();
    bench.server.write(1, FRIEND, "it is me");
    bench.until("it goes on", |bench| {
        bench.texts() == ["it is me"] && bench.is_live()
    });
}

/// Another server can stand behind it, and that one gave us nothing yet.
#[test]
fn another_certificate_is_another_chat() {
    let mut bench = Bench::ready();
    bench.server.hold(Some("/send/"));
    bench.chat.send(HERE, "to whom?".into());
    bench.until("it is on its way", |bench| bench.server.held() == 1);
    let other = ServerCertificate::create();
    bench.server.set_certificate(other.clone());
    let start = Instant::now();
    bench.until("it sees that", |bench| bench.certificates().len() > 1);
    bench.until("nothing runs", |bench| bench.server.held() == 0);
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());

    bench.server.hold(None);
    let before = bench.server.asked().len();
    bench.starts_again();
    bench.until("it goes on", |bench| {
        bench.view().is_some() && bench.is_live()
    });
    assert_eq!(bench.server.asked()[before].path, "/auth/token");
    assert_eq!(bench.server.texts(1), [""; 0]);
}

/// With a private room, and all of it is there.
fn with_a_friend() -> (Bench, Conversation) {
    let server = FakeChat::start().unwrap();
    let identity = Identity::create().unwrap();
    let room = server.add_direct(&FakeChat::user(identity.hash()), FRIEND);
    server.write(room, FRIEND, "only for you");
    let chat = start(&server, &identity, None);
    let private = Conversation::Direct(FRIEND.into());
    chat.open(Some(private.clone()));
    let mut bench = Bench {
        server,
        identity,
        chat,
        news: Vec::new(),
    };
    bench.until("it is there", |bench| {
        let view = bench.chat.view(&private);
        view.is_some_and(|view| view.lines.len() == 1) && bench.is_live()
    });
    (bench, private)
}

/// Somebody else has the PC now, or the server gave him another account.
#[test]
fn with_another_account_it_is_over_and_nothing_stays() {
    let (mut bench, private) = with_a_friend();
    // One that arrived, and nobody looked at the news of that yet. One that never left, and one that is on its way.
    bench.chat.send(HERE, "one".into());
    let wait = |what: &str, is_true: &dyn Fn(&Bench) -> bool| {
        let end = Instant::now() + SOON;
        while !is_true(&bench) {
            assert!(Instant::now() < end, "never: {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    };
    let unsent = |bench: &Bench| bench.view().map_or(0, |view| view.unsent.len());
    wait("it arrived", &|bench| {
        bench.server.texts(1) == ["one"] && unsent(bench) == 0
    });
    bench.server.hold(Some("/send/"));
    bench.chat.send(HERE, " ".into());
    bench.chat.send(HERE, "two".into());
    wait("two wait", &|bench| {
        unsent(bench) == 2 && bench.server.held() == 1
    });
    let start = Instant::now();
    bench.server.set_account("@other:fake.test");
    wait("it is over", &|bench| bench.chat.conversations().is_empty());
    wait("nothing runs", &|bench| {
        (bench.server.held(), bench.server.sockets()) == (0, 0)
    });
    assert!(start.elapsed() < SOON, "{:?}", start.elapsed());
    assert!(bench.view().is_none() && bench.chat.view(&private).is_none());

    let news = bench.chat.news(LONG).unwrap();
    assert_eq!((news.end, news.stored), (Some(End::OtherAccount), vec![]));
    assert!(news.changed.contains(&private) && news.changed.contains(&HERE));
    // The next one starts with nothing.
    bench.server.hold(None);
    bench.starts_again();
    bench.until("it works", |bench| bench.texts() == ["one"]);
    assert!(bench.chat.view(&private).is_none());
    assert_eq!(bench.server.texts(1), ["one"]);
}

/// Whoever types does not know that he is somebody else by now.
#[test]
fn what_was_typed_for_the_account_before_goes_nowhere() {
    for _ in 0..5 {
        let mut bench = Bench::ready();
        bench.chat.send(HERE, "one".into());
        bench.until("it arrived", |bench| bench.server.texts(1) == ["one"]);
        // Nothing leaves with the old token any more, so whatever arrives now is from the other account.
        bench.server.set_account("@other:fake.test");
        let end = Instant::now() + SOON;
        let mut typed = 0;
        while !bench.news.iter().any(|news| news.end.is_some()) {
            assert!(Instant::now() < end, "it goes on");
            bench.chat.send(HERE, format!("typed {typed}"));
            typed += 1;
            bench.news.extend(bench.chat.news(Duration::ZERO));
        }
        bench.chat.send(HERE, "and more".into());
        std::thread::sleep(Duration::from_millis(100));
        assert!(typed > 0 && bench.chat.conversations().is_empty());
        assert_eq!(bench.chat.news(Duration::ZERO), None);
        assert_eq!(bench.server.texts(1), ["one"]);
    }
}

/// From the first request on, and also if it has the right certificate without its key.
#[test]
fn a_known_certificate_counts_from_the_start() {
    let server = FakeChat::start().unwrap();
    let known = ServerCertificate::create();
    let identity = Identity::create().unwrap();
    for certificate in [server.certificate(), known.stolen()] {
        server.set_certificate(certificate);
        let chat = start(&server, &identity, Some(known.fingerprint()));
        std::thread::sleep(Duration::from_millis(700));
        assert_eq!((server.handshakes(), server.asked()), (vec![], vec![]));
        drop(chat);
    }
}
