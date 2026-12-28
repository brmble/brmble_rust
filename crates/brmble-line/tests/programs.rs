//! Both programs with real sockets on this computer, and a line between them that loses what it is told to.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use brmble_line::code::{Code, read_codes};
use brmble_line::packet::{Answer, Arrived, Key, Question, SIZE, open};
use brmble_line::record::{Entry, LINE, Line, Mark, Record};

/// A folder that is removed again.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = format!("brmble-line-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        std::fs::create_dir_all(&folder).unwrap();
        Self(folder)
    }

    fn write(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }

    fn records(&self) -> Vec<String> {
        let files = std::fs::read_dir(&self.0).unwrap();
        let files = files.map(|file| file.unwrap().path());
        let is_ours = |path: &PathBuf| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.starts_with("line-test-")
        };
        let mut files: Vec<PathBuf> = files.filter(is_ours).collect();
        files.sort();
        files
            .iter()
            .map(|file| std::fs::read_to_string(file).unwrap())
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Stopped when the test is over, also if it fails.
struct Running(Option<Child>);

impl Running {
    fn stop(mut self) -> String {
        let mut child = self.0.take().unwrap();
        child.kill().unwrap();
        let output = child.wait_with_output().unwrap();
        String::from_utf8(output.stdout).unwrap() + &String::from_utf8(output.stderr).unwrap()
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(child) = &mut self.0 {
            child.kill().ok();
            child.wait().ok();
        }
    }
}

struct Rig {
    folder: Folder,
    server: Running,
    port: u16,
    code: Code,
    secrets: Vec<String>,
}

impl Rig {
    fn new(name: &str) -> Self {
        let folder = Folder::new(name);
        let made = Command::new(env!("CARGO_BIN_EXE_line-server"))
            .args(["new-codes", "2"])
            .output()
            .unwrap();
        let codes = String::from_utf8(made.stdout).unwrap();
        let file = folder.write("codes.txt", &codes);
        let free = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let server = Command::new(env!("CARGO_BIN_EXE_line-server"))
            .args(["--port", &port.to_string(), "--codes"])
            .arg(file)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        Self {
            folder,
            server: Running(Some(server)),
            port,
            code: read_codes(&codes).unwrap().swap_remove(1),
            secrets: codes.lines().map(|line| line[7..].to_owned()).collect(),
        }
    }

    fn client(&self, port: u16, secret: &str, seconds: u32) -> Child {
        let text = format!("server 127.0.0.1:{port}\ncode 1 {secret}\n");
        let file = self.folder.write("line.txt", &text);
        Command::new(env!("CARGO_BIN_EXE_line-test"))
            .args([
                "--connection",
                "wifi",
                "--seconds",
                &seconds.to_string(),
                "--file",
            ])
            .arg(file)
            .arg("--folder")
            .arg(&self.folder.0)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    fn measure(&self, port: u16, seconds: u32) -> (String, bool) {
        let output = self.client(port, &self.secrets[1], seconds);
        let output = output.wait_with_output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        (
            text + &String::from_utf8(output.stderr).unwrap(),
            output.status.success(),
        )
    }

    /// Nothing that anybody can read has a code or an address in it.
    fn says_nothing(&self, texts: &[&str]) {
        for text in texts {
            for secret in &self.secrets {
                assert!(!text.contains(&secret[..8]), "{text}");
            }
            for other in ["127.0.0.1", &self.port.to_string(), "Secret"] {
                assert!(!text.contains(other), "{other}: {text}");
            }
        }
    }
}

fn lines(record: &Record) -> impl Iterator<Item = &Line> {
    record.entries.iter().filter_map(|entry| match entry {
        Entry::Line(line) => Some(&**line),
        Entry::Break { .. } => None,
    })
}

/// A line between the client and the server. It loses some packets and keeps their numbers.
struct Relay {
    port: u16,
    lost: Arc<Mutex<[BTreeSet<u32>; 2]>>,
    ends: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Relay {
    /// `loses` gets the direction and the number of the probe, or of the one that is answered.
    fn start(rig: &Rig, loses: fn(bool, u32) -> bool) -> Self {
        let near = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let far = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        far.connect((Ipv4Addr::LOCALHOST, rig.port)).unwrap();
        let port = near.local_addr().unwrap().port();
        let lost = Arc::new(Mutex::new([BTreeSet::new(), BTreeSet::new()]));
        let ends = Arc::new(AtomicBool::new(false));
        let key = Key::new(&rig.code.secret);
        let (list, stop) = (lost.clone(), ends.clone());
        let client = Arc::new(AtomicU16::new(0));
        let thread = thread::spawn(move || {
            let mut bytes = [0; SIZE];
            for socket in [&near, &far] {
                socket.set_nonblocking(true).unwrap();
            }
            while !stop.load(Ordering::Relaxed) {
                let mut is_idle = true;
                if let Ok((length, from)) = near.recv_from(&mut bytes) {
                    is_idle = false;
                    client.store(from.port(), Ordering::Relaxed);
                    assert_eq!(length, SIZE, "of another size");
                    match open::<Question>(&key, &bytes).unwrap().1 {
                        Question::Probe(n) if loses(true, n) => {
                            list.lock().unwrap()[0].insert(n);
                        }
                        _ => {
                            far.send(&bytes).unwrap();
                        }
                    }
                }
                if let Ok(length) = far.recv(&mut bytes) {
                    is_idle = false;
                    assert_eq!(length, SIZE, "of another size");
                    match open::<Answer>(&key, &bytes).unwrap().1 {
                        Answer::Arrived(Arrived { probe, .. }) if loses(false, probe) => {
                            list.lock().unwrap()[1].insert(probe);
                        }
                        _ => {
                            let port = client.load(Ordering::Relaxed);
                            let to = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                            near.send_to(&bytes, to).unwrap();
                        }
                    }
                }
                if is_idle {
                    thread::sleep(Duration::from_micros(200));
                }
            }
        });
        Self {
            port,
            lost,
            ends,
            thread: Some(thread),
        }
    }

    fn lost(&self) -> [BTreeSet<u32>; 2] {
        self.lost.lock().unwrap().clone()
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.ends.store(true, Ordering::Relaxed);
        let thread = self.thread.take().unwrap().join();
        if !thread::panicking() {
            thread.unwrap();
        }
    }
}

#[test]
fn the_file_names_every_packet_that_the_line_lost() {
    let rig = Rig::new("lost");
    // A piece of ten in a row each second, and every 13th answer.
    let relay = Relay::start(&rig, |to_server, n| match to_server {
        true => n % 100 < 10,
        false => n % 13 == 5,
    });
    let (screen, is_good) = rig.measure(relay.port, 8);
    assert!(
        is_good && screen.contains("Done: it is complete."),
        "{screen}"
    );
    let files = rig.folder.records();
    assert_eq!(files.len(), 1);
    let record = Record::parse(&files[0]).unwrap();
    assert_eq!(lines(&record).count(), 8);
    let named = |back: bool| -> BTreeSet<u32> {
        let marks = lines(&record).flat_map(|line| if back { line.back } else { line.there });
        let lost = (0..).zip(marks).filter(|(_, mark)| *mark == Mark::Lost);
        lost.map(|(n, _)| n).collect()
    };
    let [there, back] = relay.lost();
    assert_eq!((named(false), named(true)), (there.clone(), back.clone()));
    assert_eq!((there.len(), back.is_empty()), (80, false));
    let end = record.end.clone().unwrap();
    let left_out = lines(&record).filter(|line| !line.why.losses_count());
    let left_out = left_out.count();
    let wanted = format!("left out: {left_out} seconds that do not count");
    assert!(end.contains(&wanted) && screen.contains(&wanted), "{end}");
    if left_out == 0 {
        let wanted = format!(
            "800 packets sent; lost on the way there: 80 of 800 (10.00%); lost on the way back: {} of 720",
            back.len()
        );
        assert!(end.contains(&wanted), "{end}");
    }

    // The code is used up, so a second try gets no answer, and leaves no file.
    let (screen, is_good) = rig.measure(rig.port, 1);
    assert!(!is_good && screen.contains("does not answer"), "{screen}");
    assert_eq!(rig.folder.records().len(), 1);
    let secrets = rig.secrets.clone();
    assert!(secrets.iter().all(|secret| secret.len() == 32));
    // A second of news.
    thread::sleep(Duration::from_millis(1500));
    let Rig {
        folder,
        server,
        port,
        code,
        ..
    } = rig;
    let log = server.stop();
    assert!(
        log.contains("code 1: begins") && log.contains("and ends"),
        "{log}"
    );
    let rig = Rig {
        folder,
        server: Running(None),
        port,
        code,
        secrets,
    };
    rig.says_nothing(&[&log, &screen, &files[0]]);
}

/// Closing the window is no error: all lines until then are there, but for the last 15 seconds, as the client says.
#[test]
fn what_was_measured_stays_when_the_window_is_closed() {
    let rig = Rig::new("closed");
    let client = Running(Some(rig.client(rig.port, &rig.secrets[1], 60)));
    let start = Instant::now();
    let count = || {
        let files = rig.folder.records();
        let record = files.first().and_then(|file| Record::parse(file).ok());
        record.map_or(0, |record| lines(&record).count())
    };
    while count() == 0 {
        assert!(start.elapsed() < Duration::from_secs(60));
        thread::sleep(Duration::from_millis(50));
    }
    let first = start.elapsed();
    println!("the first line is there after {first:.1?}");
    assert!(first < Duration::from_secs(15), "{first:?}");
    let screen = client.stop();
    assert!(
        screen.contains("except for the last 15 seconds"),
        "{screen}"
    );
    let record = Record::parse(&rig.folder.records()[0]).unwrap();
    assert!(lines(&record).count() >= 1 && record.end.is_none());
    // With the same code it can begin again, in a new file.
    let (screen, is_good) = rig.measure(rig.port, 1);
    assert!(is_good, "{screen}");
    let again = Record::parse(&rig.folder.records()[0]).unwrap();
    assert!(again.end.is_some() || record.end.is_none());
    assert_eq!(rig.folder.records().len(), 2);
}

/// Somebody else has the port, or the code is wrong. That is ten packets, and a clear word.
#[test]
fn a_stranger_gets_ten_packets() {
    let rig = Rig::new("stranger");
    let stranger = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = stranger.local_addr().unwrap().port();
    let (screen, is_good) = rig.measure(port, 5);
    assert!(!is_good && screen.contains("does not answer"), "{screen}");
    stranger.set_nonblocking(true).unwrap();
    let mut bytes = [0; 2 * SIZE];
    let count = std::iter::from_fn(|| match stranger.recv(&mut bytes) {
        Ok(length) => Some(length),
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            None
        }
    });
    assert_eq!(count.collect::<Vec<_>>(), [SIZE; 10]);
    assert!(rig.folder.records().is_empty());
}

#[test]
fn a_missing_file_is_a_clear_word() {
    let nowhere = Path::new("no such folder").join("line.txt");
    let output = Command::new(env!("CARGO_BIN_EXE_line-test"))
        .args(["--connection", "cable", "--file"])
        .arg(nowhere)
        .output()
        .unwrap();
    let screen = String::from_utf8(output.stdout).unwrap();
    assert!(
        !output.status.success() && screen.contains("Unpack the whole zip"),
        "{screen}"
    );
}

/// The client has no count of what it does not read in time. So its buffer has to be large enough to need none: more
/// than all answers of a second, after which a line does not count.
#[test]
fn the_buffer_of_the_client_holds_seconds() {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    socket2::SockRef::from(&socket)
        .set_recv_buffer_size(1 << 20)
        .unwrap();
    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    for _ in 0..20_000 {
        sender
            .send_to(&[7; SIZE], socket.local_addr().unwrap())
            .unwrap();
    }
    socket
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let mut bytes = [0; SIZE];
    let count = std::iter::from_fn(|| socket.recv(&mut bytes).ok()).count();
    println!(
        "{count} packets fit, {:.1} s of answers",
        count as f64 / LINE as f64
    );
    assert!(count > 3 * LINE, "{count}");
}
