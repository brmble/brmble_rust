//! The client against the official Mumble server, each test with a container of its own.
//!
//! These tests need Docker, so they run only when asked for:
//!
//! ```text
//! cargo test -p brmble-client --test real_server -- --ignored
//! ```
//!
//! | Variable | Meaning |
//! |---|---|
//! | `BRMBLE_TEST_IMAGE` | Another server than the pinned one, such as `mumblevoip/mumble-server:latest` |
//! | `BRMBLE_TEST_PREFIX` | Start of the names of the containers, `brmble-test` by default |
//! | `BRMBLE_TEST_NETWORK` | Docker network for the containers |

mod common;

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use brmble_client::*;
use brmble_testkit::relay::Relay;
use common::call::{self, Case};
use common::*;

const IMAGE: &str = "mumblevoip/mumble-server:v1.5.939";
const BANDWIDTH: u32 = 96_000;
/// For a login while somebody talks. The server refuses a packet that comes too soon after the
/// connection was made, and tells nobody: within 9.3 ms for our speech with the limit above, and
/// within 0.9 ms with this one. No login is that quick, so a refused packet is no excuse here for one
/// that is lost. Only what the server damages is still counted apart, see [`call::hold`].
const HIGH_BANDWIDTH: u32 = 1_000_000;

/// A container that is removed again.
struct Container {
    name: String,
    server: Server,
}

impl Container {
    fn start() -> Self {
        Self::start_with(BANDWIDTH)
    }

    fn start_with(bandwidth: u32) -> Self {
        for _ in 0..5 {
            match Self::start_on(free_port(), bandwidth) {
                Ok(container) => {
                    container.wait_until_ready();
                    if container.is_reached() {
                        return container;
                    }
                    println!("nothing is passed on to {}", container.server.address);
                }
                // Somebody else took it in the meantime, such as the test next to this one.
                Err(error) if is_port_conflict(&error) => println!("trying another port: {error}"),
                Err(error) => panic!("{error}"),
            }
        }
        panic!("no port that works");
    }

    /// The error is what Docker says.
    fn start_on(port: u16, bandwidth: u32) -> Result<Self, String> {
        let variable = |name: &str, default: &str| std::env::var(name).unwrap_or(default.into());
        // Nobody else knows this password. Getting in with it therefore also proves that the port
        // leads to this container; Docker Desktop has mixed them up before.
        let random: String = Identity::create()
            .unwrap()
            .hash()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let (id, password) = random.split_at(12);
        let name = format!("{}-{id}", variable("BRMBLE_TEST_PREFIX", "brmble-test"));
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let mut docker = Command::new("docker");
        docker.args(["run", "--detach", "--rm", "--name", &name]);
        if let Ok(network) = std::env::var("BRMBLE_TEST_NETWORK") {
            docker.args(["--network", &network]);
        }
        for protocol in ["tcp", "udp"] {
            docker.args(["--publish", &format!("{address}:64738/{protocol}")]);
        }
        docker
            .env("MUMBLE_CONFIG_SERVERPASSWORD", password)
            .args(["--env", "MUMBLE_CONFIG_SERVERPASSWORD"])
            .args(["--env", &format!("MUMBLE_CONFIG_BANDWIDTH={bandwidth}")])
            .arg(variable("BRMBLE_TEST_IMAGE", IMAGE));
        let output = docker.output().expect("these tests need Docker");
        let container = Self {
            name,
            server: Server {
                address,
                password: password.into(),
            },
        };
        if !output.status.success() {
            return Err(String::from_utf8_lossy(&output.stderr).into_owned());
        }
        Ok(container)
    }

    fn wait_until_ready(&self) {
        let deadline = Instant::now() + secs(60);
        while !self.log().contains("Server listening on") {
            assert!(Instant::now() < deadline, "{}", self.log());
            thread::sleep(Duration::from_millis(200));
        }
    }

    /// Docker Desktop takes connections on some ports and never passes them on, also not to the next
    /// container on that port. That says nothing about our client.
    fn is_reached(&self) -> bool {
        let line = TcpStream::connect_timeout(&self.server.address, secs(5));
        let deadline = Instant::now() + secs(5);
        while line.is_ok() && Instant::now() < deadline {
            // The server writes this before anything is sent.
            if self.log().contains("New connection: ") {
                return true;
            }
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Without the password that the server makes for its administrator.
    fn log(&self) -> String {
        let output = Command::new("docker").args(["logs", &self.name]).output();
        let output = output.expect("docker logs");
        [output.stdout, output.stderr]
            .iter()
            .flat_map(|text| text.split_inclusive(|byte| *byte == b'\n'))
            .map(String::from_utf8_lossy)
            .filter(|line| !line.contains("SuperUser"))
            .collect()
    }
}

impl Drop for Container {
    fn drop(&mut self) {
        if thread::panicking() {
            println!("log of the server:\n{}", self.log());
        }
        let _ = Command::new("docker")
            .args(["rm", "--force", &self.name])
            .output();
    }
}

/// In the words of Docker on Linux, twice, and of Docker Desktop.
fn is_port_conflict(error: &str) -> bool {
    let error = error.to_lowercase();
    [
        "port is already allocated",
        "address already in use",
        "ports are not available",
    ]
    .iter()
    .any(|conflict| error.contains(conflict))
}

/// A port that is free for TCP and UDP at this moment.
fn free_port() -> u16 {
    loop {
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = tcp.local_addr().unwrap();
        if UdpSocket::bind(address).is_ok() {
            return address.port();
        }
    }
}

#[test]
#[ignore = "needs Docker"]
fn voice_goes_both_ways_over_udp() {
    let container = Container::start();
    voice_both_ways(&container.server, Route::Udp, ["anna", "ben"]);
}

#[test]
#[ignore = "needs Docker"]
fn voice_goes_both_ways_without_udp() {
    let container = Container::start();
    let relay = Relay::start(container.server.address).unwrap();
    relay.block_udp(true);
    let server = Server {
        address: relay.address(),
        ..container.server.clone()
    };
    voice_both_ways(&server, Route::Tunnel, ["anna", "ben"]);
}

#[test]
#[ignore = "needs Docker"]
fn text_goes_both_ways() {
    common::text_goes_both_ways(&Container::start().server);
}

/// Whole calls, with the engine and imagined devices. The limit of the server includes what goes
/// around the sound: 28.8 kb/s with packets of 10 ms.
#[test]
#[ignore = "needs Docker"]
fn two_people_hear_each_other() {
    let bitrate = hear_each_other(&Container::start().server);
    assert_eq!(bitrate, BANDWIDTH - 28_800);
}

/// Only voice through the tunnel makes the server use it, not a ping that asks whether it works.
#[test]
#[ignore = "needs Docker"]
fn a_ping_over_tcp_leaves_the_voice_of_the_server_on_udp() {
    let container = Container::start();
    let mut users = ["anna", "ben"].map(|name| {
        let mut user = TestUser::start(config(&container.server, name));
        user.wait_for_voice(Route::Udp);
        user
    });
    warm_up(&mut users, Route::Udp);
    let [anna, ben] = &mut users;

    // Anna is silent, so nothing of hers brings the server back to UDP. Every answer over TCP says
    // how many of her datagrams the server got.
    let got = |anna: &TestUser| anna.client.snapshot().statistics.received_by_server.good;
    let talker = ben.talk();
    let deadline = Instant::now() + secs(30);
    let mut pings = 0;
    let mut before = got(anna);
    while pings < 4 {
        assert!(Instant::now() < deadline, "{pings} pings answered");
        assert_eq!(anna.hears("ben").route, Route::Udp, "after {pings} pings");
        let now = got(anna);
        pings += u32::from(now != before);
        before = now;
    }
    ben.stop(talker);
}

/// The real server says how much it misses, and that switches them on and off.
#[test]
#[ignore = "needs Docker"]
fn copies_go_along_while_the_server_misses_much() {
    // With less than this there is no room for the usual format, and copies only go with that one.
    copies_go_along(&Container::start_with(HIGH_BANDWIDTH).server);
}

#[test]
#[ignore = "needs Docker"]
fn reconnects_after_the_network_was_gone() {
    reconnects(&Container::start().server);
}

#[test]
#[ignore = "needs Docker"]
fn survives_a_new_port() {
    survives_a_new_udp_port(&Container::start().server);
}

#[test]
#[ignore = "needs Docker"]
fn n10_udp_blocked_from_the_first_packet() {
    call::hold(
        &Container::start().server,
        &Case::blocked_from_the_first_packet(),
    );
}

#[test]
#[ignore = "needs Docker"]
fn n10_udp_blocked_for_ten_seconds() {
    call::hold(&Container::start().server, &Case::blocked_for_ten_seconds());
}

#[test]
#[ignore = "needs Docker"]
fn n10_udp_blocked_past_the_reconnect() {
    call::hold(
        &Container::start().server,
        &Case::blocked_past_the_reconnect(),
    );
}

#[test]
#[ignore = "needs Docker"]
fn n12_new_port() {
    call::hold(&Container::start().server, &Case::new_port());
}

#[test]
#[ignore = "needs Docker"]
fn n12_new_port_without_a_pause() {
    call::hold(
        &Container::start_with(HIGH_BANDWIDTH).server,
        &Case::new_port_without_a_pause(),
    );
}

#[test]
#[ignore = "needs Docker"]
fn n12_new_address_after_an_outage() {
    call::hold(
        &Container::start_with(HIGH_BANDWIDTH).server,
        &Case::new_address_after_an_outage(),
    );
}

#[test]
#[ignore = "needs Docker"]
fn muted_user_stays_silent_after_a_reconnect() {
    stays_silent_after_a_reconnect(&Container::start().server, false);
}

#[test]
#[ignore = "needs Docker"]
fn deaf_user_stays_silent_after_a_reconnect() {
    stays_silent_after_a_reconnect(&Container::start().server, true);
}

#[test]
#[ignore = "needs Docker"]
fn wrong_password() {
    wrong_password_is_final(&Container::start().server);
}

/// Item 15, and the only way to see the real server say something right before it hangs up. Also
/// item 11: the limit of the server arrives.
#[test]
#[ignore = "needs Docker"]
fn a_login_elsewhere_ends_the_first_session() {
    let container = Container::start();
    let config = config(&container.server, "anna");
    let mut first = TestUser::start(config.clone());
    first.wait("limit", SOON, |e| *e == Event::BandwidthLimit(BANDWIDTH));
    first.wait_for_voice(Route::Udp);
    for _ in 0..4 {
        let mut second = TestUser::start(config.clone());
        assert_eq!(
            first.offline(SOON),
            (OfflineReason::LoggedInElsewhere, None, false)
        );
        second.wait_for_voice(Route::Udp);
        first = second;
    }
}
