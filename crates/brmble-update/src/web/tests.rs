//! Against an imagined GitHub in this process, with a certificate that was made for the test. The real one
//! is never asked: every name leads to 127.0.0.1.

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::Mutex;
use std::thread;
use std::time::Instant;

use rustls::pki_types::PrivatePkcs8KeyDer;
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use ureq::http::Uri;
use ureq::tls::Certificate;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};

use super::*;
use crate::signed::tests::{key, signed_file};

const LIST_PATH: &str = "api.github.com/repos/brmble/brmble_rust/releases?per_page=10";
const FOLDER: &str = "github.com/brmble/brmble_rust/releases/download/v0.1.0-test.15";
const ZIP: &[u8] = &[7; 200_000];

/// What the imagined GitHub does with a question.
#[derive(Clone)]
enum Answer {
    File(Vec<u8>),
    Status(u16),
    /// Goes on at another address.
    To(String),
    /// Says that it has more than it sends.
    Cut(Vec<u8>, usize),
    /// Does not say how much it has, and ends without a word.
    CutUnsaid(Vec<u8>),
    /// Never ends, and does not say so.
    Endless,
    /// A byte every 50 ms.
    Drip,
    Silence,
}

/// So long that a slow computer never gets there.
const PATIENT: Limits = Limits {
    small: Duration::from_secs(60),
    zip: Duration::from_secs(60),
    silence: Duration::from_secs(60),
};

struct Server {
    address: SocketAddr,
    certificate: Vec<u8>,
    /// The first line and the headers of every question.
    questions: Arc<Mutex<Vec<String>>>,
}

impl Server {
    /// `answers` has the host and the path of each file.
    fn new(answers: Vec<(String, Answer)>) -> Self {
        let names = ["api.github.com", "github.com", "elsewhere.example"].map(String::from);
        let made = rcgen::generate_simple_self_signed(names).unwrap();
        let secret = PrivatePkcs8KeyDer::from(made.signing_key.serialize_der());
        let config = ServerConfig::builder_with_provider(Arc::new(crypto_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![made.cert.der().clone()], secret.into())
            .unwrap();
        let (config, answers) = (Arc::new(config), Arc::new(answers));
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let server = Self {
            address: listener.local_addr().unwrap(),
            certificate: made.cert.der().to_vec(),
            questions: Arc::default(),
        };
        let questions = server.questions.clone();
        // It ends with the process.
        thread::spawn(move || {
            for stream in listener.incoming() {
                let (config, answers) = (config.clone(), answers.clone());
                let questions = questions.clone();
                thread::spawn(move || {
                    let tls = ServerConnection::new(config).unwrap();
                    // A client that goes away is no fault here.
                    let _ = serve(StreamOwned::new(tls, stream.unwrap()), &answers, &questions);
                });
            }
        });
        server
    }

    /// A way to this server, for whatever name.
    fn web(&self) -> Web {
        self.web_with(&self.certificate, PATIENT)
    }

    fn web_with(&self, certificate: &[u8], limits: Limits) -> Web {
        let roots = [Certificate::from_der(certificate).to_owned()];
        let config = config(RootCerts::new_with_certs(&roots), limits);
        let agent = Agent::with_parts(config, DefaultConnector::new(), Here(self.address));
        Web { agent, limits }
    }

    fn questions(&self) -> Vec<String> {
        self.questions.lock().unwrap().clone()
    }
}

#[derive(Debug)]
struct Here(SocketAddr);

impl Resolver for Here {
    fn resolve(
        &self,
        _: &Uri,
        _: &Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.empty();
        addresses.push(self.0);
        Ok(addresses)
    }
}

fn serve(
    mut stream: StreamOwned<ServerConnection, TcpStream>,
    answers: &[(String, Answer)],
    questions: &Mutex<Vec<String>>,
) -> io::Result<()> {
    let mut question = Vec::new();
    while !question.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        question.push(byte[0]);
    }
    let question = String::from_utf8(question).unwrap();
    let path = question.split(' ').nth(1).unwrap();
    let host = question
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("host: ")
                .map(String::from)
        })
        .unwrap();
    let wanted = format!("{host}{path}");
    questions.lock().unwrap().push(question);
    let answer = answers.iter().find(|(address, _)| *address == wanted);
    let answer = answer.map_or(Answer::Status(404), |(_, answer)| answer.clone());

    let mut head = |status: u16, more: String| {
        write!(
            stream,
            "HTTP/1.1 {status} X\r\nConnection: close\r\n{more}\r\n"
        )
    };
    match answer {
        Answer::File(bytes) => {
            head(200, format!("Content-Length: {}\r\n", bytes.len()))?;
            stream.write_all(&bytes)?;
        }
        Answer::Status(status) => {
            head(status, "Content-Length: 5\r\n".into())?;
            stream.write_all(b"sorry")?;
        }
        Answer::To(address) => {
            head(302, format!("Location: {address}\r\nContent-Length: 0\r\n"))?;
        }
        Answer::Cut(bytes, said) => {
            head(200, format!("Content-Length: {said}\r\n"))?;
            stream.write_all(&bytes)?;
        }
        Answer::CutUnsaid(bytes) => {
            head(200, String::new())?;
            stream.write_all(&bytes)?;
        }
        Answer::Endless => {
            head(200, String::new())?;
            loop {
                stream.write_all(&[b' '; 4096])?;
            }
        }
        Answer::Drip => {
            head(200, String::new())?;
            loop {
                stream.write_all(b" ")?;
                stream.flush()?;
                thread::sleep(Duration::from_millis(50));
            }
        }
        Answer::Silence => {
            stream.flush()?;
            thread::sleep(Duration::from_secs(60));
        }
    }
    stream.conn.send_close_notify();
    stream.flush()?;
    // So that Windows does not throw away what was sent: it does that if something is unread.
    let _ = stream.sock.shutdown(std::net::Shutdown::Write);
    let _ = stream.sock.read(&mut [0; 64]);
    Ok(())
}

fn version(text: &str) -> Version {
    Version::read(text).unwrap()
}

fn list() -> Answer {
    let list = br#"[
        {"tag_name": "v0.1.0-test.14", "draft": false},
        {"tag_name": "v0.1.0-test.15", "draft": false}
    ]"#;
    Answer::File(list.to_vec())
}

fn signed() -> Answer {
    Answer::File(signed_file(version("0.1.0-test.15"), ZIP))
}

fn signed_path() -> String {
    format!("{FOLDER}/Brmble-v0.1.0-test.15.update")
}

fn zip_path() -> String {
    format!("{FOLDER}/Brmble-v0.1.0-test.15.zip")
}

/// The first two files are right.
fn server_with(zip: Answer) -> Server {
    let list = (LIST_PATH.into(), list());
    Server::new(vec![list, (signed_path(), signed()), (zip_path(), zip)])
}

fn newest(web: &Web) -> Result<Option<Zip>, Trouble> {
    web.newest(&key(7), version("0.1.0-test.14"), None)
}

fn download(zip: Answer) -> Result<Vec<u8>, Trouble> {
    let server = server_with(zip);
    let web = server.web();
    web.download(&newest(&web).unwrap().unwrap(), |_| true)
}

/// The answer to the first question of all.
fn after_the_list(list: Answer) -> Result<Option<Zip>, Trouble> {
    newest(&Server::new(vec![(LIST_PATH.into(), list), (signed_path(), signed())]).web())
}

#[test]
fn a_new_version_is_found_and_fetched() {
    let server = server_with(Answer::File(ZIP.to_vec()));
    let web = server.web();
    let zip = newest(&web).unwrap().unwrap();
    assert_eq!(zip.version(), version("0.1.0-test.15"));
    let mut seen = Vec::new();
    let bytes = web.download(&zip, |bytes| {
        seen.push(bytes);
        true
    });
    assert!(bytes.unwrap() == ZIP);
    assert_eq!((seen[0], *seen.last().unwrap()), (0, ZIP.len() as u64));
    assert!(seen.is_sorted());
}

/// The whole question, so that nothing more gets in without somebody looking at it.
#[test]
fn github_learns_nothing_about_us() {
    let server = server_with(Answer::File(ZIP.to_vec()));
    let web = server.web();
    let zip = newest(&web).unwrap().unwrap();
    web.download(&zip, |_| true).unwrap();
    let questions = server.questions();
    let paths = [LIST_PATH.into(), signed_path(), zip_path()];
    assert_eq!(questions.len(), paths.len());
    for (question, address) in questions.iter().zip(paths) {
        let (host, path) = address.split_once('/').unwrap();
        let mut lines: Vec<_> = question.trim_end().lines().collect();
        assert_eq!(lines.remove(0), format!("GET /{path} HTTP/1.1"));
        lines.sort_unstable();
        let host = format!("host: {host}");
        assert_eq!(lines, ["accept: */*", &host, "user-agent: Brmble"]);
    }
}

#[test]
fn without_a_new_version_only_the_list_is_read() {
    let server = server_with(Answer::File(ZIP.to_vec()));
    for (ours, failed) in [
        ("0.1.0-test.15", None),
        ("0.1.0", None),
        ("0.1.0-test.14", Some("0.1.0-test.15")),
    ] {
        let found = server
            .web()
            .newest(&key(7), version(ours), failed.map(version));
        assert_eq!(found.unwrap(), None, "{ours}");
    }
    assert_eq!(server.questions().len(), 3);
}

#[test]
fn another_host_may_have_the_file_and_no_other_way_than_https() {
    let there = "https://elsewhere.example/files/1?name=a";
    let answers = vec![
        (LIST_PATH.into(), list()),
        (signed_path(), signed()),
        (zip_path(), Answer::To(there.into())),
        (there.replace("https://", ""), Answer::File(ZIP.to_vec())),
    ];
    let web = Server::new(answers).web();
    let zip = newest(&web).unwrap().unwrap();
    assert!(web.download(&zip, |_| true).unwrap() == ZIP);

    let found = download(Answer::To("http://elsewhere.example/files/1".into()));
    let Err(Trouble::NoConnection(error)) = found else {
        panic!("{:?}", found.map(|bytes| bytes.len()));
    };
    assert!(
        matches!(error, ureq::Error::RequireHttpsOnly(_)),
        "{error:?}"
    );
}

#[test]
fn it_is_sent_on_at_most_four_times() {
    let step = |n: u32| format!("elsewhere.example/{n}");
    for (steps, right) in [(4, true), (5, false)] {
        let mut answers = vec![(LIST_PATH.into(), Answer::To(format!("https://{}", step(1))))];
        for n in 1..steps {
            answers.push((step(n), Answer::To(format!("https://{}", step(n + 1)))));
        }
        answers.push((step(steps), Answer::File(b"[]".to_vec())));
        let found = newest(&Server::new(answers).web());
        assert_eq!(found.is_ok(), right, "{steps}: {found:?}");
    }
    let circle = after_the_list(Answer::To(format!("https://{LIST_PATH}")));
    assert!(
        matches!(circle, Err(Trouble::NoConnection(_))),
        "{circle:?}"
    );
}

#[test]
fn a_refusal_is_no_answer() {
    for status in [403, 404, 429, 500, 503] {
        let found = after_the_list(Answer::Status(status));
        assert!(
            matches!(found, Err(Trouble::Refused(s)) if s == status),
            "{found:?}"
        );
        let found = download(Answer::Status(status));
        assert!(matches!(found, Err(Trouble::Refused(s)) if s == status));
    }
    // There is a new release, and its signed file is not there.
    let found = newest(&Server::new(vec![(LIST_PATH.into(), list())]).web());
    assert!(matches!(found, Err(Trouble::Refused(404))), "{found:?}");
}

#[test]
fn a_small_file_may_not_be_large() {
    let with = |bytes: usize| {
        let mut list = b"[]".to_vec();
        list.resize(bytes, b' ');
        after_the_list(Answer::File(list))
    };
    assert_eq!(with(LARGEST).unwrap(), None);
    for found in [
        with(LARGEST + 1),
        with(2 * LARGEST),
        after_the_list(Answer::Endless),
    ] {
        assert!(matches!(found, Err(Trouble::TooLarge)), "{found:?}");
    }
    let signed = Answer::File(vec![b'x'; signed::LARGEST + 1]);
    let found =
        newest(&Server::new(vec![(LIST_PATH.into(), list()), (signed_path(), signed)]).web());
    assert!(matches!(found, Err(Trouble::TooLarge)), "{found:?}");
}

#[test]
fn it_does_not_wait_for_ever() {
    let short = Duration::from_secs(1);
    let silence = Limits {
        silence: short,
        ..PATIENT
    };
    let small = Limits {
        small: short,
        ..PATIENT
    };
    let zip = Limits {
        zip: short,
        ..PATIENT
    };
    // Only one limit is short each time, so it is that one that ends it.
    for (of_zip, answer, limits) in [
        (false, Answer::Silence, silence),
        (false, Answer::Drip, small),
        (true, Answer::Silence, silence),
        (true, Answer::Drip, zip),
    ] {
        let server = if of_zip {
            server_with(answer)
        } else {
            Server::new(vec![(LIST_PATH.into(), answer)])
        };
        let web = server.web_with(&server.certificate, limits);
        let found = of_zip.then(|| newest(&web).unwrap().unwrap());
        let start = Instant::now();
        let trouble = match found {
            Some(zip) => web.download(&zip, |_| true).unwrap_err(),
            None => newest(&web).unwrap_err(),
        };
        let took = start.elapsed();
        assert!(matches!(trouble, Trouble::TooSlow), "{trouble:?}");
        assert!(
            (short / 2..short * 30).contains(&took),
            "{limits:?}: {took:?}"
        );
    }
}

#[test]
fn only_the_signed_bytes_are_given() {
    let half = ZIP[1..].to_vec();
    let mut other = ZIP.to_vec();
    other[100_000] ^= 1;
    let more = [ZIP, b"!"].concat();
    let cases = [
        (Answer::Cut(half.clone(), ZIP.len()), "Cut"),
        (Answer::CutUnsaid(half.clone()), "Cut"),
        (Answer::File(half), "Cut"),
        (Answer::File(Vec::new()), "Cut"),
        (Answer::File(other), "OtherZip"),
        (Answer::File(more), "TooLarge"),
        (Answer::Endless, "TooLarge"),
    ];
    for (n, (answer, expected)) in cases.into_iter().enumerate() {
        let trouble = download(answer).map(|bytes| bytes.len()).unwrap_err();
        assert_eq!(format!("{trouble:?}"), expected, "{n}");
    }
}

#[test]
fn a_file_of_somebody_else_is_no_new_version() {
    let web = server_with(Answer::File(ZIP.to_vec())).web();
    let found = web.newest(&key(8), version("0.1.0-test.14"), None);
    let expected = Refusal::Signature;
    assert!(
        matches!(found, Err(Trouble::NotOurs(why)) if why == expected),
        "{found:?}"
    );
    // An old release under the tag of the new one.
    let old = Answer::File(signed_file(version("0.1.0-test.13"), ZIP));
    let found = newest(&Server::new(vec![(LIST_PATH.into(), list()), (signed_path(), old)]).web());
    let expected = Refusal::OtherVersion;
    assert!(
        matches!(found, Err(Trouble::NotOurs(why)) if why == expected),
        "{found:?}"
    );
}

#[test]
fn a_page_instead_of_a_list_is_said() {
    for page in [
        "<html>Please log in</html>",
        r#"{"message": "Not here"}"#,
        "",
    ] {
        let found = after_the_list(Answer::File(page.into()));
        assert!(matches!(found, Err(Trouble::NoList)), "{found:?}");
    }
}

#[test]
fn a_download_can_be_stopped() {
    let server = server_with(Answer::File(ZIP.to_vec()));
    let web = server.web();
    let zip = newest(&web).unwrap().unwrap();
    let before = server.questions().len();
    let found = web.download(&zip, |_| false);
    assert!(matches!(found, Err(Trouble::Stopped)));
    assert_eq!(server.questions().len(), before, "it asked all the same");
    let mut last = 0;
    let found = web.download(&zip, |bytes| {
        last = bytes;
        bytes == 0
    });
    assert!(matches!(found, Err(Trouble::Stopped)));
    assert!((1..ZIP.len() as u64).contains(&last), "{last}");
}

#[test]
fn a_certificate_that_nobody_knows_is_refused() {
    let server = server_with(Answer::File(ZIP.to_vec()));
    let other = Server::new(Vec::new());
    let found = newest(&server.web_with(&other.certificate, PATIENT));
    assert!(matches!(found, Err(Trouble::NoConnection(_))), "{found:?}");
    assert_eq!(server.questions(), [""; 0]);
}

#[test]
fn without_a_server_there_is_no_answer() {
    let mut server = Server::new(Vec::new());
    let closed = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    server.address = closed.local_addr().unwrap();
    drop(closed);
    let found = newest(&server.web());
    assert!(
        matches!(found, Err(Trouble::NoConnection(_) | Trouble::TooSlow)),
        "{found:?}"
    );
}

/// Asks nobody.
#[test]
fn the_real_one_has_the_real_limits() {
    let web = Web::new();
    let config = web.agent.config();
    assert!(config.https_only());
    assert!(config.proxy().is_none());
    assert_eq!(config.max_redirects(), 4);
    assert_eq!(config.timeout_per_read(), Some(Duration::from_secs(30)));
    let roots = config.tls_config().root_certs();
    assert!(matches!(roots, RootCerts::PlatformVerifier));
    assert!(!config.tls_config().disable_verification());
}
