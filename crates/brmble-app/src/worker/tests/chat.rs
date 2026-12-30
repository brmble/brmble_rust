//! Two programs write to each other through a server on this computer.

use brmble_client::{TextError, UserHash};

use super::sound::wait_until;
use super::*;
use crate::chat::{Person, What};
use crate::link::Words;

pub fn say(program: &mut Program, number: u64, words: &str) {
    let model = program.model();
    let channel = model.own_channel().unwrap();
    program.send(Intent::Say {
        number,
        channel,
        owner: model.chat.owner(channel),
        to: None,
        words: Words(words.into()),
    });
}

/// The chat of our channel, one letter for the kind of each line and then its text.
pub fn lines(model: &Model) -> Vec<String> {
    let channel = model.own_channel().unwrap();
    let line = |what: &What| match what {
        What::Away => "away".into(),
        What::Missed(count) => format!("missed {count}"),
        What::Deleted { name } => format!("{name} deleted"),
        What::Theirs {
            name,
            text,
            private: true,
            ..
        } => format!("{name}, private: {text}"),
        What::Theirs { name, text, .. } => format!("{name}: {text}"),
        What::Ours {
            to: Some(to),
            text,
            state,
            ..
        } => format!("{state:?} to {}: {text}", to.name),
        What::Ours { text, state, .. } => format!("{state:?}: {text}"),
    };
    model
        .chat
        .lines(channel)
        .map(|shown| line(&shown.what))
        .collect()
}

#[test]
fn a_message_goes_to_the_others_and_to_no_file() {
    let (ours, theirs) = (Folder::new(), Folder::new());
    let server = FakeServer::start("").unwrap();
    let mut rook = Program::start(&ours, None);
    let mut fennel = Program::start(&theirs, None);
    let address = place(server.address());
    rook.connect(&address, "");
    fennel.send(Intent::Connect(
        login(&address, "Fennel"),
        Password(String::new()),
    ));
    rook.wait_for(Stage::Online);
    fennel.wait_for(Stage::Online);

    // As fast as somebody can press Enter. None of them takes the place of another.
    let words = ["a < b & c", "second words", "third words"];
    for (number, words) in (1..).zip(words) {
        say(&mut rook, number, words);
    }
    let wanted = words.map(|words| format!("Rook: {words}"));
    let model = fennel.wait("three messages", |model| lines(model) == wanted);
    assert_eq!(model.new_messages().count, 3);
    let wanted = words.map(|words| format!("Sent: {words}"));
    let model = rook.wait("three signs that they left", |model| lines(model) == wanted);
    assert_eq!(model.new_messages().count, 0, "our own are not new");

    let channel = model.own_channel().unwrap();
    let chat = &fennel.model().chat;
    let last = chat.lines(channel).next_back().unwrap().number;
    let seen = chat.seen(channel, last).unwrap();
    fennel.send(Intent::Read { channel, seen });
    fennel.wait("read", |model| model.new_messages().count == 0);
    rook.close();
    fennel.close();
    for (path, content) in ours.files().into_iter().chain(theirs.files()) {
        let text = String::from_utf8_lossy(&content);
        assert!(!text.contains("words"), "{}", path.display());
    }
}

#[test]
fn a_message_without_a_connection_says_so_and_goes_later() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let relay = Relay::start(server.address()).unwrap();
    let mut program = Program::start(&data, None);
    program.connect(&place(relay.address()), "");
    program.wait_for(Stage::Online);
    say(&mut program, 1, "before");
    program.wait("one message", |model| lines(model) == ["Sent: before"]);

    relay.refuse(true);
    relay.cut();
    program.wait("no connection", |model| {
        matches!(model.stage, Stage::Reconnecting(..))
    });
    say(&mut program, 2, "between");
    let failed = format!("{:?}: between", Sending::Failed(TextError::Offline));
    let wanted = ["Sent: before", &failed];
    let model = program.wait("a failure", |model| lines(model) == wanted);
    let channel = model.own_channel().unwrap();
    let number = model.chat.lines(channel).next_back().unwrap().number;

    relay.refuse(false);
    program.send(Intent::Retry);
    program.wait_for(Stage::Online);
    let wanted = ["Sent: before", &failed, "away"];
    program.wait("the gap", |model| lines(model) == wanted);
    program.send(Intent::SayAgain(number));
    let wanted = ["Sent: before", "away", "Sent: between"];
    program.wait("the message", |model| lines(model) == wanted);
    let left = |seen: &Seen| matches!(seen, Seen::Text { html, .. } if html == "between");
    // It left, and the server reads it a moment later.
    wait_until("the text", || server.count(left) > 0);
    assert_eq!(server.count(left), 1);
    program.close();
}

/// Three are in one channel, and the answer reaches one of them.
#[test]
fn an_answer_reaches_one_person() {
    let folders = [Folder::new(), Folder::new(), Folder::new()];
    let server = FakeServer::start("").unwrap();
    let address = place(server.address());
    let [mut rook, mut fennel, mut tilde] = [0, 1, 2].map(|n| Program::start(&folders[n], None));
    rook.connect(&address, "");
    fennel.send(Intent::Connect(
        login(&address, "Fennel"),
        Password(String::new()),
    ));
    tilde.send(Intent::Connect(
        login(&address, "Tilde"),
        Password(String::new()),
    ));
    for program in [&mut rook, &mut fennel, &mut tilde] {
        program.wait_for(Stage::Online);
        program.wait("the others", |model| model.users.len() == 3);
    }
    let channel = rook.model().own_channel().unwrap();
    let person = |model: &Model, name: &str| {
        let mut users = model.users.iter();
        let (session, user) = users.find(|(_, user)| user.name == name).unwrap();
        Person {
            session: *session,
            hash: user.hash.unwrap(),
            name: name.into(),
        }
    };
    let say = |to: Person, number, words: &str| Intent::Say {
        number,
        channel,
        owner: 0,
        to: Some(to),
        words: Words(words.into()),
    };
    let to_rook = person(&fennel.model(), "Rook");
    fennel.send(say(to_rook, 1, "are you there?"));
    let asked = "Fennel, private: are you there?";
    let model = rook.wait("a private message", |model| lines(model) == [asked]);
    let line = model.chat.lines(channel).next_back().unwrap().clone();
    let What::Theirs {
        from: Some(from), ..
    } = &line.what
    else {
        panic!("nobody to answer");
    };
    assert_eq!(*from, person(&model, "Fennel"));

    // The number of the session is wrong, and the hash is right: he came back.
    let mut stale = from.clone();
    stale.session = from.session + 100;
    rook.send(say(stale, 1, "yes"));
    let wanted = ["Sent to Rook: are you there?", "Rook, private: yes"];
    fennel.wait("the answer", |model| lines(model) == wanted);
    // Somebody else has the session. That is Tilde, and she may not get it.
    let mut other = from.clone();
    other.session = person(&model, "Tilde").session;
    other.hash = UserHash([7; 20]);
    rook.send(say(other, 2, "secret"));
    let failed = format!(
        "{:?} to Fennel: secret",
        Sending::Failed(TextError::UserGone)
    );
    let wanted = [asked, "Sent to Fennel: yes", &failed];
    let model = rook.wait("a failure", |model| lines(model) == wanted);
    // Once more is still for him alone.
    let number = |model: &Model| model.chat.lines(channel).next_back().unwrap().number;
    let first = number(&model);
    rook.send(Intent::SayAgain(first));
    rook.wait("the same failure", |model| {
        lines(model) == wanted && number(model) > first
    });
    say_to_all(&mut rook);
    tilde.wait("only what is for all", |model| {
        lines(model) == ["Rook: for all"]
    });
    for program in [rook, fennel, tilde] {
        program.close();
    }
}

fn say_to_all(program: &mut Program) {
    say(program, 3, "for all");
}

#[test]
fn chat_ends_with_the_connection() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let mut program = Program::start(&data, None);
    program.connect(&place(server.address()), "");
    program.wait_for(Stage::Online);
    say(&mut program, 1, "hello");
    program.wait("one message", |model| lines(model).len() == 1);
    program.send(Intent::Leave);
    let model = program.wait_for(Stage::Connect);
    assert_eq!(*model.chat, crate::chat::Chat::default());
    program.close();
}
