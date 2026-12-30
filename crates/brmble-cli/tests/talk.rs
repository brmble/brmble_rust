//! The program itself, with files for the sound, against the fake server.

#[path = "../../brmble-engine/tests/common/mod.rs"]
mod sound;

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::time::{Duration, Instant};

use brmble_testkit::fake_chat::{FRIEND, FakeChat};
use brmble_testkit::fake_server::{FakeServer, Seen};
use brmble_testkit::path::compare;
use brmble_testkit::relay::Relay;
use brmble_testkit::sim::{Replay, read_wav, write_wav};
use brmble_testkit::suppression::clicks::Dice;

/// A folder that is removed again.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("brmble-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn brmble(fake: &FakeServer, name: &str, arguments: &[&str]) -> Command {
    brmble_at(fake.address(), name, arguments)
}

fn brmble_at(server: SocketAddr, name: &str, arguments: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_brmble"));
    command
        .args(["talk", "--server", &server.to_string()])
        .args(["--name", name])
        .args(arguments)
        .env("BRMBLE_PASSWORD", "secret")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

fn text(path: &Path) -> &str {
    path.to_str().unwrap()
}

/// What it printed, after it ended by itself.
fn finish(child: Child) -> String {
    let output = child.wait_with_output().unwrap();
    let printed = String::from_utf8_lossy(&output.stdout).into_owned();
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{printed}\n{errors}");
    printed
}

fn wait_for(fake: &FakeServer, name: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while fake.session_of(name).is_none() {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Where the file of somebody begins in the output of the same program.
fn begins(printed: &str) -> f64 {
    let after = printed.split("the input begins at ").nth(1).unwrap();
    after.split(' ').next().unwrap().parse().unwrap()
}

/// This runs in real time next to other tests, and a busy computer costs sound. Once is enough to
/// prove that everything arrives.
#[test]
fn a_file_goes_to_the_file_of_somebody_else() {
    let mut shares = Vec::new();
    while shares.last().is_none_or(|share| *share < 0.7) {
        assert!(shares.len() < 5, "{shares:?}");
        shares.push(from_file_to_file());
    }
}

/// She would like her name to be read as news about copies.
const ANNA: &str = "copies: on 1.000000000";

/// Returns how much of the speech in one file is in the other.
fn from_file_to_file() -> f64 {
    let folder = Folder::new("files");
    let fake = FakeServer::start("secret").unwrap();
    let said = sound::speech(4.0);
    write_wav(&folder.file("said.wav"), &[&said]).unwrap();
    let heard = folder.file("heard.wav");
    let to = ["--to", text(&heard), "--seconds", "12", "--show-copies"];
    let ben = brmble(&fake, "ben", &to).spawn().unwrap();
    wait_for(&fake, "ben");
    let file = folder.file("said.wav");
    let echo = folder.file("nothing.wav");
    let mut anna = brmble(
        &fake,
        ANNA,
        &["--from", text(&file), "--to", text(&echo), "--mode", "key"],
    )
    .spawn()
    .unwrap();
    // Down for a part of the file, and a name that nobody has.
    let mut keys = anna.stdin.take().unwrap();
    writeln!(keys, "down\nlevel nobody 1\nwait 30\nquit").unwrap();
    let anna = finish(anna);
    let ben = finish(ben);

    for expected in [
        &format!("connected as {ANNA}"),
        ">>> SENDING",
        "nobody with that name",
        "Sending: ",
    ] {
        assert!(anna.contains(expected), "{expected}: {anna}");
    }
    assert!(ben.contains(&format!("{ANNA} speaks")), "{ben}");
    assert!(ben.contains(&format!("\non the server: {ANNA}")), "{ben}");
    // Only who asked for them gets the lines about copies, and nobody can be found by them.
    let is_ours = |line: &&str| line.starts_with("copies:");
    assert_eq!(anna.lines().filter(is_ours).count(), 0, "{anna}");
    assert!(Replay::of_log(&ben).unwrap().answers > 0, "{ben}");
    for line in ben.lines().filter(is_ours) {
        for other in [ANNA, "ben", "127.0.0.1"] {
            assert!(!line.contains(other), "{line}");
        }
    }
    // Anna hears nobody, and knows where her own file was in that silence.
    assert!(begins(&anna) > 0.0);
    let echo = read_wav(&echo).unwrap();
    assert!(echo.iter().all(|sample| *sample == 0.0));
    assert!(echo.len() as f64 / 48_000.0 > begins(&anna) + 4.0);

    let heard = read_wav(&heard).unwrap();
    let first = heard.iter().position(|sample| sample.abs() > 1e-3).unwrap();
    let from = first.saturating_sub(9600);
    let found = compare(&said, &heard[from..], 9600, 19_200);
    let alike = found.iter().filter(|piece| piece.likeness > 0.7).count();
    alike as f64 / found.len() as f64
}

/// What the suppressor does is tested in the engine. This is about the option.
#[test]
fn steady_noise_gets_softer_only_if_asked_for() {
    let (as_it_is, softer) = (
        noise_after_speech(&[]),
        noise_after_speech(&["--suppress-noise"]),
    );
    assert!((as_it_is + 50.0).abs() < 3.0, "{as_it_is} dBFS");
    assert!(
        softer < as_it_is - 15.0,
        "{softer} dBFS, and {as_it_is} without"
    );
}

/// Sends speech in noise at -50 dBFS, and returns how loud the noise after it arrives, in dBFS.
fn noise_after_speech(option: &[&str]) -> f32 {
    let folder = Folder::new(&format!("noise-{}", option.len()));
    let fake = FakeServer::start("secret").unwrap();
    let mut said = sound::speech(2.0);
    said.resize(5 * 48_000, 0.0);
    let mut dice = Dice::new(1);
    let most = 10f32.powf(-50.0 / 20.0) * 3f32.sqrt();
    said.iter_mut()
        .for_each(|sample| *sample += dice.between(-most, most));
    let (file, heard) = (folder.file("said.wav"), folder.file("heard.wav"));
    write_wav(&file, &[&said]).unwrap();
    let ben = brmble(&fake, "ben", &["--to", text(&heard), "--seconds", "12"])
        .spawn()
        .unwrap();
    wait_for(&fake, "ben");
    let arguments = ["--from", text(&file), "--mode", "continuous"];
    let anna = brmble(&fake, "anna", &[&arguments, option].concat())
        .spawn()
        .unwrap();
    let anna = finish(anna);
    assert_eq!(
        anna.contains("noise suppression is on"),
        !option.is_empty(),
        "{anna}"
    );
    finish(ben);

    let heard = read_wav(&heard).unwrap();
    let first = heard.iter().position(|sample| sample.abs() > 0.02).unwrap();
    let noise = &heard[first + 3 * 48_000..][..48_000];
    let power = noise.iter().map(|sample| sample * sample).sum::<f32>() / noise.len() as f32;
    10.0 * power.max(1e-12).log10()
}

#[test]
fn it_ends_by_itself_and_says_what_is_wrong() {
    let folder = Folder::new("wrong");
    let fake = FakeServer::start("another").unwrap();
    let to = folder.file("heard.wav");
    let output = brmble(&fake, "anna", &["--to", text(&to), "--seconds", "20"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(errors.contains("the connection ended"), "{errors}");

    let fake = FakeServer::start("secret").unwrap();
    let start = Instant::now();
    let child = brmble(&fake, "anna", &["--to", text(&to), "--seconds", "1"]);
    finish({ child }.spawn().unwrap());
    let took = start.elapsed();
    assert!((1.0..5.0).contains(&took.as_secs_f64()), "{took:?}");
}

/// Two programs on a server with a chat. One of them comes back later and gets what it missed.
#[test]
fn a_brmble_server_has_a_chat() {
    let fake = FakeServer::start("secret").unwrap();
    let chat = FakeChat::start().unwrap();
    fake.set_welcome(&format!("Welcome{}", chat.marker()));
    chat.write(1, FRIEND, "from before");
    let run = |name: &str, commands: &str| {
        let arguments = [
            "--microphone",
            "none",
            "--loudspeaker",
            "none",
            "--channel",
            "Lobby",
        ];
        let mut program = brmble(&fake, name, &arguments).spawn().unwrap();
        writeln!(
            program.stdin.take().unwrap(),
            "wait 4\n{commands}\nwait 3\nquit"
        )
        .unwrap();
        finish(program)
    };
    let anna = run("anna", "say hello from anna");
    assert!(anna.contains("chat of Friend: from before"), "{anna}");
    assert!(anna.contains("chat of you: hello from anna"), "{anna}");
    assert_eq!(chat.texts(1), ["from before", "hello from anna"]);
    // Those with plain Mumble get it too, and only once.
    let is_copy =
        |seen: &Seen| matches!(seen, Seen::Text { html, .. } if html == "hello from anna");
    assert_eq!(fake.count(is_copy), 1);
    let ben = run("ben", "");
    assert!(ben.contains(": hello from anna"), "{ben}");
}

/// Somebody who types.
struct Typist {
    program: Child,
    input: ChildStdin,
}

impl Typist {
    /// Without a channel he stays in the root channel.
    fn start(server: SocketAddr, name: &str, channel: Option<&str>) -> Self {
        let mut arguments = vec!["--microphone", "none", "--loudspeaker", "none"];
        arguments.extend(
            channel
                .into_iter()
                .flat_map(|channel| ["--channel", channel]),
        );
        let mut program = brmble_at(server, name, &arguments).spawn().unwrap();
        let input = program.stdin.take().unwrap();
        Self { program, input }
    }

    fn types(&mut self, command: &str) {
        writeln!(self.input, "{command}").unwrap();
    }

    /// Everything that he saw.
    fn ends(mut self) -> String {
        self.types("quit");
        drop(self.input);
        finish(self.program)
    }
}

#[track_caller]
fn until(what: &str, is_true: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(30);
    while !is_true() {
        assert!(Instant::now() < end, "never: {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The chat of the server knows nothing about it, so it is as if there was none.
#[test]
fn the_root_channel_has_no_chat() {
    let fake = FakeServer::start("secret").unwrap();
    let chat = FakeChat::start().unwrap();
    fake.set_welcome(&format!("Welcome{}", chat.marker()));
    let mut anna = Typist::start(fake.address(), "anna", None);
    let mut ben = Typist::start(fake.address(), "ben", None);
    until("both have a chat", || chat.sockets() == 2);
    // Both know that by now.
    std::thread::sleep(Duration::from_millis(500));
    anna.types("say hello from anna");
    ben.types("say hello from ben");
    let texts = |seen: &Seen| matches!(seen, Seen::Text { .. });
    until("both texts are on the server", || fake.count(texts) == 2);
    std::thread::sleep(Duration::from_millis(500));
    let (anna, ben) = (anna.ends(), ben.ends());
    assert!(anna.contains("hello from ben"), "{anna}");
    assert!(ben.contains("hello from anna"), "{ben}");
}

/// Who answers after that can be another server, and says so in its welcome text.
#[test]
fn a_new_connection_has_a_new_chat() {
    let fake = FakeServer::start("secret").unwrap();
    let relay = Relay::start(fake.address()).unwrap();
    let (old, new) = (FakeChat::start().unwrap(), FakeChat::start().unwrap());
    fake.set_welcome(&format!("Welcome{}", old.marker()));
    let mut anna = Typist::start(relay.address(), "anna", Some("Lobby"));
    until("the chat knows her", || old.sockets() == 1);
    std::thread::sleep(Duration::from_millis(500));
    anna.types("say one");
    until("it is in the chat", || old.texts(1) == ["one"]);
    old.hold(Some("/send/"));
    anna.types("say two");
    until("it is on its way", || old.held() == 1);

    fake.set_welcome(&format!("Welcome{}", new.marker()));
    relay.cut();
    until("the old chat ends", || {
        old.sockets() == 0 && old.held() == 0
    });
    until("the new one knows her", || new.sockets() == 1);
    std::thread::sleep(Duration::from_millis(500));
    anna.types("say three");
    until("it is in the new one", || !new.texts(1).is_empty());
    let anna = anna.ends();
    assert!(anna.contains("chat of you: three"), "{anna}");
    assert!(anna.contains("It can have arrived"), "{anna}");
    assert_eq!(
        (old.texts(1), new.texts(1)),
        (vec!["one".into()], vec!["three".into()])
    );
    let is_two = |seen: &Seen| matches!(seen, Seen::Text { html, .. } if html == "two");
    assert_eq!(fake.count(is_two), 0);
}

#[test]
fn a_message_that_did_not_leave_can_go_again() {
    let fake = FakeServer::start("secret").unwrap();
    let chat = FakeChat::start().unwrap();
    fake.set_welcome(&format!("Welcome{}", chat.marker()));
    let mut anna = Typist::start(fake.address(), "anna", Some("Lobby"));
    until("the chat knows her", || chat.sockets() == 1);
    chat.allow(1, false);
    std::thread::sleep(Duration::from_millis(500));
    anna.types("say hello");
    std::thread::sleep(Duration::from_millis(500));
    chat.allow(1, true);
    std::thread::sleep(Duration::from_millis(500));
    assert!(chat.texts(1).is_empty());
    anna.types("again");
    until("it is in the chat", || chat.texts(1) == ["hello"]);
    let anna = anna.ends();
    assert!(anna.contains("your message did not leave"), "{anna}");
}

#[test]
fn another_account_has_another_chat() {
    let fake = FakeServer::start("secret").unwrap();
    let chat = FakeChat::start().unwrap();
    fake.set_welcome(&format!("Welcome{}", chat.marker()));
    let mut anna = Typist::start(fake.address(), "anna", Some("Lobby"));
    until("the chat knows her", || chat.sockets() == 1);
    std::thread::sleep(Duration::from_millis(500));
    chat.hold(Some("/send/"));
    anna.types("say one");
    until("it is on its way", || chat.held() == 1);
    let logins = || {
        let asked = chat.asked().into_iter();
        asked.filter(|asked| asked.path == "/auth/token").count()
    };
    let before = logins();
    chat.set_account("@other:fake.test");
    // One for the old chat, and one for the new.
    until("a new chat", || {
        logins() == before + 2 && chat.sockets() == 1
    });
    chat.hold(None);
    std::thread::sleep(Duration::from_millis(500));
    anna.types("say two");
    until("it is in the chat", || chat.texts(1) == ["two"]);

    chat.set_account("@third:fake.test");
    until("no chat", || chat.sockets() == 0);
    let before = logins();
    std::thread::sleep(Duration::from_millis(1000));
    assert_eq!(logins(), before, "it could go on for ever");
    anna.types("say three");
    let is_three = |seen: &Seen| matches!(seen, Seen::Text { html, .. } if html == "three");
    until("it goes over Mumble", || fake.count(is_three) == 1);
    let anna = anna.ends();
    assert!(
        anna.contains("What you wrote and did not arrive is not sent"),
        "{anna}"
    );
    assert!(anna.contains("the chat stops"), "{anna}");
    assert_eq!(chat.texts(1), ["two"]);
}
