//! The client of the line test, for somebody who only double-clicks it. See the README of `brmble-line`.

use std::error::Error;
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::{Duration, Instant};

use brmble_line::awake::Awake;
use brmble_line::client::{Client, Counts, End};
use brmble_line::code::{random, read_target};
use brmble_line::packet::SIZE;
use brmble_line::record::{Connection, head};
use socket2::SockRef;

const HELP: &str = "\
The client of the line test. Without options it asks how the computer is connected.

  line-test
      --file FILE         the file with the server and the code, line.txt beside this program if not given
      --connection KIND   cable, wifi or phone: begin at once, without a question
      --seconds N         measure for so long, 3600 at most and if not given
      --folder FOLDER     where to write the numbers, beside this program if not given";

/// Many seconds of answers.
const BUFFER: usize = 1 << 20;

struct Options {
    file: PathBuf,
    folder: PathBuf,
    connection: Option<Connection>,
    seconds: u64,
}

fn options() -> Result<Option<Options>, Box<dyn Error>> {
    use lexopt::prelude::*;

    let here = std::env::current_exe()?;
    let here = here.parent().unwrap_or(Path::new("."));
    let mut options = Options {
        file: here.join("line.txt"),
        folder: here.to_owned(),
        connection: None,
        seconds: 3600,
    };
    let mut arguments = lexopt::Parser::from_env();
    while let Some(argument) = arguments.next()? {
        match argument {
            Long("file") => options.file = arguments.value()?.into(),
            Long("folder") => options.folder = arguments.value()?.into(),
            Long("seconds") => options.seconds = arguments.value()?.parse()?,
            Long("connection") => {
                let word = arguments.value()?.string()?;
                let found = Connection::ALL.iter().find(|(_, name)| *name == word);
                let (connection, _) = found.ok_or("--connection is cable, wifi or phone")?;
                options.connection = Some(*connection);
            }
            Long("help") | Short('h') => return Ok(None),
            other => return Err(other.unexpected().into()),
        }
    }
    if !(1..=3600).contains(&options.seconds) {
        return Err("--seconds is between 1 and 3600".into());
    }
    Ok(Some(options))
}

fn main() -> ExitCode {
    let options = match options() {
        Ok(Some(options)) => options,
        Ok(None) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(error) => {
            eprintln!("line-test: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = run(&options);
    match &result {
        Ok(words) => println!("\n\n{words}"),
        Err(error) => println!("\n\n{error}"),
    }
    if options.connection.is_none() {
        println!("\nPress Enter to close this window.");
        std::io::stdin().read_line(&mut String::new()).ok();
    }
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(_) => ExitCode::FAILURE,
    }
}

fn introduction(file: &Path, seconds: u64) -> String {
    let length = match seconds {
        3600 => "1 hour".into(),
        _ => format!("{seconds} seconds"),
    };
    // 132 bytes with the headers of IP and UDP, 100 times a second, there and back.
    let megabytes = (seconds * 100 * 132 * 2).div_ceil(1_000_000);
    format!(
        "\
BRMBLE LINE TEST

This sends small packets to a test server for {length} and counts which ones
arrive. They have only numbers in them: no sound, no names, nothing from
this computer.

  Where:  a test server of the person who sent you this. Like every server
          it sees your internet address. It does not write it down.
          It only answers inside the Netherlands, so turn a VPN off.
  Time:   {length}. If the connection breaks for a while it takes longer, but it
          never measures for more than 75 minutes. You can use the computer
          as usual. This program keeps it awake until it is done. Leave the
          lid open: a closed one makes it sleep.
  Data:   about {megabytes} MB. ON A PHONE HOTSPOT THIS COMES OFF YOUR DATA PLAN.
  File:   the numbers are written to
          {}
          Nothing is sent on by itself. You decide whether to send it.
  Stop:   close this window at any time. What was measured until then is kept,
          except for the last 15 seconds, or some more on a bad connection.
",
        file.display()
    )
}

/// The only question. `None` if the input is over.
fn ask() -> Result<Option<Connection>, Box<dyn Error>> {
    println!(
        "\
How is this computer connected?
  1  network cable        2  Wi-Fi        3  hotspot of a phone

Type 1, 2 or 3 and press Enter to begin, or close this window."
    );
    loop {
        let mut line = String::new();
        if std::io::stdin().read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let number = line.trim().parse::<usize>().ok();
        let found = number.and_then(|number| Connection::ALL.get(number.checked_sub(1)?));
        if let Some((connection, _)) = found {
            return Ok(Some(*connection));
        }
        println!("Type 1, 2 or 3 and press Enter.");
    }
}

/// The name of a file that is not there yet, in a folder where one can be written. It is not there afterwards either,
/// so that nothing stays behind if nothing gets measured.
fn new_file(folder: &Path, code: u8) -> Result<PathBuf, Box<dyn Error>> {
    for n in 1..1000 {
        let name = match n {
            1 => format!("line-test-{code}.txt"),
            _ => format!("line-test-{code}-{n}.txt"),
        };
        let path = folder.join(name);
        let made = File::create_new(&path).and_then(|_| std::fs::remove_file(&path));
        match made {
            Ok(()) => return Ok(path),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => {
                let folder = folder.display();
                return Err(format!("No file can be written in {folder}: {error}").into());
            }
        }
    }
    Err("There are too many files of this test in this folder.".into())
}

/// The file with the server and the code. No error shows what is in it.
fn target(path: &Path) -> Result<brmble_line::code::Target, Box<dyn Error>> {
    let file = std::fs::read_to_string(path).map_err(|error| match error.kind() {
        ErrorKind::NotFound => "The file line.txt is missing. Unpack the whole zip into a folder \
             first, and start the program from there."
            .into(),
        _ => format!("The file line.txt cannot be read: {error}"),
    })?;
    read_target(&file).map_err(|error| format!("Something is wrong in line.txt: {error}.").into())
}

fn connect(server: &str) -> Result<UdpSocket, Box<dyn Error>> {
    let addresses = server.to_socket_addrs();
    let address = addresses
        .ok()
        .and_then(|mut all| all.find(SocketAddr::is_ipv4));
    let address = address.ok_or("The test server cannot be found. Is this computer online?")?;
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    // From here on nothing comes in from anywhere else.
    socket.connect(address)?;
    SockRef::from(&socket).set_recv_buffer_size(BUFFER).ok();
    Ok(socket)
}

/// Reads on a thread of its own, so that the moment of arrival is right.
fn listen(socket: &UdpSocket, start: Instant) -> std::io::Result<Receiver<(Duration, Vec<u8>)>> {
    let socket = socket.try_clone()?;
    let (sender, receiver) = channel();
    thread::spawn(move || {
        let mut bytes = [0; SIZE + 1];
        loop {
            match socket.recv(&mut bytes) {
                Ok(length) => {
                    if sender
                        .send((start.elapsed(), bytes[..length].to_vec()))
                        .is_err()
                    {
                        return;
                    }
                }
                // Windows says so when nobody listens at the other end, or if a packet is too long.
                Err(_) => thread::sleep(Duration::from_millis(1)),
            }
        }
    });
    Ok(receiver)
}

fn percent(count: u32, of: u32) -> f64 {
    100.0 * f64::from(count) / f64::from(of.max(1))
}

fn run(options: &Options) -> Result<String, Box<dyn Error>> {
    let target = target(&options.file)?;
    let path = new_file(&options.folder, target.code.number)?;
    println!("{}", introduction(&path, options.seconds));
    let connection = match options.connection {
        Some(connection) => Some(connection),
        None => ask()?,
    };
    let Some(connection) = connection else {
        return Err("Nothing was measured.".into());
    };
    let socket = connect(&target.server)?;

    let run = u64::from_be_bytes(random()?);
    let length = Duration::from_secs(options.seconds);
    let start = Instant::now();
    let received = listen(&socket, start)?;
    let mut client = Client::new(&target.code, run, length, start.elapsed());
    let awake = Awake::begin();
    let mut file: Option<File> = None;
    let mut shown = None;
    let end = loop {
        while let Ok((at, bytes)) = received.try_recv() {
            client.receive(at, &bytes);
        }
        while let Some(packet) = client.send(start.elapsed()) {
            // What does not leave is lost, and the server says so.
            socket.send(&packet).ok();
        }
        // Only now, so that a try without an answer leaves no file.
        if let (None, Some(clock)) = (&file, client.clock()) {
            let head = head(target.code.number, connection, clock);
            file.insert(File::create_new(&path)?)
                .write_all(head.as_bytes())?;
        }
        if let Some(file) = &mut file {
            while let Some(entry) = client.entry() {
                writeln!(file, "{entry}")?;
            }
        }
        if let Some(end) = client.end() {
            break end;
        }
        let now = start.elapsed();
        if shown != Some(now.as_secs()) {
            shown = Some(now.as_secs());
            show(&client);
        }
        thread::sleep(client.wakes(now).saturating_sub(start.elapsed()));
    };
    drop(awake);

    let counts = client.counts();
    let words = match end {
        End::Whole => "it is complete",
        End::NoAnswer => {
            return Err(
                "The test server does not answer. It may not be running now, and it only answers \
                 inside the Netherlands: is a VPN on? Tell the person who sent you this."
                    .into(),
            );
        }
        End::No => {
            return Err(
                "The server has no room now, or stops too soon for a whole hour. Ask the person \
                 who sent you this for another moment."
                    .into(),
            );
        }
        End::Gone => "there was no connection for five minutes",
        End::ServerStopped => "the time at the server is over, as planned",
    };
    let summary = summary(&counts);
    if let Some(file) = &mut file {
        writeln!(file, "end: {words}; {}", summary.join("; "))?;
    }
    Ok(format!(
        "Done: {words}.\n  {}\n\nThe numbers are in\n  {}\nPlease send that file to the person \
         who sent you this. Thank you!",
        summary.join("\n  "),
        path.display()
    ))
}

/// What was lost, of what counts. The rest is apart from it.
fn summary(counts: &Counts) -> [String; 4] {
    let arrived = counts.counted - counts.lost_there;
    [
        format!("{} packets sent", counts.sent),
        format!(
            "lost on the way there: {} of {} ({:.2}%)",
            counts.lost_there,
            counts.counted,
            percent(counts.lost_there, counts.counted)
        ),
        format!(
            "lost on the way back: {} of {arrived} ({:.2}%)",
            counts.lost_back,
            percent(counts.lost_back, arrived)
        ),
        format!(
            "left out: {} seconds that do not count, the file says why",
            counts.left_out
        ),
    ]
}

fn show(client: &Client) {
    let counts = client.counts();
    let line = if !client.is_connected() {
        "No connection with the test server, trying ...".into()
    } else if client.left().is_zero() {
        "Almost done, this takes up to 20 seconds ...".into()
    } else {
        format!(
            "{} min left. Lost on the way there {:.2}%, back {:.2}%",
            client.left().as_secs().div_ceil(60),
            percent(counts.lost_there, counts.counted),
            percent(counts.lost_back, counts.counted - counts.lost_there),
        )
    };
    print!("\r{line:<72}");
    std::io::stdout().flush().ok();
}
