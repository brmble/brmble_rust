//! Requests to the chat of the server, over TLS with our own certificate.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use brmble_chat::{Api, Http, Method, Request};
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Bytes, Incoming};
use hyper::client::conn::http1::{self, SendRequest};
use hyper::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HOST, HeaderValue};
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;
use tokio::time::{timeout, timeout_at};
use tokio_rustls::client::TlsStream;

use crate::tls::{NotSecure, Target, secure};
use crate::{Fingerprint, Identity, ServerAddress};

/// Longest time for name lookup, TCP and TLS together.
const CONNECT: Duration = Duration::from_secs(15);
/// Longest time until an answer begins, on top of what the server may wait before it.
const ANSWER: Duration = Duration::from_secs(20);
/// And then it has so long for each [`LEAST`] bytes. The server decides how much of a large answer waits on the way, and
/// with [`WINDOW`] an honest one brings many times this, also on a long way that loses packets.
const PIECE: Duration = Duration::from_secs(20);
const LEAST: usize = 40 * 1024;
/// Longest time for all of it after it began. The largest one takes half of this on a way of 600 ms.
const WHOLE: Duration = Duration::from_secs(600);
/// Connections that wait for the next request, and how long. Then the server could close it just when we use it.
const IDLE: usize = 2;
const IDLE_TIME: Duration = Duration::from_secs(30);
/// So many bytes of the server can be on their way to us at once. **This keeps the voice on time**: on a narrow line
/// all that comes at once stands before it, and a lower speed alone does not help against that. Half of it is better
/// for the voice, but then the first messages come seconds later on a long way.
const WINDOW: u32 = 8192;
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
            window: Some(WINDOW),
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
        let http = request.http();
        let begins = timeout(patience(request), self.begin(&http, token)).await;
        let (answer, mut connection) = begins.unwrap_or(Err(Failure::NoAnswer))?;
        let status = answer.status().as_u16();
        let body = read(answer.into_body(), http.longest).await?;
        // Without the wait it is not ready yet, and would never be used again.
        if let Ok(Ok(())) = timeout(ANSWER, connection.ready()).await {
            let mut idle = lock(&self.idle);
            if idle.len() < IDLE {
                idle.push((Instant::now(), connection));
            }
        }
        Ok(Answer { status, body })
    }

    async fn begin(
        &self,
        http: &Http,
        token: Option<&str>,
    ) -> Result<(hyper::Response<Incoming>, Connection), Failure> {
        let mut connection = self.connection().await?;
        let request = self.head(http, token).ok_or(Failure::NoAnswer)?;
        let answer = connection.send_request(request).await;
        Ok((answer.map_err(|_| Failure::NoAnswer)?, connection))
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

/// Longest time until the answer begins.
fn patience(request: &Request) -> Duration {
    match request {
        Request::Sync { wait, .. } => *wait + ANSWER,
        _ => ANSWER,
    }
}

/// Stops as soon as it is too long or too slow. The connection is of no use after that.
async fn read<B>(mut body: B, longest: usize) -> Result<Vec<u8>, Failure>
where
    B: Body<Data = Bytes> + Unpin,
{
    let last = tokio::time::Instant::now() + WHOLE;
    let mut all = Vec::new();
    // Until when, and how much there has to be by then.
    let mut piece = (tokio::time::Instant::now() + PIECE, LEAST);
    loop {
        let Ok(frame) = timeout_at(piece.0.min(last), body.frame()).await else {
            if all.len() < piece.1 {
                return Err(Failure::NoAnswer);
            }
            // After the last moment this comes back at once, and then there is nothing more.
            piece = (tokio::time::Instant::now() + PIECE, all.len() + LEAST);
            continue;
        };
        let Some(frame) = frame else { break };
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

#[cfg(test)]
mod tests {
    use std::convert::Infallible;

    use futures_util::stream;
    use http_body_util::StreamBody;
    use hyper::body::Frame;

    use super::*;

    /// An answer of `length` bytes in pieces of `piece`, four of them a second: whether it arrives, and after how many
    /// seconds.
    fn arrives(length: usize, piece: usize) -> (bool, u64) {
        takes(length, piece, usize::MAX)
    }

    /// `good` bytes come fast, and then nothing.
    fn stops_after(length: usize, good: usize) -> u64 {
        takes(length, good, good).1
    }

    /// The clock is one that jumps.
    fn takes(length: usize, piece: usize, stops: usize) -> (bool, u64) {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_time().start_paused(true).build().unwrap();
        runtime.block_on(async {
            let pieces = stream::unfold(0, |sent| async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if sent >= stops {
                    std::future::pending::<()>().await;
                }
                let data = Bytes::from(vec![b' '; piece]);
                (sent < length).then(|| (Ok::<_, Infallible>(Frame::data(data)), sent + piece))
            });
            let start = tokio::time::Instant::now();
            let body = read(StreamBody::new(Box::pin(pieces)), length).await;
            let is_whole = body.is_ok_and(|body| body.len() == length);
            (is_whole, start.elapsed().as_secs())
        })
    }

    #[test]
    fn a_long_answer_may_take_long_and_one_that_drips_may_not() {
        // The largest one, as slow as the window makes it on a way of half a second.
        let largest = 4 << 20;
        assert_eq!(arrives(largest, 4096), (true, 256));
        // On a bad line that is far less, and most answers are.
        assert_eq!(arrives(300 << 10, 640), (true, 120));
        assert_eq!(arrives(largest, 500), (false, 20));
        assert_eq!(arrives(largest, 1), (false, 20));
        // Not even if it began well.
        assert_eq!(stops_after(largest, 1 << 20), 40);
        // Just fast enough, and still not without end.
        assert_eq!(arrives(largest, 640), (false, 600));
        // Short and slow is good enough.
        assert_eq!(arrives(70, 1), (true, 17));
    }

    #[test]
    fn a_question_for_news_waits_longer() {
        let wait = Duration::from_secs(30);
        let sync = Request::Sync {
            since: None,
            rooms: Vec::new(),
            wait,
        };
        assert_eq!(patience(&sync), wait + ANSWER);
        let token = Request::Token { name: "us".into() };
        assert_eq!(patience(&token), ANSWER);
    }
}
