//! Requests to the chat of the server, over TLS with our own certificate.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use brmble_chat::{Api, Http, Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::client::TlsStream;

use crate::tls::{NotSecure, Target, secure};
use crate::{Fingerprint, Identity, ServerAddress};

/// Longest time for name lookup, TCP and TLS together.
const CONNECT: Duration = Duration::from_secs(15);
/// Longest time for an answer, on top of what the server may wait before it.
const ANSWER: Duration = Duration::from_secs(20);
/// Connections that wait for the next request, and how long. Then the server could close it just when we use it.
const IDLE: usize = 2;
const IDLE_TIME: Duration = Duration::from_secs(30);
/// Longest head of an answer.
const HEAD: usize = 64 * 1024;

type Connection = SendRequest<Full<Bytes>>;

pub(super) enum Failure {
    /// Not the certificate that we know. It got neither our certificate nor a request.
    OtherCertificate(Fingerprint),
    /// No connection, no answer in time, or one that is too long.
    NoAnswer,
}

/// What an answer says. Whoever reads it trusts nothing of it.
pub(super) struct Answer {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The server of the chat. **Nothing goes to another one**: a redirect is an answer like any other.
pub(super) struct Host {
    pub api: Api,
    identity: Identity,
    /// The first one that we see, and from then on no other.
    certificate: Mutex<Option<Fingerprint>>,
    idle: Mutex<Vec<(Instant, Connection)>>,
}

impl Host {
    pub fn new(api: Api, identity: Identity, certificate: Option<Fingerprint>) -> Self {
        Self {
            api,
            identity,
            certificate: Mutex::new(certificate),
            idle: Mutex::default(),
        }
    }

    pub fn certificate(&self) -> Option<Fingerprint> {
        *lock(&self.certificate)
    }

    pub fn trust(&self, certificate: Fingerprint) {
        *lock(&self.certificate) = Some(certificate);
        lock(&self.idle).clear();
    }

    /// For the header `Host`.
    pub fn name(&self) -> String {
        let address = ServerAddress {
            host: self.api.host.clone(),
            port: self.api.port,
        };
        address.to_string()
    }

    /// A new connection with TLS.
    pub async fn open(&self) -> Result<TlsStream<TcpStream>, Failure> {
        let target = Target {
            server: ServerAddress {
                host: self.api.host.clone(),
                port: self.api.port,
            },
            identity: self.identity.clone(),
            certificate: self.certificate(),
        };
        let secure = timeout(CONNECT, secure(&target))
            .await
            .map_err(|_| Failure::NoAnswer)?
            .map_err(|error| match error {
                NotSecure::OtherCertificate(certificate) => Failure::OtherCertificate(certificate),
                NotSecure::Failed(_) => Failure::NoAnswer,
            })?;
        // Another connection can have been the first meanwhile.
        let known = *lock(&self.certificate).get_or_insert(secure.certificate);
        if known != secure.certificate {
            return Err(Failure::OtherCertificate(secure.certificate));
        }
        Ok(secure.stream)
    }

    async fn connection(&self) -> Result<Connection, Failure> {
        loop {
            let Some((since, connection)) = lock(&self.idle).pop() else {
                break;
            };
            if since.elapsed() < IDLE_TIME && connection.is_ready() {
                return Ok(connection);
            }
        }
        let stream = TokioIo::new(self.open().await?);
        let mut builder = http1::Builder::new();
        builder.max_buf_size(HEAD);
        let (connection, work) = builder
            .handshake(stream)
            .await
            .map_err(|_| Failure::NoAnswer)?;
        // It ends when the connection is dropped.
        tokio::spawn(work);
        Ok(connection)
    }

    pub async fn ask(&self, request: &Request, token: Option<&str>) -> Result<Answer, Failure> {
        let wait = match request {
            Request::Sync { wait, .. } => *wait,
            _ => Duration::ZERO,
        };
        timeout(wait + ANSWER, self.ask_without_end(request.http(), token))
            .await
            .unwrap_or(Err(Failure::NoAnswer))
    }

    async fn ask_without_end(&self, http: Http, token: Option<&str>) -> Result<Answer, Failure> {
        let mut connection = self.connection().await?;
        let request = self.head(&http, token).ok_or(Failure::NoAnswer)?;
        let answer = connection
            .send_request(request)
            .await
            .map_err(|_| Failure::NoAnswer)?;
        let status = answer.status().as_u16();
        let body = read(answer.into_body(), http.longest).await?;
        // Without the wait it is not ready yet, and would never be used again.
        if connection.ready().await.is_ok() {
            let mut idle = lock(&self.idle);
            if idle.len() < IDLE {
                idle.push((Instant::now(), connection));
            }
        }
        Ok(Answer { status, body })
    }

    /// `None` if the token cannot be in a header. It comes from the server.
    fn head(&self, http: &Http, token: Option<&str>) -> Option<hyper::Request<Full<Bytes>>> {
        let method = match http.method {
            Method::Get => hyper::Method::GET,
            Method::Post => hyper::Method::POST,
            Method::Put => hyper::Method::PUT,
        };
        let body = http.body.clone().unwrap_or_default();
        let mut request = hyper::Request::builder()
            .method(method)
            .uri(format!("{}{}", self.api.path, http.path))
            .header(HOST, self.name())
            .header(ACCEPT, "application/json");
        if http.body.is_some() {
            request = request.header(CONTENT_TYPE, "application/json");
        }
        if http.needs_token {
            let mut token = HeaderValue::from_str(&format!("Bearer {}", token?)).ok()?;
            token.set_sensitive(true);
            request = request.header(AUTHORIZATION, token);
        }
        request.body(Full::new(body.into())).ok()
    }
}

/// Stops as soon as it is too long. The connection is of no use after that.
async fn read(mut body: Incoming, longest: usize) -> Result<Vec<u8>, Failure> {
    let mut all = Vec::new();
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| Failure::NoAnswer)?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        if all.len() + data.len() > longest {
            return Err(Failure::NoAnswer);
        }
        all.extend_from_slice(&data);
    }
    Ok(all)
}

/// Nothing in here can be half done.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(super) type SharedHost = Arc<Host>;
