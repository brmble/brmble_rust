//! The chat of a small Brmble server on real sockets, for tests: the token, Matrix, and the WebSocket.
//!
//! It knows the certificate of each user, keeps rooms in memory and answers like the recorded answers in
//! `crates/brmble-chat/tests`. On demand it is slow, silent, broken or hostile. `brmble-chat` tests the rules with
//! random steps; this one is there for everything around them.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::{Context, Poll};
use std::time::Duration;

use brmble_client::Fingerprint;
use brmble_client::chat::Api;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use hyper::body::{Body, Bytes, Frame, Incoming};
use hyper::header::{
    AUTHORIZATION, CONNECTION, LOCATION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE,
};
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use ring::digest;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::runtime::Runtime;
use tokio::sync::{Notify, broadcast};
use tokio::time::{Instant, sleep, timeout_at};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::Role;

use crate::fake_server::{ServerCertificate, tls_config};
use crate::window::Line;

/// The name of somebody who only writes, and never logs in.
pub const FRIEND: &str = "@friend:fake.test";

/// Messages of a room in one answer.
const LIMIT: usize = 10;
const PAGE: usize = 50;

/// What it does instead of a good answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// Takes the request and says nothing.
    Silent,
    /// The answer takes so long.
    Slow(Duration),
    Status(u16),
    /// Sends to somebody else, with this address.
    Redirect(String),
    /// An answer that is not JSON.
    Garbage,
    /// An answer that never ends.
    Endless,
    /// Ends the connection in the middle of the answer.
    Broken,
}

/// A request that came, without what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// Without what comes after `?`.
    pub path: String,
    /// The whole address, to look for what does not belong in there.
    pub address: String,
    /// SHA-1 of the certificate of the user.
    pub identity: Option<[u8; 20]>,
    pub has_token: bool,
    /// How much the client lets us send at once. `None` where we cannot know.
    pub window: Option<u32>,
}

/// Somebody finished a handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handshake {
    /// The certificate that we showed.
    pub shown: Fingerprint,
    /// SHA-1 of the certificate of the user.
    pub identity: Option<[u8; 20]>,
}

struct Event {
    kind: &'static str,
    sender: String,
    content: Value,
    transaction: Option<String>,
    at: u64,
}

#[derive(Default)]
struct Room {
    events: Vec<Event>,
    /// Of each user: the number of the event, and when.
    read: BTreeMap<String, (usize, u64)>,
}

struct State {
    certificate: ServerCertificate,
    /// By channel.
    rooms: BTreeMap<u32, Room>,
    hidden: BTreeSet<u32>,
    now: u64,
    /// The token of each user. Another one takes its place after [`FakeChat::revoke`].
    tokens: BTreeMap<String, String>,
    given: u64,
    fault: Option<Fault>,
    /// Everybody is this user.
    account: Option<String>,
    /// By user, and then by the other one: the number of their room.
    direct: BTreeMap<String, BTreeMap<String, u32>>,
    /// Requests with this in the path get no answer.
    hold: Vec<&'static str>,
    held: usize,
    asked: Vec<Asked>,
    /// Connections, also those without a handshake.
    knocks: usize,
    handshakes: Vec<Handshake>,
    /// Questions for news that wait for something new.
    waiting: usize,
    sockets: usize,
    /// Bytes of answers without an end that somebody took.
    endless: Arc<AtomicUsize>,
}

struct Shared {
    state: Mutex<State>,
    news: Notify,
    /// Text for each WebSocket. `None` ends them.
    pushes: broadcast::Sender<Option<String>>,
}

/// Ends with everything in it when it is dropped.
pub struct FakeChat {
    shared: Arc<Shared>,
    address: SocketAddr,
    _runtime: Runtime,
}

impl FakeChat {
    /// With the channels 1 and 2.
    pub fn start() -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let listener = runtime.block_on(TcpListener::bind((Ipv4Addr::LOCALHOST, 0)))?;
        let address = listener.local_addr()?;
        let state = State {
            certificate: ServerCertificate::create(),
            rooms: BTreeMap::new(),
            hidden: BTreeSet::new(),
            now: 1,
            tokens: BTreeMap::new(),
            given: 0,
            fault: None,
            account: None,
            direct: BTreeMap::new(),
            hold: Vec::new(),
            held: 0,
            asked: Vec::new(),
            knocks: 0,
            handshakes: Vec::new(),
            waiting: 0,
            sockets: 0,
            endless: Arc::default(),
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            news: Notify::new(),
            pushes: broadcast::channel(64).0,
        });
        runtime.spawn(accept(listener, shared.clone()));
        let chat = Self {
            shared,
            address,
            _runtime: runtime,
        };
        chat.add_channel(1);
        chat.add_channel(2);
        Ok(chat)
    }

    pub fn api(&self) -> Api {
        Api {
            host: self.address.ip().to_string(),
            port: self.address.port(),
            path: String::new(),
        }
    }

    /// What the welcome text of its Mumble server says about it.
    pub fn marker(&self) -> String {
        format!("<!--brmble:{{'apiUrl':'https://{}'}}-->", self.address)
    }

    pub fn certificate(&self) -> ServerCertificate {
        self.shared.lock().certificate.clone()
    }

    /// For connections from now on. Those that are open end.
    pub fn set_certificate(&self, certificate: ServerCertificate) {
        self.shared.lock().certificate = certificate;
        let _ = self.shared.pushes.send(None);
    }

    pub fn add_channel(&self, channel: u32) {
        let mut state = self.shared.lock();
        state.rooms.insert(channel, Room::default());
        state.add(channel, "m.room.create", FRIEND, json!({}), None);
    }

    /// A room for these two, for who asks for a token from now on. Its number works like that of a channel.
    pub fn add_direct(&self, user: &str, other: &str) -> u32 {
        let mut state = self.shared.lock();
        let room = state.rooms.len() as u32 + 1000;
        let rooms = state.direct.entry(user.to_owned()).or_default();
        rooms.insert(other.to_owned(), room);
        drop(state);
        self.add_channel(room);
        room
    }

    /// From now on everybody is this user, whatever his certificate is. The tokens from before are worth nothing.
    pub fn set_account(&self, user: &str) {
        self.shared.lock().account = Some(user.to_owned());
        self.revoke();
    }

    /// Requests with this in the path get no answer from now on, until this is something else.
    pub fn hold(&self, part: Option<&'static str>) {
        self.hold_all(part.as_slice());
    }

    pub fn hold_all(&self, parts: &[&'static str]) {
        self.shared.lock().hold = parts.to_vec();
        self.shared.news.notify_waiters();
    }

    /// How many of those still wait.
    pub fn held(&self) -> usize {
        self.shared.lock().held
    }

    /// Whether the users may read a channel. They hear that something changed.
    pub fn allow(&self, channel: u32, is_allowed: bool) {
        let mut state = self.shared.lock();
        if is_allowed {
            state.hidden.remove(&channel);
        } else {
            state.hidden.insert(channel);
        }
        drop(state);
        self.push(&json!({ "type": "acl.changed", "channelId": channel }).to_string());
    }

    /// Somebody writes.
    pub fn write(&self, channel: u32, user: &str, text: &str) {
        let content = json!({ "msgtype": "m.text", "body": text });
        self.shared
            .lock()
            .add(channel, "m.room.message", user, content, None);
        self.shared.news.notify_waiters();
    }

    /// All texts of a channel.
    pub fn texts(&self, channel: u32) -> Vec<String> {
        let state = self.shared.lock();
        let events = state.rooms[&channel].events.iter();
        let texts = events.filter_map(|event| event.content["body"].as_str());
        texts.map(str::to_owned).collect()
    }

    /// How many texts of others come after what this user read.
    pub fn unread(&self, channel: u32, user: &str) -> usize {
        let state = self.shared.lock();
        let room = &state.rooms[&channel];
        let read = room.read.get(user).map(|(event, _)| *event);
        let events = room.events.iter().enumerate();
        let new = events.filter(|(place, _)| Some(*place) > read);
        new.filter(|(_, event)| event.kind == "m.room.message" && event.sender != user)
            .count()
    }

    /// The old client reads all of a channel.
    pub fn read(&self, channel: u32, user: &str) {
        let mut state = self.shared.lock();
        let last = state.rooms[&channel].events.len() - 1;
        state.read(channel, user, last);
        drop(state);
        self.shared.news.notify_waiters();
    }

    /// The user in Matrix with this certificate.
    pub fn user(identity: [u8; 20]) -> String {
        let hash: String = identity[..4]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        format!("@{hash}:fake.test")
    }

    /// From now on, for requests and not for the WebSocket.
    pub fn set_fault(&self, fault: Option<Fault>) {
        self.shared.lock().fault = fault;
        self.shared.news.notify_waiters();
    }

    /// The tokens are worth nothing any more.
    pub fn revoke(&self) {
        self.shared.lock().tokens.clear();
        self.shared.news.notify_waiters();
    }

    /// To everybody with a WebSocket.
    pub fn push(&self, text: &str) {
        let _ = self.shared.pushes.send(Some(text.to_owned()));
    }

    pub fn end_sockets(&self) {
        let _ = self.shared.pushes.send(None);
    }

    pub fn sockets(&self) -> usize {
        self.shared.lock().sockets
    }

    /// How many bytes of [`Fault::Endless`] went out.
    pub fn endless(&self) -> usize {
        self.shared.lock().endless.load(Ordering::Relaxed)
    }

    pub fn asked(&self) -> Vec<Asked> {
        self.shared.lock().asked.clone()
    }

    /// How many connections there were, also those that ended before we knew who it is.
    pub fn knocks(&self) -> usize {
        self.shared.lock().knocks
    }

    /// How many questions for news wait now.
    pub fn waiting(&self) -> usize {
        self.shared.lock().waiting
    }

    /// One for each connection.
    pub fn handshakes(&self) -> Vec<Handshake> {
        self.shared.lock().handshakes.clone()
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("no test panicked with it")
    }
}

impl State {
    fn add(
        &mut self,
        channel: u32,
        kind: &'static str,
        sender: &str,
        content: Value,
        transaction: Option<String>,
    ) -> usize {
        self.now += 1;
        let at = self.now;
        let events = &mut self.rooms.get_mut(&channel).expect("a channel").events;
        events.push(Event {
            kind,
            sender: sender.to_owned(),
            content,
            transaction,
            at,
        });
        events.len() - 1
    }

    fn read(&mut self, channel: u32, user: &str, event: usize) {
        self.now += 1;
        let at = self.now;
        let room = self.rooms.get_mut(&channel).expect("a channel");
        room.read.insert(user.to_owned(), (event, at));
    }

    fn shown(&self, channel: u32, place: usize, user: &str) -> Value {
        let event = &self.rooms[&channel].events[place];
        let mut shown = json!({
            "event_id": id(channel, place), "type": event.kind, "sender": event.sender, "content": event.content,
            "origin_server_ts": 1_700_000_000_000 + event.at,
        });
        if let Some(transaction) = event.transaction.as_ref().filter(|_| event.sender == user) {
            shown["unsigned"] = json!({ "transaction_id": transaction });
        }
        shown
    }

    fn is_of_others(&self, room: u32, user: &str) -> bool {
        let mut direct = self.direct.iter();
        direct.any(|(of, rooms)| of != user && rooms.values().any(|it| *it == room))
    }

    /// `None` if there is nothing new.
    fn sync(&self, user: &str, since: u64) -> Option<Value> {
        let mut join = serde_json::Map::new();
        for (channel, room) in &self.rooms {
            if self.is_of_others(*channel, user) {
                continue;
            }
            let end = room.events.len();
            let is_new = |event: &Event| event.at > since;
            let new = room.events.iter().position(is_new).unwrap_or(end);
            let start = new.max(end.saturating_sub(LIMIT));
            let events: Vec<_> = (start..end)
                .map(|place| self.shown(*channel, place, user))
                .collect();
            let mut answer = serde_json::Map::new();
            if !events.is_empty() {
                let timeline = json!({ "events": events, "limited": start > new, "prev_batch": format!("p{start}") });
                answer.insert("timeline".into(), timeline);
            }
            if let Some((event, _)) = room.read.get(user).filter(|(_, at)| *at > since) {
                let mark = json!({ "type": "m.fully_read", "content": { "event_id": id(*channel, *event) } });
                answer.insert("account_data".into(), json!({ "events": [mark] }));
            }
            if !answer.is_empty() {
                join.insert(room_id(*channel), Value::Object(answer));
            }
        }
        (!join.is_empty())
            .then(|| json!({ "next_batch": format!("s{}", self.now), "rooms": { "join": join } }))
    }

    fn page(&self, user: &str, channel: u32, from: &str) -> Value {
        let end: usize = from[1..].parse().unwrap_or(0);
        let start = end.saturating_sub(PAGE);
        let events: Vec<_> = (start..end)
            .rev()
            .map(|place| self.shown(channel, place, user))
            .collect();
        let mut answer = json!({ "start": from, "chunk": events });
        if start > 0 {
            answer["end"] = json!(format!("p{start}"));
        }
        answer
    }
}

fn room_id(channel: u32) -> String {
    format!("!room{channel}:fake.test")
}

fn id(channel: u32, event: usize) -> String {
    format!("$r{channel}e{event}")
}

/// The number after `before`, up to something that is no digit.
fn number(text: &str, before: &str) -> Option<usize> {
    let rest = &text[text.find(before)? + before.len()..];
    let end = rest
        .find(|digit: char| !digit.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..end].parse().ok()
}

async fn accept(listener: TcpListener, shared: Arc<Shared>) {
    while let Ok((stream, _)) = listener.accept().await {
        shared.lock().knocks += 1;
        tokio::spawn(serve(stream, shared.clone()));
    }
}

async fn serve(stream: TcpStream, shared: Arc<Shared>) {
    let certificate = shared.lock().certificate.clone();
    let shown = certificate.fingerprint();
    let config = tls_config(certificate);
    let line = Line::of(&stream);
    let Ok(stream) = TlsAcceptor::from(config).accept(stream).await else {
        return;
    };
    let certificate = stream
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|all| all.first());
    let identity = certificate.map(|certificate| {
        let hash = digest::digest(&digest::SHA1_FOR_LEGACY_USE_ONLY, certificate);
        hash.as_ref().try_into().expect("SHA-1 has 20 bytes")
    });
    shared.lock().handshakes.push(Handshake { shown, identity });
    let service = service_fn(move |request| answer(request, line, identity, shared.clone()));
    let connection = hyper::server::conn::http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .with_upgrades();
    let _ = connection.await;
}

/// The body of an answer.
enum Reply {
    Whole(Option<Bytes>),
    Endless(Arc<AtomicUsize>),
    /// A piece, and then the end of the connection.
    Broken(bool),
}

impl Body for Reply {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        _: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        Poll::Ready(match &mut *self {
            Self::Whole(body) => body.take().map(|body| Ok(Frame::data(body))),
            Self::Endless(sent) => {
                sent.fetch_add(16 * 1024, Ordering::Relaxed);
                Some(Ok(Frame::data(Bytes::from_static(&[b' '; 16 * 1024]))))
            }
            Self::Broken(is_first @ true) => {
                *is_first = false;
                Some(Ok(Frame::data(Bytes::from_static(b"{\"next"))))
            }
            Self::Broken(false) => Some(Err(io::ErrorKind::BrokenPipe.into())),
        })
    }
}

fn reply(status: u16, body: impl Into<Bytes>) -> Response<Reply> {
    let mut response = Response::new(Reply::Whole(Some(body.into())));
    *response.status_mut() = status.try_into().expect("a status of HTTP");
    response
}

async fn answer(
    request: Request<Incoming>,
    line: Line,
    identity: Option<[u8; 20]>,
    shared: Arc<Shared>,
) -> Result<Response<Reply>, Infallible> {
    let address = request.uri().to_string();
    let path = request.uri().path().to_owned();
    let token = request.headers().get(AUTHORIZATION);
    let token = token.and_then(|token| token.to_str().ok()?.strip_prefix("Bearer "));
    let token = token.map(str::to_owned);
    let fault = {
        let mut state = shared.lock();
        state.asked.push(Asked {
            path: path.clone(),
            address: address.clone(),
            identity,
            has_token: token.is_some(),
            window: line.window().ok(),
        });
        state.fault.clone().filter(|_| path != "/ws")
    };
    loop {
        let news = shared.news.notified();
        let mut news = std::pin::pin!(news);
        news.as_mut().enable();
        let hold = shared.lock().hold.clone();
        if !hold.iter().any(|part| path.contains(part)) {
            break;
        }
        let _held = Held::new(&shared);
        news.await;
    }
    match fault {
        Some(Fault::Silent) => std::future::pending().await,
        Some(Fault::Slow(time)) => sleep(time).await,
        Some(Fault::Status(status)) => return Ok(reply(status, "{}")),
        Some(Fault::Redirect(to)) => {
            let mut response = reply(307, "");
            let to = to.parse().expect("an address");
            response.headers_mut().insert(LOCATION, to);
            return Ok(response);
        }
        Some(Fault::Garbage) => return Ok(reply(200, "<html>sorry</html>")),
        Some(Fault::Endless) => {
            return Ok(Response::new(Reply::Endless(shared.lock().endless.clone())));
        }
        Some(Fault::Broken) => return Ok(Response::new(Reply::Broken(true))),
        None => {}
    }
    let Some(identity) = identity else {
        return Ok(reply(401, "{}"));
    };
    let account = shared.lock().account.clone();
    let user = account.unwrap_or_else(|| FakeChat::user(identity));
    if path == "/ws" {
        return Ok(open_socket(request, shared));
    }
    let body = match request.into_body().collect().await {
        Ok(body) => body.to_bytes(),
        Err(_) => return Ok(reply(400, "{}")),
    };
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    match path.as_str() {
        "/auth/token" => {
            return Ok(reply(
                200,
                give_token(&mut shared.lock(), &user).to_string(),
            ));
        }
        "/chat/channel-access" => {
            let state = shared.lock();
            let channels = body["channelIds"].as_array().cloned().unwrap_or_default();
            let mut rights = serde_json::Map::new();
            for channel in channels.iter().filter_map(Value::as_u64) {
                let channel = channel as u32;
                if !state.rooms.contains_key(&channel) {
                    return Ok(reply(500, ""));
                }
                let can_read = !state.hidden.contains(&channel);
                rights.insert(channel.to_string(), json!({ "canRead": can_read }));
            }
            return Ok(reply(200, json!({ "channels": rights }).to_string()));
        }
        _ => {}
    }
    let is_known = |state: &State| token.is_some() && state.tokens.get(&user) == token.as_ref();
    let refusal = || reply(401, json!({ "errcode": "M_UNKNOWN_TOKEN" }).to_string());
    if !is_known(&shared.lock()) {
        return Ok(refusal());
    }
    if path.ends_with("/sync") {
        let since = number(&address, "since=s").unwrap_or(0) as u64;
        let end = Instant::now()
            + Duration::from_millis(number(&address, "timeout=").unwrap_or(0) as u64);
        // Also goes when the client ends the connection.
        let _waits = Waits::new(&shared);
        loop {
            // Asked for before looking, so nothing in between is missed.
            let news = shared.news.notified();
            let mut news = std::pin::pin!(news);
            news.as_mut().enable();
            {
                let state = shared.lock();
                if !is_known(&state) {
                    return Ok(refusal());
                }
                if let Some(answer) = state.sync(&user, since) {
                    return Ok(reply(200, answer.to_string()));
                }
            }
            if timeout_at(end, news).await.is_err() {
                return Ok(reply(
                    200,
                    json!({ "next_batch": format!("s{since}") }).to_string(),
                ));
            }
        }
    }
    // The `!` of the room can be written as it is, or in percents.
    let room = path.replace("%21", "!");
    let Some(channel) = number(&room, "!room").map(|channel| channel as u32) else {
        return Ok(reply(404, "{}"));
    };
    let mut state = shared.lock();
    if !state.rooms.contains_key(&channel) {
        return Ok(reply(404, "{}"));
    }
    let answer = if path.ends_with("/messages") {
        let from = number(&address, "from=p").unwrap_or(0);
        state.page(&user, channel, &format!("p{from}"))
    } else if path.ends_with("/read_markers") {
        let event = body["m.fully_read"].as_str().unwrap_or_default();
        let event = event
            .rsplit('e')
            .next()
            .and_then(|event| event.parse().ok());
        state.read(channel, &user, event.unwrap_or(0));
        json!({})
    } else if path.contains("/send/") {
        let transaction = path.rsplit('/').next().unwrap_or_default().to_owned();
        let is_it = |event: &Event| {
            event.sender == user && event.transaction.as_deref() == Some(&transaction)
        };
        let old = state.rooms[&channel].events.iter().position(is_it);
        let event = old.unwrap_or_else(|| {
            state.add(channel, "m.room.message", &user, body, Some(transaction))
        });
        json!({ "event_id": id(channel, event) })
    } else {
        return Ok(reply(404, "{}"));
    };
    drop(state);
    shared.news.notify_waiters();
    Ok(reply(200, answer.to_string()))
}

struct Waits<'a>(&'a Shared);

impl<'a> Waits<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.lock().waiting += 1;
        Self(shared)
    }
}

impl Drop for Waits<'_> {
    fn drop(&mut self) {
        self.0.lock().waiting -= 1;
    }
}

/// Also goes when the client ends the connection.
struct Held<'a>(&'a Shared);

impl<'a> Held<'a> {
    fn new(shared: &'a Shared) -> Self {
        shared.lock().held += 1;
        Self(shared)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.lock().held -= 1;
    }
}

fn give_token(state: &mut State, user: &str) -> Value {
    if !state.tokens.contains_key(user) {
        state.given += 1;
        let token = format!("secret-{}", state.given);
        state.tokens.insert(user.to_owned(), token);
    }
    let is_direct = |room: &&u32| {
        let mut direct = state.direct.values();
        direct.any(|rooms| rooms.values().any(|it| it == *room))
    };
    let direct = state.direct.get(user).into_iter().flatten();
    let direct: BTreeMap<&String, String> = direct
        .map(|(other, room)| (other, room_id(*room)))
        .collect();
    let rooms: BTreeMap<String, String> = state
        .rooms
        .keys()
        .filter(|room| !is_direct(room))
        .map(|channel| (channel.to_string(), room_id(*channel)))
        .collect();
    json!({
        "matrix": {
            "homeserverUrl": "https://matrix.fake.test", "accessToken": state.tokens[user], "userId": user,
            "botUserId": "@bot:fake.test", "roomMap": rooms, "dmRoomMap": direct,
        },
        "userMappings": { "Friend": FRIEND },
    })
}

fn open_socket(mut request: Request<Incoming>, shared: Arc<Shared>) -> Response<Reply> {
    let Some(key) = request.headers().get(SEC_WEBSOCKET_KEY) else {
        return reply(400, "");
    };
    let accept = derive_accept_key(key.as_bytes());
    let pushes = shared.pushes.subscribe();
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        if let Ok(stream) = upgrade.await {
            let socket =
                WebSocketStream::from_raw_socket(TokioIo::new(stream), Role::Server, None).await;
            shared.lock().sockets += 1;
            talk(socket, pushes).await;
            shared.lock().sockets -= 1;
        }
    });
    let mut response = reply(101, "");
    let headers = response.headers_mut();
    headers.insert(CONNECTION, "Upgrade".parse().expect("a header"));
    headers.insert(UPGRADE, "websocket".parse().expect("a header"));
    headers.insert(SEC_WEBSOCKET_ACCEPT, accept.parse().expect("a header"));
    response
}

async fn talk<S>(mut socket: WebSocketStream<S>, mut pushes: broadcast::Receiver<Option<String>>)
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    loop {
        tokio::select! {
            push = pushes.recv() => match push {
                Ok(Some(text)) => {
                    if socket.send(Message::text(text)).await.is_err() {
                        return;
                    }
                }
                Ok(None) | Err(_) => return,
            },
            // Reading also answers a ping.
            message = socket.next() => match message {
                Some(Ok(_)) => {}
                _ => return,
            },
        }
    }
}
