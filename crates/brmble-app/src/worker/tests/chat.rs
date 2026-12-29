//! Two programs write to each other through a server on this computer.

use brmble_client::TextError;

use super::sound::wait_until;
use super::*;
use crate::chat::What;
use crate::link::Words;

fn say(program: &mut Program, number: u64, words: &str) {
    let channel = program.model().own_channel().unwrap();
    program.send(Intent::Say {
        number,
        channel,
        words: Words(words.into()),
    });
}

/// The chat of our channel, one letter for the kind of each line and then its text.
fn lines(model: &Model) -> Vec<String> {
    let channel = model.own_channel().unwrap();
    let line = |what: &What| match what {
        What::Away => "away".into(),
        What::Missed(count) => format!("missed {count}"),
        What::Theirs { name, text, .. } => format!("{name}: {text}"),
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
    assert_eq!(model.new_messages(), 3);
    let wanted = words.map(|words| format!("Sent: {words}"));
    let model = rook.wait("three signs that they left", |model| lines(model) == wanted);
    assert_eq!(model.new_messages(), 0, "our own are not new");

    let channel = model.own_channel().unwrap();
    let last = fennel
        .model()
        .chat
        .lines(channel)
        .next_back()
        .unwrap()
        .number;
    fennel.send(Intent::Read {
        channel,
        number: last,
    });
    fennel.wait("read", |model| model.new_messages() == 0);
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
