//! Opens the real window with made-up scenes, clicks in it and takes pictures of it. It needs the
//! program `gpui-driver`; the job `window` in `.github/workflows/ci.yml` shows how to install it.
//!
//! ```text
//! cargo test -p brmble-app --features driver --test window
//! ```
//!
//! The windows do not take the keyboard, and each one closes before the next one opens. The pictures
//! are in `target/tmp/window`.
#![cfg(windows)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde_json::Value;

const PATIENCE: Duration = Duration::from_secs(60);

struct App(Child);

impl App {
    fn open(scene: &str, size: &str) -> Self {
        let program = env!("CARGO_BIN_EXE_brmble-app");
        let app = Self(
            Command::new(program)
                .args(["--demo", scene, "--size", size])
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while let Err(error) = app.try_ask(&["wait-idle"]) {
            assert!(start.elapsed() < PATIENCE, "{scene}: no window: {error}");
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

    fn wait_for(&self, id: &str, text: &str) {
        let start = Instant::now();
        while self.says(id).as_deref() != Some(text) {
            assert!(
                start.elapsed() < PATIENCE,
                "{id} says {:?} and not {text:?}",
                self.says(id)
            );
            std::thread::sleep(Duration::from_millis(50));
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
        ("key", voice, "Hold Mouse 4 to talk"),
        ("kept", voice, "Nobody hears you: muted by an administrator"),
        ("no-microphone", voice, "No microphone"),
        ("hang", voice, "State unknown. Others may hear you"),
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
    ];
    assert_eq!(
        scenes.map(|(name, ..)| name),
        brmble_app::demo::Scene::ALL.map(|(name, _)| name)
    );
    for size in ["1280x800", "960x600"] {
        for (scene, id, text) in scenes {
            let app = App::open(scene, size);
            app.wait_for(id, text);
            app.ask(&["wait-idle"]);
            app.picture(&folder.join(format!("{scene}-{size}.png")));
        }
        let app = App::open("key", size);
        app.ask(&["click", "open-settings"]);
        app.wait_for("settings-key", "Key: Mouse 4");
        app.ask(&["wait-idle"]);
        app.picture(&folder.join(format!("settings-{size}.png")));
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
