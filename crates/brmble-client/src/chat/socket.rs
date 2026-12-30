//! The WebSocket of the server. It says when the rights change, and while it is open the server knows that we are
//! Brmble and not plain Mumble.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep, timeout, timeout_at};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Bytes, Message};
use tokio_tungstenite::{WebSocketStream, client_async_with_config};

use super::http::{Failure, SharedHost};
use crate::Fingerprint;

/// Longest message. The ones that we need are far shorter.
const LONGEST: usize = 1 << 20;
const HANDSHAKE: Duration = Duration::from_secs(15);
/// So long without anything from the server, and we ask whether it is still there.
const QUIET: Duration = Duration::from_secs(30);
/// Then it has so long to say something.
const PATIENCE: Duration = Duration::from_secs(20);
const AGAIN: Duration = Duration::from_secs(1);
const LONGEST_AGAIN: Duration = Duration::from_secs(60);
/// A connection that lasted so long was a good one.
const GOOD: Duration = Duration::from_secs(60);

pub(super) enum SocketNews {
    Open,
    Text(String),
    Closed,
    /// It does not try again.
    OtherCertificate(Fingerprint),
}

/// Connects again and again until nobody wants the news any more.
pub(super) async fn listen(host: SharedHost, news: mpsc::Sender<SocketNews>) {
    let mut again = AGAIN;
    loop {
        let start = Instant::now();
        if let Err(Failure::OtherCertificate(certificate)) = connection(&host, &news).await {
            let _ = news.send(SocketNews::OtherCertificate(certificate)).await;
            return;
        }
        if start.elapsed() > GOOD {
            again = AGAIN;
        }
        if news.is_closed() {
            return;
        }
        sleep(again).await;
        again = (again * 2).min(LONGEST_AGAIN);
    }
}

async fn connection(host: &SharedHost, news: &mpsc::Sender<SocketNews>) -> Result<(), Failure> {
    let stream = host.open().await?;
    let address = format!("wss://{}{}/ws?pv=1", host.name(), host.api.path);
    let request = address
        .into_client_request()
        .map_err(|_| Failure::NoAnswer)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(LONGEST))
        .max_frame_size(Some(LONGEST));
    let handshake = client_async_with_config(request, stream, Some(config));
    let (socket, _) = timeout(HANDSHAKE, handshake)
        .await
        .map_err(|_| Failure::NoAnswer)?
        .map_err(|_| Failure::NoAnswer)?;
    follow(socket, news).await;
    Ok(())
}

/// Until it ends, or until the server says nothing any more.
async fn follow<S>(mut socket: WebSocketStream<S>, news: &mpsc::Sender<SocketNews>)
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    if news.send(SocketNews::Open).await.is_err() {
        return;
    }
    let mut asks = false;
    let mut end = Instant::now() + QUIET;
    loop {
        match timeout_at(end, socket.next()).await {
            Ok(Some(Ok(message))) => {
                asks = false;
                end = Instant::now() + QUIET;
                match message {
                    Message::Text(text) => {
                        let text = SocketNews::Text(text.as_str().to_owned());
                        if news.send(text).await.is_err() {
                            return;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            Ok(_) => break,
            Err(_) if asks => break,
            Err(_) => {
                asks = true;
                end = Instant::now() + PATIENCE;
                let ping = socket.send(Message::Ping(Bytes::new()));
                if !matches!(timeout_at(end, ping).await, Ok(Ok(()))) {
                    break;
                }
            }
        }
    }
    let _ = news.send(SocketNews::Closed).await;
}

#[cfg(test)]
mod tests {
    use tokio_tungstenite::tungstenite::protocol::Role;

    use super::*;

    /// Returns after how many seconds it gave up on a server that answers or not, and looks for ten minutes at most.
    /// The clock is one that jumps.
    fn lasts(answers: bool) -> u64 {
        let mut runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = runtime.enable_time().start_paused(true).build().unwrap();
        runtime.block_on(async {
            let (ours, theirs) = tokio::io::duplex(1024);
            let ours = WebSocketStream::from_raw_socket(ours, Role::Client, None).await;
            let mut theirs = WebSocketStream::from_raw_socket(theirs, Role::Server, None).await;
            let (sender, _news) = mpsc::channel(16);
            let start = Instant::now();
            let server = async {
                // Reading answers a ping.
                while answers && theirs.next().await.is_some() {}
                std::future::pending::<()>().await;
            };
            tokio::select! {
                () = follow(ours, &sender) => {}
                () = server => {}
                () = sleep(Duration::from_secs(600)) => {}
            }
            start.elapsed().as_secs()
        })
    }

    #[test]
    fn a_server_that_is_gone_is_noticed() {
        assert_eq!(lasts(false), (QUIET + PATIENCE).as_secs());
        assert_eq!(lasts(true), 600);
    }
}
