//! The live proxy over loopback with a dummy server.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use brmble_testkit::network::Network;
use brmble_testkit::proxy::{Config, Proxy};
use brmble_testkit::trace::{FORMAT, NewSource, Period, Trace, VERSION};
use serde_json::Value;

const LOCAL: (Ipv4Addr, u16) = (Ipv4Addr::LOCALHOST, 0);

/// These tests depend on time, and some keep the CPU busy. So they run one after the other.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    // A test that failed is no reason for the others to fail.
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn socket() -> UdpSocket {
    let socket = UdpSocket::bind(LOCAL).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    socket
}

fn network(duration_ms: u64, conditions: Period) -> Network {
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "test".into(),
        description: String::new(),
        seed: 3,
        slot_ms: 20,
        duration_ms,
        keep_order: true,
        periods: vec![Period {
            duration_ms,
            ..conditions
        }],
    };
    Network::new(&trace, 0).unwrap()
}

/// A proxy in front of `server` that impairs only what clients send.
fn proxy(server: &UdpSocket, up: Option<Network>) -> Proxy {
    let server = server.local_addr().unwrap();
    Proxy::start(Config {
        up,
        ..Config::local(server)
    })
    .unwrap()
}

type Packets = Vec<(Vec<u8>, SocketAddr)>;

/// Everything that arrives until it has been quiet for half a second.
///
/// Before `complete` is true for the number so far, quiet means nothing: on a busy machine the
/// thread that sends or forwards can stand still for seconds. But it ends after ten.
fn received_until(socket: &UdpSocket, complete: impl Fn(usize) -> bool) -> Packets {
    let began = Instant::now();
    let mut buffer = [0; 2048];
    let mut packets = Vec::new();
    loop {
        // Asked before reading, so that everything it knows of can still be read.
        let last = complete(packets.len()) || began.elapsed() > Duration::from_secs(10);
        match socket.recv_from(&mut buffer) {
            Ok((n, from)) => packets.push((buffer[..n].to_vec(), from)),
            Err(_) if last => return packets,
            Err(_) => {}
        }
    }
}

/// The same for a number of packets that must arrive.
fn received(socket: &UdpSocket, count: usize) -> Packets {
    received_until(socket, |arrived| arrived >= count)
}

/// Reads while `action` sends. A socket that nobody reads overflows after some 240 packets on Linux.
fn received_during(
    socket: &UdpSocket,
    complete: impl Fn(usize) -> bool + Send,
    action: impl FnOnce(),
) -> Packets {
    thread::scope(|scope| {
        let reader = scope.spawn(|| received_until(socket, complete));
        action();
        reader.join().unwrap()
    })
}

fn http(proxy: &Proxy, request: &str) -> (u16, String) {
    let mut stream = TcpStream::connect(proxy.control).unwrap();
    write!(
        stream,
        "{request} HTTP/1.1\r\nHost: test\r\nContent-Length: 0\r\n\r\n"
    )
    .unwrap();
    let mut answer = String::new();
    stream.read_to_string(&mut answer).unwrap();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap();
    (
        head.split(' ').nth(1).unwrap().parse().unwrap(),
        body.to_string(),
    )
}

/// Returns when the trace runs. Uses a longer lead than the shortest, for busy test machines.
fn start(proxy: &Proxy) {
    let (status, answer) = http(proxy, "POST /start?in_ms=100");
    assert_eq!(status, 200, "{answer}");
    let answer: Value = serde_json::from_str(&answer).unwrap();
    assert!(answer["uncertainty_ms"].as_f64().unwrap() < 5.0, "{answer}");
    thread::sleep(Duration::from_millis(105));
}

/// Waits for something that must happen, but not forever.
fn wait_until(mut happened: impl FnMut() -> bool) {
    let began = Instant::now();
    while !happened() {
        assert!(
            began.elapsed() < Duration::from_secs(10),
            "it did not happen"
        );
    }
}

fn stats(proxy: &Proxy) -> Value {
    let stats = serde_json::from_str(&http(proxy, "GET /stats").1).unwrap();
    // Both ways to ask have the same fields.
    let fields = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
    assert_eq!(fields(&stats), fields(&proxy.stats()));
    stats
}

fn problems(stats: &Value) -> String {
    stats["problems"].to_string()
}

/// Sends a numbered packet every `every_ms`, `count` times. Returns how late the latest one left.
fn talk(client: &UdpSocket, to: SocketAddr, every_ms: u64, count: u32) -> Duration {
    let began = Instant::now();
    let mut latest = Duration::ZERO;
    for n in 0..count {
        let due = Duration::from_millis(every_ms) * n;
        thread::sleep(due.saturating_sub(began.elapsed()));
        latest = latest.max(began.elapsed().saturating_sub(due));
        client.send_to(&n.to_le_bytes(), to).unwrap();
    }
    latest
}

fn number(packet: &[u8]) -> u32 {
    u32::from_le_bytes(packet.try_into().unwrap())
}

#[test]
fn tcp_and_udp_pass_through_the_same_port() {
    let _alone = alone();
    // Not every free UDP port is free for TCP.
    let (server, listener) = (0..1000)
        .find_map(|_| {
            let server = socket();
            let listener = TcpListener::bind(server.local_addr().unwrap()).ok()?;
            Some((server, listener))
        })
        .unwrap();
    let proxy = proxy(&server, None);

    thread::spawn(move || {
        // Answers only after the client has finished sending, so half-closing must work.
        let (mut stream, _) = listener.accept().unwrap();
        let mut all = Vec::new();
        stream.read_to_end(&mut all).unwrap();
        all.reverse();
        stream.write_all(&all).unwrap();
    });
    let sent: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
    let mut stream = TcpStream::connect(proxy.listen).unwrap();
    stream.write_all(&sent).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).unwrap();
    answer.reverse();
    assert!(answer == sent);

    let client = socket();
    client.send_to(b"ping", proxy.listen).unwrap();
    let mut buffer = [0; 100];
    let (length, from) = server.recv_from(&mut buffer).unwrap();
    assert_eq!(&buffer[..length], b"ping");
    server.send_to(b"pong", from).unwrap();
    let (length, from) = client.recv_from(&mut buffer).unwrap();
    assert_eq!((&buffer[..length], from), (&b"pong"[..], proxy.listen));

    let tcp = &stats(&proxy)["tcp"];
    assert_eq!(
        (&tcp["bytes_up"], &tcp["bytes_down"]),
        (&300_000.into(), &300_000.into())
    );
}

#[test]
fn a_tcp_connection_closes_when_the_server_is_away() {
    let _alone = alone();
    // Only the UDP port of this server is taken. On its own address, because TCP can give the same
    // number to the control interface of the proxy. The proxy would then reach that one.
    let server = UdpSocket::bind((Ipv4Addr::new(127, 0, 0, 2), 0)).unwrap();
    let proxy = proxy(&server, None);
    let mut stream = TcpStream::connect(proxy.listen).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    // Closed or reset, but not left waiting.
    let result = stream.read(&mut [0; 10]);
    assert!(
        !matches!(&result, Err(e) if e.kind() == std::io::ErrorKind::TimedOut),
        "{result:?}"
    );
    assert!(!matches!(&result, Ok(n) if *n > 0));
    assert_eq!(stats(&proxy)["tcp"]["failed"], 1);
}

#[test]
fn each_client_has_its_own_port_and_gets_its_own_answers() {
    let _alone = alone();
    let server = socket();
    let proxy = proxy(&server, None);
    let clients = [socket(), socket(), socket()];
    for round in 0..5 {
        for (n, client) in clients.iter().enumerate() {
            client.send_to(&[n as u8, round], proxy.listen).unwrap();
        }
    }
    let mut ports: BTreeMap<u8, BTreeSet<SocketAddr>> = BTreeMap::new();
    for (packet, from) in received(&server, 15) {
        ports.entry(packet[0]).or_default().insert(from);
        server.send_to(&packet, from).unwrap();
    }
    let all: BTreeSet<_> = ports.values().flatten().collect();
    assert_eq!((ports.len(), all.len()), (3, 3), "{ports:?}");
    for (n, client) in clients.iter().enumerate() {
        let answers: Vec<_> = received(client, 5)
            .into_iter()
            .map(|(packet, _)| packet)
            .collect();
        let expected: Vec<_> = (0..5).map(|round| vec![n as u8, round]).collect();
        assert_eq!(answers, expected);
    }
}

#[test]
fn impairment_begins_at_the_start_signal_and_stops_after_the_trace() {
    let _alone = alone();
    let server = socket();
    let all_lost = network(
        2000,
        Period {
            loss: 1.0,
            ..Period::default()
        },
    );
    let proxy = proxy(&server, Some(all_lost));
    let client = socket();

    talk(&client, proxy.listen, 1, 10);
    assert_eq!(received(&server, 10).len(), 10);
    let before = stats(&proxy);
    assert_eq!(
        (&before["phase"], &before["time_ms"]),
        (&"waiting".into(), &Value::Null)
    );
    assert_eq!(http(&proxy, "GET /packets").0, 409);

    start(&proxy);
    talk(&client, proxy.listen, 1, 10);
    assert_eq!(stats(&proxy)["phase"], "running");
    assert_eq!(received(&server, 0).len(), 0);
    wait_until(|| proxy.stats()["phase"] == "ended");
    talk(&client, proxy.listen, 1, 10);
    assert_eq!(received(&server, 10).len(), 10);

    let after = stats(&proxy);
    assert_eq!(after["phase"], "ended");
    assert!(problems(&after).contains("the trace ended"), "{after}");
    let up = &after["clients"][0]["up"];
    for (field, expected) in [
        ("before_start", 10),
        ("received", 10),
        ("lost", 10),
        ("forwarded", 0),
        ("after_end", 10),
    ] {
        assert_eq!(up[field], expected, "{field}: {up}");
    }
    assert!(up["first_ms"].as_f64().unwrap() >= 0.0);
    assert!(up["last_ms"].as_f64().unwrap() < 2000.0);
}

/// Packets keep arriving while the start signal is given. None may be judged by the rules from
/// before the start and then be listed with a time after it.
#[test]
fn no_packet_is_judged_before_the_start_it_belongs_to() {
    let _alone = alone();
    let (mut before, mut after) = (0, 0);
    for _ in 0..20 {
        let server = socket();
        let all_lost = network(
            60_000,
            Period {
                loss: 1.0,
                ..Period::default()
            },
        );
        let proxy = proxy(&server, Some(all_lost));
        let client = socket();
        let status = thread::scope(|scope| {
            scope.spawn(|| {
                let began = Instant::now();
                while began.elapsed() < Duration::from_millis(80) {
                    client.send_to(b"x", proxy.listen).unwrap();
                }
            });
            thread::sleep(Duration::from_millis(10));
            http(&proxy, "POST /start").0
        });
        // On a busy machine the signal can come too late. Then the proxy must say so.
        if status == 503 {
            assert!(problems(&stats(&proxy)).contains("start signal came too late"));
            continue;
        }
        assert_eq!(status, 200);
        let (_, csv) = http(&proxy, "GET /packets");
        for line in csv.lines().skip(1) {
            let running = !line.starts_with('-');
            assert_eq!(line.contains(",lost,"), running, "{line}");
            *if running { &mut after } else { &mut before } += 1;
        }
    }
    assert!(before > 0 && after > 0, "{before} before, {after} after");
}

/// Two clients with other packet lengths, one of them also sending pings: every packet gets
/// exactly what the pure logic says for its time, and both clients miss the same moments.
#[test]
fn live_packets_get_the_decision_for_their_time() {
    let _alone = alone();
    let server = socket();
    let rough = network(
        60_000,
        Period {
            loss: 0.3,
            delay_ms: 10.0,
            jitter_ms: 5.0,
            reorder: 0.1,
            reorder_min_ms: 20.0,
            reorder_max_ms: 60.0,
            duplicate: 0.2,
            ..Period::default()
        },
    );
    let proxy = proxy(&server, Some(rough.clone()));
    let to = proxy.listen;
    let (short, long) = (socket(), socket());
    let [short_port, long_port] = [&short, &long].map(|s| s.local_addr().unwrap());
    let pings = short.try_clone().unwrap();
    start(&proxy);
    let handled = |_| proxy.packets().lines().count() == 1 + 350;
    let arrived = received_during(&server, handled, || {
        thread::scope(|scope| {
            scope.spawn(|| talk(&short, to, 10, 200));
            scope.spawn(|| talk(&long, to, 20, 100));
            scope.spawn(|| talk(&pings, to, 37, 50));
        });
    })
    .len();

    let stats = stats(&proxy);
    let id_of = |address: SocketAddr| {
        let clients = stats["clients"].as_array().unwrap();
        let client = clients
            .iter()
            .find(|c| c["address"] == address.to_string())
            .unwrap();
        client["id"].to_string()
    };
    let (short_id, long_id) = (id_of(short_port), id_of(long_port));
    let (_, csv) = http(&proxy, "GET /packets");
    let mut copies = 0;
    let mut lost: BTreeMap<(String, bool), BTreeSet<i64>> = BTreeMap::new();
    for line in csv.lines().skip(1) {
        let fields: Vec<&str> = line.split(',').collect();
        let [time, direction, client, _, fate, reordered, sent, delay, _] = fields[..] else {
            panic!("{line}");
        };
        assert_eq!(direction, "up");
        let time_us = (time.parse::<f64>().unwrap() * 1000.0).round() as i64;
        let expected = rough.decide(time_us);
        let (expected_fate, expected_copies) = match (expected.lost, expected.duplicated) {
            (true, _) => ("lost", 0),
            (false, true) => ("sent", 2),
            (false, false) => ("sent", 1),
        };
        assert_eq!(fate, expected_fate, "{line}");
        assert_eq!(sent.parse(), Ok(expected_copies), "{line}");
        assert_eq!(reordered == "1", expected.reordered, "{line}");
        assert_eq!(
            (delay.parse::<f64>().unwrap() * 1000.0).round() as i64,
            expected.delay_us
        );
        copies += expected_copies;
        let slots = lost.entry((client.to_string(), expected.lost)).or_default();
        slots.insert(time_us / 20_000);
    }
    assert_eq!(csv.lines().count(), 1 + 350);
    assert_eq!(copies, arrived);
    for client in stats["clients"].as_array().unwrap() {
        let up = &client["up"];
        assert_eq!(
            (&up["dropped"], &up["missing_copies"]),
            (&0.into(), &0.into()),
            "{up}"
        );
    }
    // A sleep that takes too long can put a packet in the next slot, so compare the slots that
    // both clients used.
    let slots = |id: &str, was_lost| lost[&(id.to_string(), was_lost)].clone();
    assert!(slots(&short_id, true).is_disjoint(&slots(&long_id, false)));
    assert!(slots(&long_id, true).is_disjoint(&slots(&short_id, false)));
    assert!(
        slots(&short_id, true)
            .intersection(&slots(&long_id, true))
            .count()
            > 5
    );
}

#[test]
fn delayed_packets_keep_their_order_and_are_never_early() {
    let _alone = alone();
    let server = socket();
    let wifi = network(
        60_000,
        Period {
            delay_ms: 20.0,
            jitter_ms: 20.0,
            ..Period::default()
        },
    );
    let proxy = proxy(&server, Some(wifi));
    let client = socket();
    start(&proxy);
    let arrived = received_during(
        &server,
        |arrived| arrived >= 300,
        || {
            talk(&client, proxy.listen, 3, 300);
        },
    );
    let numbers: Vec<u32> = arrived.iter().map(|(p, _)| number(p)).collect();
    assert_eq!(numbers, (0..300).collect::<Vec<_>>());

    let (_, csv) = http(&proxy, "GET /packets");
    let mut late: Vec<f64> = csv
        .lines()
        .skip(1)
        .map(|l| l.rsplit(',').next().unwrap().parse().unwrap())
        .collect();
    late.sort_by(f64::total_cmp);
    assert!(late[0] >= 0.0, "{} ms early", -late[0]);
    // Generous, because test machines are shared. The README has real measurements.
    assert!(late[150] < 5.0, "typically {} ms late", late[150]);
}

#[test]
fn held_packets_are_overtaken_and_the_rest_keeps_its_order() {
    let _alone = alone();
    let server = socket();
    let shuffled = network(
        60_000,
        Period {
            reorder: 0.2,
            reorder_min_ms: 25.0,
            reorder_max_ms: 45.0,
            ..Period::default()
        },
    );
    // When the machine stands still, everything after it is sent at once. If that is most of the
    // test, no packet has to be held or overtaken, so then it is done again.
    let overtaken = (0..5).any(|_| {
        let (overtaken, latest) = held_packets(&server, &shuffled);
        assert!(overtaken || latest > Duration::from_millis(200));
        overtaken
    });
    assert!(overtaken, "this machine is too slow for the test");
}

/// Returns whether a packet was overtaken, and how late the latest one was sent.
fn held_packets(server: &UdpSocket, shuffled: &Network) -> (bool, Duration) {
    let proxy = proxy(server, Some(shuffled.clone()));
    let client = socket();
    start(&proxy);
    let mut latest = Duration::ZERO;
    let all = |arrived| arrived >= 300;
    let arrived = received_during(server, all, || latest = talk(&client, proxy.listen, 5, 300));
    let numbers: Vec<u32> = arrived.iter().map(|(p, _)| number(p)).collect();
    assert_eq!(numbers.iter().collect::<BTreeSet<_>>().len(), 300);

    let (_, csv) = http(&proxy, "GET /packets");
    let held: BTreeSet<u32> = (0..)
        .zip(csv.lines().skip(1))
        .filter(|(_, line)| line.split(',').nth(5) == Some("1"))
        .map(|(n, _)| n)
        .collect();
    let overtaken = !numbers.is_sorted();
    let others: Vec<u32> = numbers.into_iter().filter(|n| !held.contains(n)).collect();
    assert!(others.is_sorted());
    (overtaken, latest)
}

#[test]
fn directions_are_impaired_separately() {
    let _alone = alone();
    let server = socket();
    let config = Config {
        down: Some(network(
            60_000,
            Period {
                loss: 1.0,
                ..Period::default()
            },
        )),
        ..Config::local(server.local_addr().unwrap())
    };
    let proxy = Proxy::start(config).unwrap();
    let client = socket();
    start(&proxy);
    talk(&client, proxy.listen, 1, 10);
    let arrived = received(&server, 10);
    assert_eq!(arrived.len(), 10);
    for (packet, from) in arrived {
        server.send_to(&packet, from).unwrap();
    }
    assert_eq!(received(&client, 0).len(), 0);
    let stats = stats(&proxy);
    let client = &stats["clients"][0];
    assert_eq!(
        (&client["up"]["forwarded"], &client["down"]["lost"]),
        (&10.into(), &10.into())
    );
    assert_eq!(
        (&stats["up"], &stats["down"]["trace"]),
        (&Value::Null, &"test".into())
    );
}

#[test]
fn forwarding_survives_a_server_and_a_client_that_go_away() {
    let _alone = alone();
    // An address of their own, so no other test takes the ports that become free.
    let server = UdpSocket::bind("127.0.0.2:0").unwrap();
    let leaving = UdpSocket::bind("127.0.0.3:0").unwrap();
    let address = server.local_addr().unwrap();
    let proxy = proxy(&server, None);
    let staying = socket();
    leaving.send_to(b"a", proxy.listen).unwrap();
    let (_, leaving_at) = server.recv_from(&mut [0; 10]).unwrap();
    drop(leaving);
    server.send_to(b"b", leaving_at).unwrap();
    thread::sleep(Duration::from_millis(200));
    start(&proxy);
    let gone = |stats: &Value| {
        let count = |field: &str| stats[field].as_u64().unwrap();
        (count("client_gone"), count("server_gone"))
    };
    // What happens before the start does not matter.
    assert_eq!(gone(&stats(&proxy)), (0, 0));
    // These come back as errors on the socket that all clients share.
    for _ in 0..5 {
        server.send_to(b"b", leaving_at).unwrap();
        thread::sleep(Duration::from_millis(5));
    }
    thread::sleep(Duration::from_millis(100));
    let without_client = stats(&proxy);
    let (clients, servers) = gone(&without_client);
    assert!(
        (1..=5).contains(&clients) && servers == 0,
        "{without_client}"
    );
    assert!(problems(&without_client).contains("a client was gone"));
    drop(server);
    talk(&staying, proxy.listen, 5, 5);
    thread::sleep(Duration::from_millis(50));
    let server = UdpSocket::bind(address).unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    thread::sleep(Duration::from_millis(50));
    talk(&staying, proxy.listen, 5, 5);
    assert_eq!(received(&server, 5).len(), 5);
    let stats = stats(&proxy);
    let (clients_after, servers) = gone(&stats);
    assert!(
        clients_after >= clients && (1..=5).contains(&servers),
        "{clients} then {clients_after} clients, {servers} servers: {stats}"
    );
    assert!(problems(&stats).contains("the server was gone"));
    assert_eq!(stats["receive_errors"], 0);
}

#[test]
fn clients_and_waiting_packets_are_limited() {
    let _alone = alone();
    let server = socket();
    let slow = network(
        60_000,
        Period {
            delay_ms: 5000.0,
            ..Period::default()
        },
    );
    let proxy = proxy(&server, Some(slow));
    start(&proxy);
    let first = socket();
    // No faster than the proxy takes them in, or the socket overflows before the queue does.
    let up = || proxy.stats()["clients"][0]["up"].clone();
    for sent in 1..=17_000 {
        first.send_to(b"x", proxy.listen).unwrap();
        if sent % 100 == 0 {
            wait_until(|| up()["received"].as_u64() == Some(sent));
        }
    }
    let full = up();
    assert_eq!(
        (&full["waiting"], &full["dropped"]),
        (&16_384.into(), &616.into())
    );

    let others: Vec<UdpSocket> = (0..259).map(|_| socket()).collect();
    for client in &others {
        client.send_to(b"x", proxy.listen).unwrap();
        thread::sleep(Duration::from_millis(1));
    }
    thread::sleep(Duration::from_millis(100));
    let stats = stats(&proxy);
    assert_eq!(stats["clients"].as_array().unwrap().len(), 256);
    assert_eq!(stats["refused_packets"], 4);
    assert!(problems(&stats).contains("too many clients"));
    assert!(problems(&stats).contains("client 1 up: the proxy dropped packets"));
}

/// Once nothing waits, every packet that arrived has an outcome in the same report.
#[test]
fn nothing_waiting_means_everything_is_counted() {
    let _alone = alone();
    let server = socket();
    let delay = Period {
        delay_ms: 1.0,
        ..Period::default()
    };
    let proxy = proxy(&server, Some(network(60_000, delay)));
    let client = socket();
    start(&proxy);
    for sent in 1..=1000 {
        client.send_to(b"x", proxy.listen).unwrap();
        wait_until(|| {
            let stats = proxy.stats();
            let up = &stats["clients"][0]["up"];
            let done = up["received"] == sent && up["waiting"] == 0;
            assert!(!done || up["forwarded"] == sent, "{stats}");
            done
        });
    }
}

#[test]
fn the_control_interface_refuses_mistakes() {
    let _alone = alone();
    let server = socket();
    let proxy = proxy(&server, None);
    for (request, status) in [
        ("GET /start", 405),
        ("POST /stats", 405),
        ("GET /", 404),
        ("POST /start?in_ms=soon", 400),
        ("POST /start?in_ms=-5", 400),
        ("POST /start?in_ms=19", 400),
        ("POST /start?delay=5", 400),
        ("POST /start?in_ms=60000", 200),
        ("POST /start", 409),
    ] {
        assert_eq!(http(&proxy, request).0, status, "{request}");
    }
    let stats = stats(&proxy);
    assert_eq!(stats["phase"], "waiting");
    assert!((-60_000.0..-50_000.0).contains(&stats["time_ms"].as_f64().unwrap()));

    let mut junk = TcpStream::connect(proxy.control).unwrap();
    junk.write_all(&[b'x'; 9000]).unwrap();
    let mut answer = String::new();
    let _ = junk.read_to_string(&mut answer);
    assert!(answer.is_empty() || answer.starts_with("HTTP/1.1 400"));
    assert_eq!(http(&proxy, "GET /stats").0, 200);

    let public = Config {
        control: "0.0.0.0:0".parse().unwrap(),
        ..Config::local(proxy.listen)
    };
    assert!(
        Proxy::start(public)
            .err()
            .unwrap()
            .to_string()
            .contains("loopback")
    );
}

/// The addresses that the server saw, of each client.
fn sources(proxy: &Proxy) -> Vec<Vec<SocketAddr>> {
    let address = |value: &serde_json::Value| value.as_str().unwrap().parse().unwrap();
    let stats = stats(proxy);
    let clients = stats["clients"].as_array().unwrap().iter();
    clients
        .map(|client| {
            let sources = client["sources"].as_array().unwrap();
            sources.iter().map(address).collect()
        })
        .collect()
}

fn connection_trace(periods: Vec<Period>) -> Network {
    let trace = Trace {
        format: FORMAT.into(),
        version: VERSION,
        name: "connection".into(),
        description: String::new(),
        seed: 1,
        slot_ms: 20,
        duration_ms: 60_000,
        keep_order: true,
        periods,
    };
    Network::new(&trace, 0).unwrap()
}

#[test]
fn udp_can_be_blocked_from_the_first_packet() {
    let _alone = alone();
    let server = socket();
    let blocked = Period {
        duration_ms: 1000,
        loss: 1.0,
        before_start: true,
        ..Period::default()
    };
    let proxy = proxy(&server, Some(connection_trace(vec![blocked])));
    let client = socket();
    talk(&client, proxy.listen, 5, 10);
    assert_eq!(received(&server, 0).len(), 0);
    let start = proxy.begin(Duration::from_millis(100)).unwrap();
    talk(&client, proxy.listen, 5, 10);
    thread::sleep((start + Duration::from_millis(1050)).duration_since(Instant::now()));
    talk(&client, proxy.listen, 5, 10);
    assert_eq!(received(&server, 10).len(), 10);
}

/// The server sees another port. What it sends to the old one is lost, and it does not hear that.
#[test]
fn a_new_port_replaces_the_old_one_at_its_time() {
    let _alone = alone();
    let server = socket();
    let change = Period {
        start_ms: 200,
        duration_ms: 20,
        new_source: Some(NewSource::Port),
        ..Period::default()
    };
    let proxy = proxy(&server, Some(connection_trace(vec![change])));
    let clients = [socket(), socket()];
    let start = proxy.begin(Duration::from_millis(100)).unwrap();
    let all = |arrived| arrived >= 160;
    let sent = received_during(&server, all, || {
        thread::scope(|scope| {
            for client in &clients {
                scope.spawn(|| talk(client, proxy.listen, 5, 80));
            }
        });
    });
    assert_eq!(sent.len(), 160, "no packet is lost on the way up");
    let ports: BTreeSet<SocketAddr> = sent.iter().map(|(_, from)| *from).collect();
    assert_eq!(ports.len(), 4);
    assert!(start.elapsed() > Duration::from_millis(220));

    for sources in sources(&proxy) {
        let [old, new] = sources[..] else {
            panic!("{sources:?}");
        };
        server.send_to(b"old", old).unwrap();
        server.send_to(b"new", new).unwrap();
    }
    let heard: Vec<_> = clients.iter().flat_map(|c| received(c, 1)).collect();
    assert_eq!(heard.len(), 2);
    assert!(heard.iter().all(|(packet, _)| packet == b"new"));
    let (_, csv) = http(&proxy, "GET /packets");
    assert_eq!(csv.matches(",lost,").count(), 2);
    assert_eq!(csv, proxy.packets());
    assert_eq!(stats(&proxy)["server_gone"], 0);
}

/// Outside loopback the system chooses the address when a packet leaves, so the socket does not know
/// it.
#[test]
fn sources_are_real_addresses_outside_loopback() {
    let _alone = alone();
    let any = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Asks for the way to a documentation address. Nothing is sent.
    let Ok(()) = any.connect("192.0.2.1:9") else {
        return println!("skipped: this machine has no network");
    };
    let server = UdpSocket::bind((any.local_addr().unwrap().ip(), 0)).unwrap();
    server
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let proxy = proxy(&server, None);
    talk(&socket(), proxy.listen, 5, 1);
    let [(_, from)] = received(&server, 1)[..] else {
        panic!("one packet");
    };
    assert_eq!(sources(&proxy), [[from]]);
}

/// TCP waits during the outage. After it the server sees another address: the old connection is
/// broken as soon as the client uses it, and the server does not notice.
#[test]
fn an_outage_and_a_new_address_break_tcp_for_the_client_only() {
    let _alone = alone();
    let listener = TcpListener::bind(LOCAL).unwrap();
    let outage = Period {
        start_ms: 200,
        duration_ms: 400,
        loss: 1.0,
        tcp_stalled: true,
        ..Period::default()
    };
    let moved = Period {
        start_ms: 600,
        duration_ms: 20,
        new_source: Some(NewSource::Address),
        ..Period::default()
    };
    let proxy = Proxy::start(Config {
        up: Some(connection_trace(vec![outage, moved])),
        ..Config::local(listener.local_addr().unwrap())
    })
    .unwrap();
    let connect = || {
        let client = TcpStream::connect(proxy.listen).unwrap();
        let (server, from) = listener.accept().unwrap();
        for side in [&client, &server] {
            side.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        }
        (client, server, from.ip().to_string())
    };
    let mut buffer = [0; 10];
    let (mut client, mut server, from) = connect();
    let (mut quiet, mut quiet_server, _) = connect();
    assert_eq!(from, "127.0.0.1");
    let start = proxy.begin(Duration::from_millis(100)).unwrap();
    let at = |ms| (start + Duration::from_millis(ms)).saturating_duration_since(Instant::now());
    client.write_all(b"a").unwrap();
    assert_eq!(server.read(&mut buffer).unwrap(), 1);

    thread::sleep(at(250));
    client.write_all(b"b").unwrap();
    quiet_server.write_all(b"c").unwrap();
    let error = client.read(&mut buffer).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::ConnectionReset);
    assert!(start.elapsed() >= Duration::from_millis(600));

    let short = Some(Duration::from_millis(300));
    quiet.set_read_timeout(short).unwrap();
    server.set_read_timeout(short).unwrap();
    let waits = |result: std::io::Result<usize>| {
        use std::io::ErrorKind::{TimedOut, WouldBlock};
        matches!(result, Err(e) if matches!(e.kind(), TimedOut | WouldBlock))
    };
    assert!(waits(quiet.read(&mut buffer)), "it does not know yet");
    assert!(waits(server.read(&mut buffer)), "the server never hears it");

    let (mut client, mut server, from) = connect();
    assert_eq!(from, "127.0.0.2");
    client.write_all(b"d").unwrap();
    assert_eq!(server.read(&mut buffer).unwrap(), 1);
    assert_eq!(stats(&proxy)["tcp"]["moved"], 1);
}

/// The connection has no direction, so either trace can change it, but not in two ways.
#[test]
fn the_two_traces_agree_about_the_connection() {
    let at = |start_ms| {
        connection_trace(vec![Period {
            start_ms,
            duration_ms: 20,
            new_source: Some(NewSource::Port),
            ..Period::default()
        }])
    };
    let still = connection_trace(vec![]);
    for (up, down, works) in [
        (Some(at(40)), Some(at(40)), true),
        (Some(still.clone()), Some(at(40)), true),
        (None, Some(at(40)), true),
        (Some(at(40)), Some(still), true),
        (Some(at(40)), Some(at(60)), false),
    ] {
        let _alone = alone();
        let server = socket();
        let config = Config {
            up,
            down,
            ..Config::local(server.local_addr().unwrap())
        };
        let Ok(proxy) = Proxy::start(config) else {
            assert!(!works);
            continue;
        };
        assert!(works);
        let client = socket();
        talk(&client, proxy.listen, 5, 1);
        assert_eq!(received(&server, 1).len(), 1);
        proxy.begin(Duration::from_millis(20)).unwrap();
        thread::sleep(Duration::from_millis(100));
        talk(&client, proxy.listen, 5, 1);
        assert_eq!(received(&server, 1).len(), 1);
        assert_eq!(sources(&proxy)[0].len(), 2);
    }
}

#[test]
fn a_new_address_needs_a_server_on_loopback() {
    let moved = Period {
        duration_ms: 20,
        new_source: Some(NewSource::Address),
        ..Period::default()
    };
    for (server, works) in [
        ("192.0.2.1:64738", false),
        ("[::1]:64738", false),
        ("127.255.255.255:64738", false),
        ("127.0.0.1:64738", true),
    ] {
        let config = Config {
            down: Some(connection_trace(vec![moved])),
            ..Config::local(server.parse().unwrap())
        };
        assert_eq!(Proxy::start(config).is_ok(), works, "{server}");
    }
}
