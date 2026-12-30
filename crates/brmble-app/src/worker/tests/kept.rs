//! A server that keeps what is written: older messages, and what is new in every channel. The server of the chat is
//! imagined, and the connection to it is real.

use brmble_testkit::fake_chat::{FRIEND, FakeChat, Fault};

use super::chat::{lines, say};
use super::sound::wait_until;
use super::*;
use crate::chat::{Keeper, Past, Seen as Shown, Sending, What};
use crate::link::Words;
use crate::notice::ChatTrouble;

/// Writes for those who have a plain Mumble.
const BOT: &str = "@bot:fake.test";

/// A server with a chat, and somebody who was there before.
struct Bench {
    data: Folder,
    server: FakeServer,
    chat: FakeChat,
}

impl Bench {
    fn new() -> Self {
        let bench = Self {
            data: Folder::new(),
            server: FakeServer::start("").unwrap(),
            chat: FakeChat::start().unwrap(),
        };
        bench.server.set_welcome(&bench.chat.marker());
        bench
    }

    /// Connects, and waits for the messages of our channel.
    fn start(&self) -> Program {
        let mut program = Program::start(&self.data, None);
        program.connect(&place(self.server.address()), "");
        join(&mut program);
        program.wait("the chat", |model| {
            model.chat.keeper() == (Keeper::Server { works: true })
                && [LOBBY, TEAM].iter().all(|id| model.chat.is_kept(*id))
                && model.chat.past(LOBBY) != Past::Coming
        });
        // Nothing leaves for people with a plain Mumble before that.
        wait_until("the socket", || self.chat.sockets() >= 1);
        program
    }

    fn user(&self) -> String {
        FakeChat::user(identities(&self.server)[0])
    }

    fn told(&self, text: &str) -> usize {
        let is_it = |seen: &Seen| matches!(seen, Seen::Text { html, .. } if html == text);
        self.server.count(is_it)
    }
}

/// Nobody chats in the root channel.
fn join(program: &mut Program) {
    program.wait_for(Stage::Online);
    program.send(Intent::Join(LOBBY));
    program.wait("the lobby", |model| model.own_channel() == Some(LOBBY));
}

fn new_in(model: &Model, channel: u32) -> usize {
    model.chat.new_in(channel).count
}

fn read_all(program: &mut Program, channel: u32) {
    let chat = &program.model().chat;
    let seen = Shown::of(chat.lines(channel));
    program.send(Intent::Read { channel, seen });
}

/// What the owner asked for: after a restart it is all still there, and nothing of it is on this PC.
#[test]
fn what_is_new_is_known_after_a_start() {
    let bench = Bench::new();
    bench.chat.write(LOBBY, FRIEND, "long ago");
    let mut program = bench.start();
    // Nobody begins with a mountain of new messages.
    assert_eq!(program.model().new_messages().count, 0);
    assert_eq!(lines(&program.model()), ["Friend: long ago"]);
    program.close();

    for text in ["secret one", "secret two"] {
        bench.chat.write(LOBBY, FRIEND, text);
        bench.chat.write(TEAM, FRIEND, text);
    }
    bench.chat.write(TEAM, FRIEND, "secret three");
    for _ in 0..2 {
        let mut program = bench.start();
        let model = program.wait("the numbers", |model| {
            (new_in(model, LOBBY), new_in(model, TEAM)) == (2, 3)
        });
        assert_eq!(model.new_messages().count, 5);
        let first = model.chat.first_new(LOBBY);
        let first = model
            .chat
            .lines(LOBBY)
            .position(|line| Some(line.number) == first);
        assert_eq!(first, Some(1), "below what is old");
        program.close();
    }

    let mut program = bench.start();
    program.wait("what is new", |model| new_in(model, LOBBY) == 2);
    read_all(&mut program, LOBBY);
    program.wait("nothing new here", |model| new_in(model, LOBBY) == 0);
    // It goes away at once, and the server has to hear it all the same.
    program.close();
    let user = bench.user();
    assert_eq!(bench.chat.unread(LOBBY, &user), 0);
    assert_eq!(bench.chat.unread(TEAM, &user), 3);
    for (path, content) in bench.data.files() {
        let text = String::from_utf8_lossy(&content);
        assert!(!text.contains("secret"), "{}", path.display());
    }
}

#[test]
fn another_channel_can_be_read_from_here() {
    let bench = Bench::new();
    let mut program = bench.start();
    for number in 0..60 {
        bench.chat.write(TEAM, FRIEND, &format!("line {number}"));
    }
    program.wait("60 new", |model| new_in(model, TEAM) == 60);
    let count = |model: &Model| model.chat.lines(TEAM).count();
    assert_eq!(count(&program.model()), 0, "nobody looks");
    program.send(Intent::LookAt(Some(TEAM)));
    let model = program.wait("lines", |model| count(model) > 0);
    assert_eq!(model.own_channel(), Some(LOBBY));
    let mut asked = 0;
    while program.model().chat.past(TEAM) != Past::Start {
        let before = count(&program.model());
        program.send(Intent::Older(TEAM));
        program.wait("older ones", |model| {
            count(model) > before || model.chat.past(TEAM) == Past::Start
        });
        asked += 1;
        assert!(asked < 10);
    }
    let model = program.model();
    let texts: Vec<_> = model.chat.lines(TEAM).collect();
    assert_eq!(texts.len(), 60);
    assert!(texts.iter().all(|line| line.at.is_some()));
    read_all(&mut program, TEAM);
    program.wait("all is read", |model| new_in(model, TEAM) == 0);
    program.send(Intent::LookAt(None));
    program.wait("no lines", |model| count(model) == 0);
    program.close();
}

/// People with Brmble get it from the chat, and those with a plain Mumble as a text. Nobody gets it twice.
#[test]
fn every_message_is_there_once() {
    let bench = Bench::new();
    let mut rook = bench.start();
    // This one connects before there is a chat for it, like a plain Mumble.
    bench.server.set_welcome("Hello");
    let other = Folder::new();
    let mut fennel = Program::start(&other, None);
    fennel.send(Intent::Connect(
        login(&place(bench.server.address()), "Fennel"),
        Password(String::new()),
    ));
    join(&mut fennel);

    say(&mut rook, 1, "from the chat");
    rook.wait("our message", |model| {
        lines(model) == ["Sent: from the chat"]
            && model.chat.lines(LOBBY).all(|line| line.at.is_some())
    });
    fennel.wait("the copy", |model| lines(model) == ["Rook: from the chat"]);
    assert_eq!(bench.chat.texts(LOBBY), ["from the chat"]);
    assert_eq!(bench.told("from the chat"), 1);

    // The server puts what a plain Mumble says into the chat. Its Mumble text comes here as well.
    say(&mut fennel, 1, "from Mumble");
    wait_until("the text", || bench.told("from Mumble") == 1);
    bench.chat.write(LOBBY, FRIEND, "from Mumble");
    let both = ["Sent: from the chat", "Friend: from Mumble"];
    rook.wait("both", |model| lines(model) == both);
    say(&mut fennel, 2, "the end");
    wait_until("the text", || bench.told("the end") == 1);
    rook.settle();
    assert_eq!(lines(&rook.model()), both);
    rook.close();
    fennel.close();
}

/// Voice and Mumble go on, and what people say meanwhile is not lost.
#[test]
fn a_chat_that_fails_takes_nothing_away() {
    let bench = Bench::new();
    bench.chat.write(LOBBY, FRIEND, "before");
    let mut rook = bench.start();
    bench.server.set_welcome("Hello");
    let other = Folder::new();
    let mut fennel = Program::start(&other, None);
    fennel.send(Intent::Connect(
        login(&place(bench.server.address()), "Fennel"),
        Password(String::new()),
    ));
    join(&mut fennel);

    bench.chat.set_fault(Some(Fault::Status(502)));
    // It hears that it has to ask something.
    bench.chat.allow(TEAM, true);
    rook.wait("trouble", |model| {
        model.chat.keeper() == (Keeper::Server { works: false })
    });
    say(&mut fennel, 1, "are you there?");
    let wanted = ["Friend: before", "Fennel: are you there?"];
    let model = rook.wait("the text", |model| lines(model) == wanted);
    assert_eq!(new_in(&model, LOBBY), 1);
    say(&mut rook, 1, "yes");
    let wanted = ["Friend: before", "Fennel: are you there?", "Waits: yes"];
    rook.wait("our answer", |model| lines(model) == wanted);
    assert_eq!(bench.told("yes"), 0, "the others would have it first");

    // The server took it in meanwhile.
    bench.chat.write(LOBBY, BOT, "[Fennel]: are you there?");
    bench.chat.set_fault(None);
    rook.send(Intent::RetryChat);
    let wanted = ["Friend: before", "Fennel: are you there?", "Sent: yes"];
    rook.wait("each one once", |model| {
        lines(model) == wanted && model.chat.lines(LOBBY).all(|line| line.at.is_some())
    });
    fennel.wait("the answer", |model| {
        lines(model) == ["Sent: are you there?", "Rook: yes"]
    });
    rook.close();
    fennel.close();
}

#[test]
fn a_server_without_a_chat_is_a_plain_one() {
    let bench = Bench::new();
    bench.chat.set_fault(Some(Fault::Status(404)));
    let mut program = Program::start(&bench.data, None);
    program.connect(&place(bench.server.address()), "");
    join(&mut program);
    wait_until("the question", || !bench.chat.asked().is_empty());
    program.wait("the answer", |model| {
        model.chat.keeper() == Keeper::Nobody && model.chat.past(LOBBY) == Past::Nobody
    });
    say(&mut program, 1, "hello");
    program.wait("our message", |model| lines(model) == ["Sent: hello"]);
    wait_until("the text", || bench.told("hello") == 1);
    assert_eq!(bench.chat.texts(LOBBY), [""; 0]);
    let model = program.model();
    assert!(
        !model
            .other_notices
            .iter()
            .any(|notice| notice.kind() == "chat"),
        "nothing is wrong with it"
    );
    program.close();
}

/// Mumble gives the number of the last channel to the next new one. What was written for the one must not get to the other.
#[test]
fn a_text_for_a_channel_that_is_gone_goes_nowhere() {
    let bench = Bench::new();
    let mut program = bench.start();
    let model = program.model();
    let (me, before) = (model.me, model.chat.owner(TEAM));
    let say = |owner, number, words: &str| Intent::Say {
        number,
        channel: TEAM,
        owner,
        to: None,
        words: Words(words.into()),
    };
    // The server takes this one while it takes the channel away.
    bench
        .chat
        .set_fault(Some(Fault::Slow(Duration::from_secs(1))));
    program.send(say(before, 1, "on its way"));
    wait_until("it is on its way", || {
        bench
            .chat
            .asked()
            .iter()
            .any(|asked| asked.path.contains("/send/"))
    });
    bench.server.replace_channel(me, TEAM, "Others");
    let model = program.wait("another channel", |model| {
        model
            .channels
            .get(&TEAM)
            .is_some_and(|channel| channel.name == "Others")
    });
    bench.chat.set_fault(None);
    // The user pressed Enter before he saw that.
    program.send(say(before, 2, "for the team"));
    let failed = "Failed(UnknownChannel): for the team";
    program.wait("not sent", |model| lines(model).contains(&failed.into()));

    wait_until("the server has it", || {
        bench.chat.texts(TEAM).contains(&"on its way".into())
    });
    // What is for the new one gets there. Until the server says which room that has, only over Mumble.
    let owner = model.chat.owner(TEAM);
    assert_ne!(owner, before);
    program.send(say(owner, 3, "for the others"));
    wait_until("the copy", || bench.told("for the others") == 1);
    for text in ["on its way", "for the team"] {
        assert_eq!(bench.told(text), 0, "{text}");
    }
    assert_eq!(
        bench.chat.texts(TEAM),
        ["on its way"],
        "it is the room of the old one"
    );
    program.close();
}

/// The worker without its thread, so a test says when it hears what Mumble said.
struct Slow(State, Bench);

impl Slow {
    fn new() -> Self {
        let bench = Bench::new();
        let desk = Desk::new();
        let folders = Folders {
            data: bench.data.0.clone(),
            old: None,
        };
        let options = Options {
            place: folders.claim(Duration::ZERO).unwrap(),
            protector: Arc::new(Hidden),
            backend: desk.computer.clone(),
            keyboard: None,
            only_here: false,
            updates: None,
            unanswered: Arc::default(),
        };
        let mut slow = Self(prepare(options).unwrap(), bench);
        slow.until("the start", |state| state.model.stage != Stage::Starting);
        let login = login(&place(slow.1.server.address()), "Rook");
        let password = Password(String::new());
        slow.0.handle(Intent::Connect(login, password));
        slow.until("the call", |state| state.model.stage == Stage::Online);
        slow.0.handle(Intent::Join(LOBBY));
        slow.until("the chat", |state| {
            state.model.own_channel() == Some(LOBBY) && state.model.chat.is_kept(TEAM)
        });
        wait_until("the socket", || slow.1.chat.sockets() >= 1);
        slow.0.pass(Instant::now());
        slow
    }

    fn until(&mut self, what: &str, done: impl Fn(&State) -> bool) {
        wait_until(what, || {
            self.0.pass(Instant::now());
            done(&self.0)
        });
    }

    fn say(&mut self, owner: u64, words: &str) {
        self.0.handle(Intent::Say {
            number: 1,
            channel: TEAM,
            owner,
            to: None,
            words: Words(words.into()),
        });
    }

    /// Mumble gives the number of this channel to another one. We have that, and did not read it.
    fn replace_team(&mut self) {
        let events = |state: &State| state.call.as_ref().unwrap().events.waiting();
        assert_eq!(events(&self.0), 0);
        self.1
            .server
            .replace_channel(self.0.model.me, TEAM, "Others");
        wait_until("both events", || events(&self.0) == 2);
    }

    /// What people with a plain Mumble got before this one.
    fn told_before_the_last(&mut self, words: &str) -> usize {
        self.0.handle(Intent::Say {
            number: 2,
            channel: ROOT_CHANNEL,
            owner: self.0.model.chat.owner(ROOT_CHANNEL),
            to: None,
            words: Words("the last".into()),
        });
        wait_until("the last text", || self.1.told("the last") == 1);
        self.1.told(words)
    }

    fn close(mut self) {
        self.0.hang_up();
        self.0.files.finish();
        for thread in self.0.leaving {
            thread.join().unwrap();
        }
    }
}

#[test]
fn a_text_goes_by_what_mumble_said_last() {
    let mut slow = Slow::new();
    let owner = slow.0.model.chat.owner(TEAM);
    slow.replace_team();
    slow.say(owner, "for the team");
    let failed = "Failed(UnknownChannel): for the team";
    assert!(lines(&slow.0.model).contains(&failed.into()));
    assert_eq!(slow.told_before_the_last("for the team"), 0);
    assert_eq!(slow.1.chat.texts(TEAM), [""; 0]);
    slow.close();
}

/// The same for one that he sends again.
#[test]
fn a_second_try_goes_by_what_mumble_said_last() {
    let mut slow = Slow::new();
    let owner = slow.0.model.chat.owner(TEAM);
    slow.1.chat.set_fault(Some(Fault::Status(403)));
    slow.say(owner, "for the team");
    let failed = |state: &State| {
        let mut lines = state.model.chat.lines(TEAM);
        let failed = lines.find(|line| {
            matches!(
                line.what,
                What::Ours {
                    state: Sending::NotTaken(_),
                    ..
                }
            )
        });
        failed.map(|line| line.number)
    };
    slow.until("the refusal", |state| failed(state).is_some());
    slow.1.chat.set_fault(None);
    let number = failed(&slow.0).unwrap();
    slow.replace_team();
    slow.0.handle(Intent::SayAgain(number));
    assert_eq!(slow.told_before_the_last("for the team"), 0);
    // It would be on its way now.
    thread::sleep(Duration::from_millis(300));
    assert_eq!(slow.1.chat.texts(TEAM), [""; 0]);
    slow.close();
}

/// The server has the message, and its channel goes before the others got their copy.
#[test]
fn a_copy_goes_by_what_mumble_said_last() {
    let mut slow = Slow::new();
    let owner = slow.0.model.chat.owner(TEAM);
    slow.say(owner, "first");
    let Slow(state, bench) = &mut slow;
    wait_until("the copy", || {
        state.pass(Instant::now());
        bench.told("first") == 1
    });

    slow.say(owner, "for the team");
    wait_until("the server has it", || slow.0.has_stored());
    slow.replace_team();
    slow.0.follow_chat(Instant::now());
    assert_eq!(slow.told_before_the_last("for the team"), 0);
    slow.close();
}

/// The message waits for the room, and there is none. What comes after it still has to get to the others.
#[test]
fn a_channel_without_a_room_stays_plain_mumble() {
    let bench = Bench::new();
    bench.chat.set_fault(Some(Fault::Status(502)));
    let mut program = Program::start(&bench.data, None);
    program.connect(&place(bench.server.address()), "");
    join(&mut program);
    let me = program.model().me;
    let new = 7;
    bench.server.replace_channel(me, new, "Workshop");
    let model = program.wait("the new channel", |model| model.channels.contains_key(&new));
    let owner = model.chat.owner(new);
    let say = |number, words: &str| Intent::Say {
        number,
        channel: new,
        owner,
        to: None,
        words: Words(words.into()),
    };
    program.send(say(1, "one"));
    program.wait("it waits", |model| {
        let mut lines = model.chat.lines(new);
        lines.any(|line| line.is_unsent())
    });
    bench.chat.set_fault(None);
    program.send(Intent::RetryChat);
    program.wait("the chat", |model| {
        model.chat.keeper() == (Keeper::Server { works: true }) && model.chat.is_kept(LOBBY)
    });
    assert!(!program.model().chat.is_kept(new));
    program.send(say(2, "two"));
    wait_until("the others have it", || bench.told("two") == 1);
    program.close();
}

/// Somebody can stand between us and the chat. Voice has a certificate of its own.
#[test]
fn another_certificate_stops_only_the_chat() {
    let bench = Bench::new();
    bench.start().close();
    let other = ServerCertificate::create();
    let shown = other.fingerprint();
    bench.chat.set_certificate(other);
    bench.chat.write(LOBBY, FRIEND, "hello");
    let notice = Notice::Chat(ChatTrouble::Certificate(shown));

    let start = || {
        let mut program = Program::start(&bench.data, None);
        program.connect(&place(bench.server.address()), "");
        join(&mut program);
        program
    };
    // What this PC knows of the server.
    let secrets = || {
        let files = bench.data.files().into_iter();
        let mut known: Vec<_> = files
            .filter(|(path, _)| path.extension().is_some_and(|end| end == "secret"))
            .collect();
        known.sort();
        assert!(!known.is_empty());
        known
    };
    let known = secrets();
    let mut program = start();
    let asks = |model: &Model| model.other_notices.contains(&notice);
    let model = program.wait("the question", asks);
    assert_eq!(
        (model.stage.clone(), lines(&model).len()),
        (Stage::Online, 0)
    );
    // The user did not see this one.
    program.send(Intent::TrustChat(Fingerprint([1; 32])));
    program.send(Intent::Join(TEAM));
    let moved = |model: &Model| model.own_channel() == Some(TEAM);
    assert!(asks(&program.wait("what was asked after it", moved)));
    program.close();
    assert!(secrets() == known, "it is not kept either");

    let mut program = start();
    program.wait("the question", asks);
    program.send(Intent::TrustChat(shown));
    program.wait("the message", |model| {
        lines(model) == ["Friend: hello"] && !asks(model)
    });
    program.close();
    // The next start knows it.
    let mut program = bench.start();
    program.wait("the message", |model| lines(model) == ["Friend: hello"]);
    assert!(!asks(&program.model()));
    program.close();
}

/// The connection breaks and comes back. The chat starts anew with it, and nothing is missing in it.
#[test]
fn what_was_written_while_we_were_away_is_there() {
    let bench = Bench::new();
    let relay = Relay::start(bench.server.address()).unwrap();
    let mut program = Program::start(&bench.data, None);
    program.connect(&place(relay.address()), "");
    join(&mut program);
    bench.chat.write(LOBBY, FRIEND, "before");
    program.wait("the chat", |model| lines(model) == ["Friend: before"]);
    wait_until("the socket", || bench.chat.sockets() == 1);
    bench.chat.hold(Some("/send/"));
    say(&mut program, 1, "to whom?");
    wait_until("it is on its way", || bench.chat.held() == 1);
    relay.refuse(true);
    relay.cut();
    program.wait("no connection", |model| {
        matches!(model.stage, Stage::Reconnecting(..))
            && model.chat.keeper() == (Keeper::Server { works: false })
            && model.chat.past(LOBBY) == Past::Coming
    });
    // It can have arrived, and nobody can find out.
    assert_eq!(lines(&program.model()), ["Uncertain: to whom?"]);
    wait_until("nothing goes on", || {
        (bench.chat.sockets(), bench.chat.held()) == (0, 0)
    });
    bench.chat.hold(None);
    bench.chat.write(LOBBY, FRIEND, "meanwhile");
    relay.refuse(false);
    program.send(Intent::Retry);
    join(&mut program);
    bench.chat.write(LOBBY, FRIEND, "after");
    let all = ["Friend: before", "Friend: meanwhile", "Friend: after"];
    let is_theirs = |line: &String| line.starts_with("Friend: ");
    let model = program.wait("no gap", |model| {
        lines(model).into_iter().filter(is_theirs).eq(all)
    });
    assert_eq!(lines(&model).len(), 4);
    assert_eq!(bench.told("to whom?"), 0);
    program.send(Intent::Leave);
    let model = program.wait_for(Stage::Connect);
    assert_eq!(*model.chat, crate::chat::Chat::default());
    program.close();
}

/// Who answers after that can be another server. It says so in its welcome text, and gets nothing of the first one.
#[test]
fn a_new_connection_has_a_new_chat() {
    let bench = Bench::new();
    let relay = Relay::start(bench.server.address()).unwrap();
    let other = FakeChat::start().unwrap();
    let mut program = Program::start(&bench.data, None);
    program.connect(&place(relay.address()), "");
    join(&mut program);
    bench.chat.write(LOBBY, FRIEND, "only there");
    program.wait("the chat", |model| lines(model) == ["Friend: only there"]);
    wait_until("the socket", || bench.chat.sockets() == 1);
    // This one has another certificate, so the user has to say yes first.
    bench.server.set_welcome(&other.marker());
    relay.cut();
    program.wait("no connection", |model| {
        matches!(model.stage, Stage::Reconnecting(..))
    });
    program.send(Intent::Retry);
    join(&mut program);
    let shown = other.certificate().fingerprint();
    let notice = Notice::Chat(ChatTrouble::Certificate(shown));
    let model = program.wait("the question", |model| {
        model.other_notices.contains(&notice)
    });
    assert_eq!(lines(&model), [""; 0]);
    program.send(Intent::TrustChat(shown));
    wait_until("the socket", || other.sockets() == 1);
    program.wait("the other chat", |model| model.chat.is_kept(LOBBY));
    say(&mut program, 1, "hello");
    wait_until("it is there", || other.texts(LOBBY) == ["hello"]);
    assert_eq!(bench.chat.texts(LOBBY), ["only there"]);
    assert_eq!(bench.chat.sockets(), 0);
    program.close();

    // Without a chat on the next server it is a plain one.
    bench.server.set_welcome(&other.marker());
    let mut program = Program::start(&bench.data, None);
    program.connect(&place(relay.address()), "");
    join(&mut program);
    program.wait("the chat", |model| lines(model) == ["Sent: hello"]);
    bench.server.set_welcome("Hello");
    relay.cut();
    program.wait("no connection", |model| {
        matches!(model.stage, Stage::Reconnecting(..))
    });
    program.send(Intent::Retry);
    join(&mut program);
    program.wait("no chat", |model| {
        model.chat.keeper() == Keeper::Nobody && lines(model).is_empty()
    });
    say(&mut program, 1, "plain");
    program.wait("it left", |model| lines(model) == ["Sent: plain"]);
    wait_until("the text", || bench.told("plain") == 1);
    program.close();
}

/// The server has no chat for it, so there it is as if it had none at all.
#[test]
fn the_root_channel_stays_plain_mumble() {
    let bench = Bench::new();
    let mut rook = bench.start();
    let other = Folder::new();
    let mut fennel = Program::start(&other, None);
    fennel.send(Intent::Connect(
        login(&place(bench.server.address()), "Fennel"),
        Password(String::new()),
    ));
    fennel.wait_for(Stage::Online);
    rook.send(Intent::Join(ROOT_CHANNEL));
    for program in [&mut rook, &mut fennel] {
        program.wait("both in the root channel", |model| {
            let mut users = model.users.values();
            model.users.len() == 2 && users.all(|user| user.channel == ROOT_CHANNEL)
        });
        program.wait("the chat works", |model| {
            model.chat.keeper() == (Keeper::Server { works: true })
        });
    }
    assert_eq!(rook.model().chat.past(ROOT_CHANNEL), Past::Nobody);
    say(&mut rook, 1, "from Rook");
    fennel.wait("the text", |model| lines(model) == ["Rook: from Rook"]);
    say(&mut fennel, 1, "from Fennel");
    let both = ["Sent: from Rook", "Fennel: from Fennel"];
    let model = rook.wait("the answer", |model| lines(model) == both);
    assert_eq!(new_in(&model, ROOT_CHANNEL), 1);
    read_all(&mut rook, ROOT_CHANNEL);
    rook.wait("it is read", |model| new_in(model, ROOT_CHANNEL) == 0);
    for channel in [LOBBY, TEAM] {
        assert_eq!(bench.chat.texts(channel), [""; 0]);
    }
    rook.close();
    fennel.close();
}

/// Somebody else has the PC now, or the server gave him another account.
#[test]
fn another_account_gets_nothing_of_the_one_before() {
    let bench = Bench::new();
    let mut program = bench.start();
    say(&mut program, 1, "ours");
    program.wait("our message", |model| {
        lines(model) == ["Sent: ours"] && model.chat.lines(LOBBY).all(|line| line.at.is_some())
    });
    bench.chat.hold(Some("/send/"));
    say(&mut program, 2, "on its way");
    program.wait("it is on its way", |model| {
        lines(model) == ["Sent: ours", "Waits: on its way"]
    });
    wait_until("it is on its way", || bench.chat.held() == 1);
    bench.chat.set_account("@other:fake.test");
    let notice = Notice::Chat(ChatTrouble::OtherAccount);
    let model = program.wait("the other account", |model| {
        model.other_notices.contains(&notice)
            && lines(model)
                .first()
                .is_some_and(|line| line.ends_with(": ours") && !line.starts_with("Sent"))
    });
    // The one before wrote it, so it is not for this one.
    assert_eq!(lines(&model).len(), 1);
    wait_until("nothing goes on", || bench.chat.held() == 0);
    bench.chat.hold(None);
    say(&mut program, 3, "from the other");
    program.wait("it is there", |model| {
        lines(model).contains(&"Sent: from the other".into())
    });
    assert_eq!(bench.chat.texts(LOBBY), ["ours", "from the other"]);
    // Nobody took the message away, so it is still there.
    assert!(program.model().other_notices.contains(&notice));

    // It could go on like that for ever.
    bench.chat.set_account("@third:fake.test");
    let notice = Notice::Chat(ChatTrouble::ManyAccounts);
    let model = program.wait("no chat", |model| {
        model.chat.keeper() == Keeper::Nobody && model.other_notices.contains(&notice)
    });
    assert_eq!(lines(&model), [""; 0]);
    let asked = bench.chat.asked().len();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(bench.chat.asked().len(), asked);
    program.close();
}
