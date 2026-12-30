//! A new version, in the whole program and with a server.

use super::*;
use crate::notice::{Can, News};
use crate::update::tests::{Imagined, version};

fn news(model: &Model) -> Option<&News> {
    model.other_notices.iter().find_map(|notice| match notice {
        Notice::Update(news) => Some(news),
        _ => None,
    })
}

fn can(model: &Model) -> Option<Can> {
    match news(model)? {
        News::There { can, .. } => Some(*can),
        _ => None,
    }
}

fn is_ready(model: &Model) -> bool {
    matches!(news(model), Some(News::Ready { .. }))
}

fn start_with(options: update::Options, data: &Folder) -> Program {
    let desk = Desk::new();
    *desk.updates.lock().unwrap() = Some(options);
    Program::at(&desk, data, None, false, Arc::new(Hidden))
}

#[test]
fn a_new_version_waits_until_nobody_is_in_a_call() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let source = Imagined::with("0.2.0");
    let mut program = start_with(source.options(), &data);
    program.wait("offer", |model| can(model) == Some(Can::Now));

    // The download is on its way, and does not hold up the connection.
    source.state().holds = true;
    program.send(Intent::Update);
    program.wait("download", |model| {
        matches!(news(model), Some(News::Loads { .. }))
    });
    program.connect(&place(server.address()), "");
    let model = program.wait_for(Stage::Online);
    assert_eq!(can(&model), Some(Can::AfterTheCall));
    assert_eq!(source.state().stopped, 1);
    source.state().holds = false;
    for intent in [Intent::Update, Intent::Restart] {
        program.send(intent);
        program.settle();
        program.send(Intent::Mute(true));
        program.settle();
    }
    let model = program.model();
    assert_eq!(can(&model), Some(Can::AfterTheCall));
    assert!(!model.restarts);
    assert_eq!(source.state().fetches.len(), 1);

    program.send(Intent::Leave);
    program.wait("offer after it", |model| can(model) == Some(Can::Now));
    program.send(Intent::Update);
    let model = program.wait("new version", is_ready);
    assert!(!model.restarts, "only a click does that");
    program.send(Intent::Restart);
    program.wait("restart", |model| model.restarts);
    let swap = program.close().expect("nothing to start");
    assert_eq!(source.swaps(), 0, "not before the end of the program");
    swap();
    assert_eq!(source.swaps(), 1);
}

/// The server takes its time, and somebody can talk as soon as it answers.
#[test]
fn an_attempt_to_connect_is_a_call_too() {
    let data = Folder::new();
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let server = place(silent.local_addr().unwrap());
    let source = Imagined::with("0.2.0");
    let mut program = start_with(source.options(), &data);
    program.wait("offer", |model| can(model) == Some(Can::Now));
    program.connect(&server, "");
    let model = program.wait_for(Stage::Connecting(server));
    assert_eq!(can(&model), Some(Can::AfterTheCall));
    program.send(Intent::Cancel);
    program.wait("offer after it", |model| can(model) == Some(Can::Now));
    program.close();
}

/// Also while the connection is lost: the client comes back by itself, and then somebody can talk again.
#[test]
fn a_lost_connection_is_still_a_call() {
    let (data, server) = (Folder::new(), FakeServer::start("").unwrap());
    let source = Imagined::with("0.2.0");
    let mut program = start_with(source.options(), &data);
    program.connect(&place(server.address()), "");
    program.wait_for(Stage::Online);
    drop(server);
    let is_lost = |model: &Model| matches!(model.stage, Stage::Reconnecting(..));
    program.wait("lost connection", is_lost);
    program.wait("news", |model| can(model) == Some(Can::AfterTheCall));
    program.close();
}

#[test]
fn a_new_version_that_nobody_starts_is_not_started() {
    let data = Folder::new();
    let source = Imagined::with("0.2.0");
    let mut program = start_with(source.options(), &data);
    program.wait("offer", |model| can(model).is_some());
    program.send(Intent::Update);
    let model = program.wait("new version", is_ready);
    let seen = model
        .other_notices
        .iter()
        .find(|seen| seen.kind() == "update");
    program.send(Intent::Close(seen.unwrap().clone()));
    program.wait("silence", |model| news(model).is_none());
    assert!(program.close().is_none());
}

#[test]
fn the_choice_and_a_version_that_failed_are_remembered() {
    let data = Folder::new();
    let source = Imagined::with("0.3.0");
    let mut options = source.options();
    options.failed = Some(version("0.2.0"));
    let mut program = start_with(options, &data);
    let model = program.wait("news", |model| news(model).is_some());
    assert!(matches!(news(&model), Some(News::CameBack { .. })));
    program.wait("answer", |model| {
        let updates = model.settings.updates.unwrap();
        updates.on && updates.answered == Some(0)
    });
    program.close();

    // The next start was told nothing, and knows it.
    let mut program = start_with(source.options(), &data);
    program.wait("offer", |model| can(model).is_some());
    let failed = Some(version("0.2.0"));
    assert_eq!(source.state().looks, [failed, failed]);
    program.send(Intent::LookForUpdates(false));
    let model = program.wait("silence", |model| news(model).is_none());
    assert!(!model.settings.updates.unwrap().on);
    program.close();

    let mut program = start_with(source.options(), &data);
    program.wait("choice", |model| {
        model.settings.updates.is_some_and(|updates| !updates.on)
    });
    thread::sleep(Duration::from_millis(100));
    assert_eq!(source.state().looks.len(), 2);
    program.close();
}

/// Maybe the user had switched it off. Nobody knows, so GitHub hears nothing before he says that he wants it.
#[test]
fn without_the_settings_nobody_is_asked() {
    let data = Folder::new();
    fs::write(data.0.join("settings.json"), "{\"no_update_check\": tr").unwrap();
    let source = Imagined::with("0.2.0");
    let mut program = start_with(source.options(), &data);
    let model = program.wait("message", |model| storage(model).is_some());
    let text = storage(&model).unwrap();
    assert!(text.contains("does not look for new versions"), "{text}");
    program.wait("choice", |model| {
        model.settings.updates.is_some_and(|updates| !updates.on)
    });
    program.send(Intent::Mute(true));
    program.settle();
    assert!(source.state().looks.is_empty());
    program.send(Intent::LookForUpdates(true));
    program.wait("offer", |model| can(model) == Some(Can::Now));
    program.close();
    // It is a choice like every other one.
    let mut program = start_with(source.options(), &data);
    program.wait("offer", |model| can(model) == Some(Can::Now));
    assert_eq!(storage(&program.model()), None);
    program.close();
}

#[test]
fn a_build_that_is_no_release_does_not_speak_of_it() {
    let data = Folder::new();
    let mut program = Program::start(&data, None);
    program.send(Intent::Update);
    program.send(Intent::Restart);
    program.settle();
    let model = program.wait_for(Stage::Connect);
    assert_eq!(model.settings.updates, None);
    assert_eq!(news(&model), None);
    assert!(program.close().is_none());
}
