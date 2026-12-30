//! Opens the real window, clicks in it and takes pictures of it: with made-up scenes, and with a
//! server on this computer. It needs the program `gpui-driver`; the job `window` in
//! `.github/workflows/ci.yml` shows how to install it.
//!
//! ```text
//! cargo test -p brmble-app --features driver --test window
//! cargo test -p brmble-app --features driver --test window -- --ignored    (needs Docker)
//! ```
//!
//! Settings and secrets go to a folder under `target`, never to that of a user.
//!
//! The windows do not take the keyboard, and each one closes before the next one opens. The pictures
//! are in `target/tmp/window`. The talk key comes from the standard input of the program: no build with
//! the driver listens to the real keyboard.
#![cfg(windows)]

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::windows::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use brmble_testkit::fake_server::{FakeServer, LOBBY, Seen};
use serde_json::Value;
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_ENDSESSION, WM_QUERYENDSESSION};

const PATIENCE: Duration = Duration::from_secs(60);

/// The messages of Windows to one program.
mod session {
    use windows_sys::Win32::Foundation::{HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        ENDSESSION_CLOSEAPP, EnumWindows, GetWindowThreadProcessId, SMTO_NORMAL,
        SendMessageTimeoutW,
    };
    use windows_sys::core::BOOL;

    struct Search {
        program: u32,
        found: Vec<HWND>,
    }

    /// The windows on the desktop, also hidden ones, that belong to this program.
    pub fn windows_of(program: u32) -> Vec<HWND> {
        unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
            // SAFETY: `EnumWindows` below passes this on during its call, and nobody else uses it then.
            let search = unsafe { &mut *(search as *mut Search) };
            let mut owner = 0;
            // SAFETY: `owner` is there for the whole call. A window that is gone leaves it at 0.
            unsafe { GetWindowThreadProcessId(window, &mut owner) };
            if owner == search.program {
                search.found.push(window);
            }
            1
        }
        let found = Vec::new();
        let mut search = Search { program, found };
        // SAFETY: `look` has the right form, and `search` outlives the call.
        unsafe { EnumWindows(Some(look), &raw mut search as LPARAM) };
        search.found
    }

    /// `None` if nobody answered.
    pub fn send(window: HWND, message: u32, value: usize) -> Option<usize> {
        let (mut answer, why) = (0, ENDSESSION_CLOSEAPP as LPARAM);
        // SAFETY: these messages have no pointers in them, and `answer` is there for the whole call.
        let sent = unsafe {
            SendMessageTimeoutW(
                window,
                message,
                value,
                why,
                SMTO_NORMAL,
                10_000,
                &mut answer,
            )
        };
        (sent != 0).then_some(answer)
    }
}

struct App(Child);

impl App {
    fn open(scene: &str, size: &str) -> Self {
        Self::start(&["--demo", scene, "--size", size])
    }

    /// The real program, with a folder of its own.
    fn with_data(folder: &Path, size: &str) -> Self {
        Self::start(&["--data", folder.to_str().unwrap(), "--size", size])
    }

    fn start(arguments: &[&str]) -> Self {
        let program = env!("CARGO_BIN_EXE_brmble-app");
        let mut program = Command::new(program);
        let program = program.args(arguments).stdin(Stdio::piped());
        let app = Self(program.spawn().unwrap());
        let start = Instant::now();
        while let Err(error) = app.try_ask(&["wait-idle"]) {
            assert!(
                start.elapsed() < PATIENCE,
                "{arguments:?}: no window: {error}"
            );
            std::thread::sleep(Duration::from_millis(100));
        }
        app
    }

    fn try_ask(&self, question: &[&str]) -> Result<Value, String> {
        let pid = self.0.id().to_string();
        let mut driver = Command::new("gpui-driver");
        let driver = driver.args(["--json", "--pid", &pid]).args(question);
        let answer = driver
            .output()
            .map_err(|error| format!("gpui-driver: {error}"))?;
        if !answer.status.success() {
            return Err(String::from_utf8_lossy(&answer.stderr).into_owned());
        }
        serde_json::from_slice(&answer.stdout).map_err(|error| error.to_string())
    }

    fn ask(&self, question: &[&str]) -> Value {
        self.try_ask(question)
            .unwrap_or_else(|error| panic!("{question:?}: {error}"))
    }

    /// Turns the wheel over a part that is visible. The driver does it in the middle of the part, and that of the
    /// whole page can be behind the voice bar.
    fn scroll(&self, id: &str, by: &str) {
        self.ask(&["scroll", id, "--delta-y", by]);
        self.ask(&["wait-idle"]);
    }

    /// The name of a part, as screen readers get it.
    fn says(&self, id: &str) -> Option<String> {
        fn find(node: &Value, id: &str) -> Option<String> {
            if node["id"] == id {
                return node["text"].as_str().map(str::to_owned);
            }
            node["children"]
                .as_array()?
                .iter()
                .find_map(|child| find(child, id))
        }
        let answer = self.ask(&["tree"]);
        let tree = answer.get("tree").unwrap_or(&answer);
        find(tree, id)
    }

    #[track_caller]
    fn wait_for(&self, id: &str, text: &str) {
        let start = Instant::now();
        while self.says(id).as_deref() != Some(text) {
            assert!(
                start.elapsed() < PATIENCE,
                "{id} does not say {text:?}. The window shows {:#?}",
                self.texts()
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// All that is on the screen, for a test that fails.
    fn texts(&self) -> Vec<String> {
        fn walk(node: &Value, texts: &mut Vec<String>) {
            if let (Some(id), Some(text)) = (node["id"].as_str(), node["text"].as_str()) {
                texts.push(format!("{id}: {text}"));
            }
            for child in node["children"].as_array().into_iter().flatten() {
                walk(child, texts);
            }
        }
        let answer = self.ask(&["tree"]);
        let mut texts = Vec::new();
        walk(answer.get("tree").unwrap_or(&answer), &mut texts);
        texts
    }

    /// Does something with the imagined keyboard, for example `down 42`. See `keyboard::Imagined`.
    fn keyboard(&self, line: &str) {
        let mut input = self.0.stdin.as_ref().unwrap();
        writeln!(input, "{line}").unwrap();
    }

    /// Puts a text into a field, in place of what is there.
    fn fill(&self, id: &str, text: &str) {
        self.ask(&["click", id]);
        self.ask(&["key", "ctrl-a"]);
        self.ask(&["type", text]);
    }

    fn connect(&self, address: SocketAddr, name: &str, password: &str) {
        self.wait_for("connect-title", "Connect to a server");
        self.fill("connect-address", &address.to_string());
        self.fill("connect-name", name);
        self.fill("connect-password", password);
        self.ask(&["click", "connect-go"]);
    }

    /// Closes the window, and waits until the program is gone by itself.
    fn close(self) {
        // Without /F this only asks the window to close, as Alt+F4 does. The driver cannot click on the
        // button: Windows handles the mouse there, and not GPUI.
        let pid = self.0.id().to_string();
        let asked = Command::new("taskkill").args(["/PID", &pid]).output();
        assert!(asked.unwrap().status.success());
        self.wait_until_gone();
    }

    /// Asks every window of this program whether the session may end, and then says whether it does. Gives the time
    /// until the program was gone, or until it heard that it goes on.
    fn end_session(&mut self, ends: bool) -> Duration {
        // The program cannot give its number to another one, because this test still has a handle of it.
        let windows = session::windows_of(self.0.id());
        assert!(!windows.is_empty());
        for window in &windows {
            assert_eq!(session::send(*window, WM_QUERYENDSESSION, 0), Some(1));
        }
        let start = Instant::now();
        for window in windows {
            // Nothing answers any more once the program has ended.
            let answer = session::send(window, WM_ENDSESSION, usize::from(ends));
            assert!(ends || answer.is_some());
        }
        while ends && self.0.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < PATIENCE, "the program goes on");
            std::thread::sleep(Duration::from_millis(5));
        }
        start.elapsed()
    }

    fn wait_until_gone(mut self) {
        let start = Instant::now();
        while self.0.try_wait().unwrap().is_none() {
            assert!(
                start.elapsed() < Duration::from_secs(8),
                "the program goes on without a window"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn picture(&self, path: &Path) {
        let _ = std::fs::remove_file(path);
        let answer = self.ask(&["screenshot", "-o", path.to_str().unwrap()]);
        println!("{}: {answer}", path.display());
        assert!(
            std::fs::metadata(path).unwrap().len() > 10_000,
            "an empty picture"
        );
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
        // The driver keeps a file for each program. If Windows gives the number of this one to the
        // next one, `gpui-driver` finds the old file first and then deletes the new one.
        let file = format!("gpui-driver/{}.json", self.0.id());
        let _ = std::fs::remove_file(std::env::temp_dir().join(file));
    }
}

#[test]
fn the_window_shows_every_scene() {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("window");
    std::fs::create_dir_all(&folder).unwrap();
    let voice = "voice-state";
    let scenes = [
        ("ready", voice, "Speak to send"),
        ("sending", voice, "Sending"),
        ("muted", voice, "You are muted"),
        ("deafened", voice, "You are deafened"),
        ("key", voice, "Hold Caps Lock to talk"),
        ("mouse", voice, "Hold Mouse: forward button to talk"),
        ("key-closed", voice, "Let go of Caps Lock first"),
        ("kept", voice, "Nobody hears you: muted by an administrator"),
        ("no-microphone", voice, "No microphone"),
        ("hang", voice, "State unknown. Others may hear you"),
        ("twice", "refused-close", "Close"),
        ("starting", "starting-state", "One moment"),
        ("old-account", "old-account-take", "Take it along"),
        ("account", "account-title", "Who are you on this server?"),
        ("connect", "connect-title", "Connect to a server"),
        ("failed", "connect-title", "Connect to a server"),
        (
            "connecting",
            "connecting-state",
            "Connecting to voice.example.com",
        ),
        (
            "certificate",
            "certificate-title",
            "This may be another server",
        ),
        ("reconnecting", voice, "Nobody hears you: not connected"),
        ("full", voice, "Nobody hears you: not connected"),
        ("kicked", "ended-retry", "Connect again"),
        (
            "notices",
            "notice-tunnel",
            "Voice takes the slower way (TCP)",
        ),
        ("chat", "show-chat", "Chat, 2 new"),
        ("history", "show-chat", "Chat, 3 new"),
        (
            "update",
            "notice-update",
            "Brmble 0.1.0-test.16 is there. You have 0.1.0-test.15",
        ),
        (
            "update-ready",
            "notice-update",
            "Brmble 0.1.0-test.16 is ready. Brmble closes and opens again",
        ),
        (
            "update-failed",
            "notice-update",
            "Brmble 0.1.0-test.16 did not start here. You have 0.1.0-test.15 again",
        ),
    ];
    assert_eq!(
        scenes.map(|(name, ..)| name),
        brmble_app::demo::Scene::ALL.map(|(name, _)| name)
    );
    let waits = "Press a key or mouse button. Esc or a click here keeps the old one";
    for size in ["1280x800", "960x600"] {
        for (scene, id, text) in scenes {
            let app = App::open(scene, size);
            app.wait_for(id, text);
            app.ask(&["wait-idle"]);
            app.picture(&folder.join(format!("{scene}-{size}.png")));
        }
        for (scene, name) in [("key", "Caps Lock"), ("mouse", "Mouse: forward button")] {
            let app = App::open(scene, size);
            app.ask(&["click", "open-settings"]);
            app.wait_for("settings-key", &format!("Talk key: {name}"));
            app.ask(&["wait-idle"]);
            if scene == "key" {
                app.picture(&folder.join(format!("settings-{size}.png")));
            }
            app.scroll("settings-microphone", "-2000");
            app.picture(&folder.join(format!("settings-{scene}-{size}.png")));
            app.ask(&["click", "settings-key"]);
            app.wait_for("settings-key", waits);
            app.ask(&["wait-idle"]);
            app.picture(&folder.join(format!("settings-{scene}-waits-{size}.png")));
        }
        let app = App::open("ready", size);
        app.ask(&["click", "person-3-sound"]);
        app.wait_for("person-3-volume", "Volume: 50 %");
        app.ask(&["wait-idle"]);
        app.picture(&folder.join(format!("volume-{size}.png")));

        let app = App::open("chat", size);
        app.ask(&["click", "show-chat"]);
        app.wait_for("chat-new", "New from here");
        app.ask(&["wait-idle"]);
        app.picture(&folder.join(format!("chat-new-{size}.png")));
        app.ask(&["type", "On my way"]);
        app.wait_for("chat-send", "Send to Deep Dive");
        app.picture(&folder.join(format!("chat-write-{size}.png")));
        app.ask(&["click", "chat-send"]);
        app.wait_for("message-8", "You: On my way");
        app.ask(&["wait-idle"]);
        app.picture(&folder.join(format!("chat-sent-{size}.png")));

        let app = App::open("history", size);
        app.ask(&["click", "show-chat"]);
        app.wait_for("chat-new", "New from here");
        app.ask(&["wait-idle"]);
        app.picture(&folder.join(format!("history-{size}.png")));
        app.ask(&["click", "channel-1-new"]);
        app.wait_for("chat-back", "Back to Deep Dive");
        app.ask(&["wait-idle"]);
        app.picture(&folder.join(format!("history-elsewhere-{size}.png")));
    }
}

#[test]
fn a_click_reaches_the_worker_and_comes_back() {
    let app = App::open("sending", "1280x800");
    app.wait_for("voice-state", "Sending");
    app.ask(&["click", "voice-mute"]);
    app.wait_for("voice-state", "You are muted");
    app.ask(&["click", "voice-mute"]);
    app.wait_for("voice-state", "Speak to send");
    app.ask(&["click", "channel-1-fold"]);
    app.wait_for("channel-1-fold", "Unfold Lobby");
    app.ask(&["click", "person-3-sound"]);
    app.ask(&["click", "person-3-louder"]);
    app.wait_for("person-3-volume", "Volume: 60 %");
    app.ask(&["click", "person-3-mute"]);
    app.wait_for("person-3", "Tilde, Muted by you, 60 %");
    app.ask(&["click", "voice-leave"]);
    app.wait_for("connect-title", "Connect to a server");
}

#[test]
fn somebody_connects_leaves_and_comes_back() {
    let app = App::open("connect", "1280x800");
    app.ask(&["click", "connect-name"]);
    app.ask(&["key", "ctrl-a"]);
    app.ask(&["type", "Wren two"]);
    app.ask(&["click", "connect-go"]);
    app.wait_for("voice-state", "Speak to send");
    app.wait_for("person-2", "Wren two (you), Not speaking");
    app.ask(&["click", "voice-leave"]);
    app.wait_for(
        "connect-recent-Wren two@voice.example.com",
        "Connect to voice.example.com as Wren two",
    );
    app.ask(&["click", "connect-recent-Rook@voice.example.com"]);
    app.wait_for("voice-state", "Speak to send");
}

/// An empty folder for the data of one test.
fn data(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

#[test]
fn the_real_worker_connects_and_leaves_with_the_window() {
    let folder = data("connect");
    let server = FakeServer::start("swordfish").unwrap();
    let here = server.address();
    let app = App::with_data(&folder, "1280x800");
    app.connect(here, "Rook", "wrong");
    app.wait_for(
        "connect-problem",
        "The password is wrong. The server says: \"Invalid server password\"",
    );
    app.fill("connect-password", "swordfish");
    app.ask(&["click", "connect-go"]);
    app.wait_for("server", &format!("Server {here}"));
    app.wait_for("voice-state", "Speak to send");
    // The devices are imagined. That of the headset asks before it opens.
    app.ask(&["click", "open-settings"]);
    let desk = "settings-microphone-fake:Desk microphone";
    let headset = "settings-microphone-fake:Headset of Rook";
    app.wait_for(desk, "Desk microphone, in use");
    app.ask(&["click", headset]);
    app.wait_for("notice-bluetooth-act", "Use it");
    app.wait_for(headset, "Headset of Rook");
    app.wait_for(desk, "Desk microphone, in use");
    app.wait_for("voice-state", "Speak to send");
    app.ask(&["click", "notice-bluetooth-act"]);
    app.wait_for(headset, "Headset of Rook, in use");
    app.wait_for("voice-state", "Speak to send");
    app.ask(&["click", "settings-close"]);
    app.ask(&["click", "voice-mute"]);
    app.wait_for("voice-state", "You are muted");
    app.ask(&["click", &format!("channel-{LOBBY}")]);
    app.ask(&["key", "enter"]);
    app.wait_for("people-title", "Lobby, 1 person");
    app.close();
    let start = Instant::now();
    while server.count(|seen| matches!(seen, Seen::Left(_))) == 0 {
        assert!(start.elapsed() < PATIENCE, "still connected");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The next time one click is enough.
    let app = App::with_data(&folder, "1280x800");
    let line = format!("connect-recent-Rook@{here}");
    app.wait_for(&line, &format!("Connect to {here} as Rook"));
    app.ask(&["click", &line]);
    app.wait_for("server", &format!("Server {here}"));
    app.close();
}

/// With the mouse and with the space bar. The driver presses in the program and not in Windows. A
/// release that gets lost would end only a bit later, and this would not notice: that is for the tests
/// of the view.
#[test]
fn the_talk_button_sends_while_somebody_holds_it() {
    let folder = data("talk");
    let server = FakeServer::start("").unwrap();
    let app = App::with_data(&folder, "960x600");
    app.connect(server.address(), "Rook", "");
    app.wait_for("voice-state", "Speak to send");
    app.ask(&["click", "open-settings"]);
    // There is no room for it in a window of this size, so this has to scroll first.
    app.scroll("settings-microphone", "-2000");
    app.ask(&["click", "settings-mode-key"]);
    app.scroll("settings-mode-key", "2000");
    app.ask(&["click", "settings-close"]);
    let silence = "Hold the button to talk";
    app.wait_for("voice-state", silence);

    // When each packet came, and whether it was the end.
    let voice = |start: Instant| {
        let seen = server.seen().into_iter();
        let voice = seen.filter_map(|(at, seen)| match seen {
            Seen::Voice { last, .. } if at > start => Some((at - start, last)),
            _ => None,
        });
        voice.collect::<Vec<_>>()
    };
    let is_silent = server.count(|seen| matches!(seen, Seen::Voice { .. })) == 0;
    assert!(is_silent, "nobody held it yet");
    // The mouse also gives the button the keyboard. `focus` of the driver would be a click of its own.
    for hold in [
        ["click", "voice-talk", "--hold", "3000"],
        ["key", "space", "--hold", "3000"],
    ] {
        let pressed = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| app.ask(&hold));
            app.wait_for("voice-state", "Sending");
        });
        app.wait_for("voice-state", silence);
        // What is on its way still arrives.
        std::thread::sleep(Duration::from_millis(500));
        let sent = voice(pressed);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            voice(pressed).len(),
            sent.len(),
            "{hold:?}: still on the air"
        );
        // The window has to say all the time that it still works, or the worker lets go early. Each
        // packet has 10 ms, so pieces with something missing in between are not enough. The number of
        // ends proves nothing: there is one more each time that a busy computer keeps the sound of the
        // microphone for 60 ms. Without its sign of life a hold has 0.8 s.
        let sound = Duration::from_millis(10) * sent.len() as u32;
        let ends: Vec<_> = sent.iter().filter(|(_, last)| *last).collect();
        println!("{hold:?}: {sound:?} of sound, ends {ends:?}");
        assert!(sound > Duration::from_secs(2), "{hold:?}: {sound:?}");
        assert!(sent.last().unwrap().1, "{hold:?}: no end");
    }
    app.close();
}

/// In the settings, which stay open.
fn choose_f8(app: &App) {
    app.ask(&["click", "open-settings"]);
    for (seen, id) in [
        ("settings-microphone", "settings-mode-key"),
        ("settings-mode-key", "settings-key"),
    ] {
        // It is below the edge of a window of this size.
        app.scroll(seen, "-2000");
        app.ask(&["click", id]);
        app.wait_for("voice-state", "Hold the button to talk");
    }
    app.wait_for(
        "settings-key",
        "Press a key or mouse button. Esc or a click here ends this",
    );
    // 42 is the scan code of F8. The key that was chosen has to go up before it counts.
    app.keyboard("down 42");
    app.wait_for("settings-key", "Talk key: F8");
    app.wait_for("voice-state", "Let go of F8 first");
    app.keyboard("up 42");
    app.wait_for("voice-state", "Hold F8 to talk");
}

#[test]
fn a_key_is_chosen_and_opens_the_microphone() {
    let folder = data("key");
    let server = FakeServer::start("").unwrap();
    let app = App::with_data(&folder, "960x600");
    app.connect(server.address(), "Rook", "");
    app.wait_for("voice-state", "Speak to send");
    choose_f8(&app);
    let voice = || {
        let seen = server.seen().into_iter();
        let voice = seen.filter_map(|(_, seen)| match seen {
            Seen::Voice { last, .. } => Some(last),
            _ => None,
        });
        voice.collect::<Vec<_>>()
    };
    let is_silent = || {
        std::thread::sleep(Duration::from_millis(500));
        let sent = voice();
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(voice().len(), sent.len(), "still on the air");
        assert!(sent.last().is_none_or(|last| *last), "no end");
        sent.len()
    };
    assert_eq!(is_silent(), 0, "nobody held it yet");

    app.keyboard("down 42");
    app.wait_for("voice-state", "Sending");
    app.keyboard("up 42");
    app.wait_for("voice-state", "Hold F8 to talk");
    let first = is_silent();
    assert!(first > 0);

    // The key stays down, and Brmble closes the microphone by itself.
    app.keyboard("down 42");
    app.wait_for("voice-state", "Sending");
    app.keyboard("lock");
    app.wait_for("voice-state", "Let go of F8 first");
    let reason = "Microphone closed: Windows was locked, or asked for permission";
    app.wait_for("voice-closed", reason);
    assert!(is_silent() > first);
    app.keyboard("up 42");
    app.wait_for("voice-state", "Hold F8 to talk");
    app.close();
    let settings = std::fs::read_to_string(folder.join("settings.json")).unwrap();
    assert!(settings.contains("\"key:0042\""), "{settings}");
}

/// With the messages that Windows sends at the end of a session, and an installer that closes the program. They only
/// go to the windows of the program of this test.
#[test]
fn the_call_and_the_settings_end_with_the_session() {
    let folder = data("session");
    let server = FakeServer::start("").unwrap();
    let mut app = App::with_data(&folder, "1280x800");
    app.connect(server.address(), "Rook", "");
    app.wait_for("voice-state", "Speak to send");
    choose_f8(&app);
    // Whether each packet was the end. One that came after the connection closed counts too.
    let voice = || {
        let seen = server.seen().into_iter();
        let voice = seen.filter_map(|(_, seen)| match seen {
            Seen::Voice { last, .. } | Seen::TooLate { last, .. } => Some(last),
            _ => None,
        });
        voice.collect::<Vec<_>>()
    };
    let left = || server.count(|seen| matches!(seen, Seen::Left(_)));
    app.keyboard("down 42");
    app.wait_for("voice-state", "Sending");

    // Another program does not want it, so the session goes on.
    app.end_session(false);
    std::thread::sleep(Duration::from_millis(500));
    let before = voice().len();
    std::thread::sleep(Duration::from_millis(1000));
    assert!(voice().len() > before + 50, "the call does not go on");
    app.wait_for("voice-state", "Sending");
    assert_eq!(left(), 0);

    app.scroll("settings-key", "250");
    // A virus scanner has the file of the settings just when something changes.
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .share_mode(0)
        .open(folder.join("settings.new"))
        .unwrap();
    app.ask(&["click", "settings-steady-soften"]);
    std::thread::sleep(Duration::from_millis(100));
    let took = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(held);
        });
        app.end_session(true)
    });
    println!("the program ended {took:?} after the message");
    assert!(took < Duration::from_secs(4), "Windows waits 5 s: {took:?}");
    // What is on its way still arrives.
    std::thread::sleep(Duration::from_millis(500));
    let settings = std::fs::read_to_string(folder.join("settings.json")).unwrap();
    let saved = settings.contains("\"suppress_noise\": true");
    let (ends, left) = (voice().last().copied(), left());
    println!(
        "setting saved: {saved}, last packet is the end: {ends:?}, connections closed: {left}"
    );
    assert!(saved, "{settings}");
    assert_eq!((ends, left), (Some(true), 1));
}

#[test]
fn only_one_copy_uses_a_folder() {
    let folder = data("twice");
    let title = "connect-title";
    let first = App::with_data(&folder, "1280x800");
    first.wait_for(title, "Connect to a server");
    let second = App::with_data(&folder, "1280x800");
    assert_eq!(second.says(title), None);
    let reason = second.says("refused-reason").unwrap();
    assert!(reason.starts_with("Brmble runs already"), "{reason}");
    second.ask(&["click", "refused-close"]);
    second.wait_until_gone();

    // Windows ends the lock of a program that stops at once, as after a crash.
    drop(first);
    let third = App::with_data(&folder, "1280x800");
    third.wait_for(title, "Connect to a server");
    third.close();
}

/// The official server. It is removed at the end, and it stops by itself if this test is killed.
struct Container {
    name: String,
    address: SocketAddr,
    password: String,
}

impl Container {
    /// On a port that works. Docker Desktop takes connections on some ports and never passes them
    /// on, also not to the next container. That says nothing about our program, so it does not get
    /// to see such a port.
    fn start() -> Self {
        for _ in 0..5 {
            let container = Self::make(free_address());
            if container.is_reached() {
                return container;
            }
            println!("Docker passes nothing on to {}", container.address);
        }
        panic!("Docker passes nothing on");
    }

    /// Another server at the same address.
    fn replace(self) -> Self {
        let address = self.address;
        drop(self);
        let container = Self::make(address);
        assert!(container.is_reached(), "Docker passes nothing on any more");
        container
    }

    fn is_reached(&self) -> bool {
        let line = TcpStream::connect_timeout(&self.address, Duration::from_secs(5));
        let start = Instant::now();
        while line.is_ok() && start.elapsed() < Duration::from_secs(5) {
            // The server writes this before anything is sent.
            if self.log().contains("New connection: ") {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Each one makes a certificate of its own.
    fn make(address: SocketAddr) -> Self {
        let random = random_text();
        let (id, password) = random.split_at(12);
        let name = format!("brmble-app-{id}");
        let mut docker = Command::new("docker");
        docker.args(["run", "--detach", "--rm", "--name", &name]);
        for protocol in ["tcp", "udp"] {
            docker.args(["--publish", &format!("{address}:64738/{protocol}")]);
        }
        let output = docker
            .env("MUMBLE_CONFIG_SERVERPASSWORD", password)
            .args(["--env", "MUMBLE_CONFIG_SERVERPASSWORD"])
            .args(["--entrypoint", "timeout"])
            .arg("mumblevoip/mumble-server:v1.5.939")
            .args(["--kill-after=5", "300"])
            .args(["/entrypoint.sh", "/usr/bin/mumble-server"])
            .output()
            .expect("this test needs Docker");
        let container = Self {
            name,
            address,
            password: password.into(),
        };
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        let start = Instant::now();
        while !container.log().contains("Server listening on") {
            assert!(start.elapsed() < PATIENCE, "{}", container.log());
            std::thread::sleep(Duration::from_millis(200));
        }
        container
    }

    /// Without the password that the server makes for its administrator.
    fn log(&self) -> String {
        let output = Command::new("docker").args(["logs", &self.name]).output();
        let output = output.expect("docker logs");
        let text = [output.stdout, output.stderr].concat();
        let text = String::from_utf8_lossy(&text);
        let lines = text.lines().filter(|line| !line.contains("SuperUser"));
        lines.collect::<Vec<_>>().join("\n")
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        if std::thread::panicking() {
            println!("log of the server:\n{}", self.log());
        }
        let _ = Command::new("docker")
            .args(["rm", "--force", &self.name])
            .output();
    }
}

fn random_text() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0_u8; 24];
    SystemRandom::new().fill(&mut bytes).unwrap();
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A port that is free for TCP and UDP at this moment.
fn free_address() -> SocketAddr {
    loop {
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = tcp.local_addr().unwrap();
        if UdpSocket::bind(address).is_ok() {
            return address;
        }
    }
}

#[test]
#[ignore = "needs Docker"]
fn the_real_server_gets_another_certificate() {
    let folder = data("certificate");
    let pictures = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("window");
    std::fs::create_dir_all(&pictures).unwrap();
    let first = Container::start();
    let app = App::with_data(&folder, "1280x800");
    app.connect(first.address, "Rook", &first.password);
    app.wait_for("voice-state", "Speak to send");
    app.ask(&["wait-idle"]);
    app.picture(&pictures.join("real-online.png"));
    app.ask(&["click", "voice-leave"]);
    app.wait_for("connect-title", "Connect to a server");

    let second = first.replace();
    app.connect(second.address, "Rook", &second.password);
    app.wait_for("certificate-title", "This may be another server");
    app.ask(&["wait-idle"]);
    app.picture(&pictures.join("real-certificate.png"));
    // The server wrote nothing about us, because we told it nothing.
    assert!(!second.log().contains("Rook"), "{}", second.log());
    app.ask(&["click", "certificate-refuse"]);
    app.connect(second.address, "Rook", &second.password);
    app.wait_for("certificate-title", "This may be another server");
    app.ask(&["click", "certificate-trust"]);
    app.wait_for("voice-state", "Speak to send");
    assert!(second.log().contains("Rook"), "{}", second.log());
    app.close();
}
