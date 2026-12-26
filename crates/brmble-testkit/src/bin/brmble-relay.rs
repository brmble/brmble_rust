//! A router between a client and its server that does what it is told, see `brmble_testkit::relay`.
//!
//! usage: `brmble-relay HOST:PORT`. Prints its own address and then reads commands from standard
//! input, one on each line: `cut` breaks the TCP connections, `new-udp-ports` changes the UDP ports
//! that the server sees. It ends with its input.

use std::error::Error;
use std::net::ToSocketAddrs;

use brmble_testkit::relay::Relay;

fn main() -> Result<(), Box<dyn Error>> {
    let server = std::env::args()
        .nth(1)
        .ok_or("usage: brmble-relay HOST:PORT")?;
    let server = server.to_socket_addrs()?.next().ok_or("no address")?;
    let relay = Relay::start(server)?;
    println!("{}", relay.address());
    for command in std::io::stdin().lines() {
        match command?.trim() {
            "cut" => relay.cut(),
            "new-udp-ports" => relay.change_udp_ports(),
            other => return Err(format!("unknown command {other:?}").into()),
        }
    }
    Ok(())
}
