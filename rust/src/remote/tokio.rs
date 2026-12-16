//! WebSocket transports on Tokio (feature `remote-tokio`): [`connect`] for a client,
//! [`accept`] for a server, both over [`tokio_tungstenite`]. Text frames carry the protocol's
//! messages; pings are answered by the library; a binary frame is an error; a close is the end.
//! A binary frame and a frame over the limit are answered with a close frame (1003, 1009) before
//! the connection ends, and the close frame a peer sent is kept for [`Transport::closed_with`]
//! (`RemoteStore::closed_with` on a client). [`connect_with_protocols`] offers subprotocols.
//!
//! `connect` speaks `ws://`; for `wss://` enable a TLS feature of `tokio-tungstenite` in the
//! application (`rustls-tls-webpki-roots`, say: Cargo unifies the features).
//!
//! A server on another WebSocket library adapts it in a few lines. With axum (no dependency of
//! this crate), its `WebSocket`'s `send` and `recv` map onto [`Transport`]'s (the repository's
//! `docs/remote.md` has the recipe with the authentication of the upgrade, which its test
//! `tests/remote_axum.rs` compiles and runs):
//!
//! ```ignore
//! use axum::extract::ws::{Message, WebSocket};
//! use django_orm_bridge::remote::transport::{Transport, TransportError};
//!
//! struct Axum(WebSocket);
//!
//! impl Transport for Axum {
//!     async fn send(&mut self, text: String) -> Result<(), TransportError> {
//!         self.0.send(Message::Text(text.into())).await.map_err(|e| TransportError::new(e.to_string()))
//!     }
//!     async fn recv(&mut self) -> Result<Option<String>, TransportError> {
//!         loop {
//!             match self.0.recv().await {
//!                 None | Some(Ok(Message::Close(_))) => return Ok(None),
//!                 Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
//!                 Some(Ok(Message::Binary(_))) => return Err(TransportError::new("a binary message")),
//!                 Some(Ok(_)) => continue, // ping, pong
//!                 Some(Err(e)) => return Err(TransportError::new(e.to_string())),
//!             }
//!         }
//!     }
//! }
//!
//! // in the handler: ws.max_message_size(2 << 20).on_upgrade(|socket| async move {
//! //     let _ = serve(Axum(socket), &store, &models::remote::Models, &policy, user, Limits::default()).await;
//! // })
//! ```

use std::future::poll_fn;
use std::pin::Pin;
use std::task::Poll;
use std::time::Duration;

use futures_timer::Delay;
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::{CapacityError, ProtocolError};
use tokio_tungstenite::tungstenite::http::header::SEC_WEBSOCKET_PROTOCOL;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::protocol::{CloseFrame, WebSocketConfig};
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::server::Limits;
use super::transport::{Transport, TransportError, close_reason};

/// A WebSocket as a [`Transport`].
///
/// A frame it will not read ends the connection in order, not by a reset: a binary frame with the
/// close code 1003, a frame over the limit of [`accept_with`] with 1009 (its bytes are read away,
/// up to [`DRAIN_BYTES`] and for at most [`CLOSE_WAIT`], so the peer can finish sending and read
/// the close frame). The close frame the peer sent is kept: [`Transport::closed_with`].
#[derive(Debug)]
pub struct WebSocket<S> {
    stream: WebSocketStream<S>,
    /// The subprotocol the server selected (a client's).
    protocol: Option<String>,
    /// The close frame the peer ended the connection with.
    closed: Option<TransportError>,
}

/// How long a connection being closed for a frame it will not read waits for its peer (to finish
/// sending, to answer the close frame): 5 seconds, then it is dropped.
pub const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// How many bytes of a frame over the limit are read away so that the peer receives the close
/// frame (16 MiB); a longer frame is dropped as before (the peer sees a reset).
pub const DRAIN_BYTES: usize = 16 << 20;

fn failed(error: impl std::fmt::Display) -> TransportError {
    TransportError::new(error.to_string())
}

/// The largest frame the transport reads: twice the server's message limit, so a message a little
/// over the limit reaches `serve`, which closes the connection with the reason; a larger one is
/// refused by the WebSocket itself, before it is read whole.
fn config(message_bytes: usize) -> WebSocketConfig {
    let max = message_bytes.saturating_mul(2);
    WebSocketConfig::default()
        .max_message_size(Some(max))
        .max_frame_size(Some(max))
}

/// A client's WebSocket to `url` (`ws://host:port/path`), with extra headers on the upgrade
/// request (`Authorization`, say).
pub async fn connect<'h>(
    url: &str,
    headers: impl IntoIterator<Item = (&'h str, &'h str)>,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, TransportError> {
    connect_with_protocols(url, headers, []).await
}

/// [`connect`] offering subprotocols (the `Sec-WebSocket-Protocol` header, in this order): what a
/// browser front can send in place of a header, so one service takes both. The one the server
/// selected is [`WebSocket::protocol`]. The server must select one of them: a server that selects
/// none (one that does not know subprotocols, any `remote::tokio::accept`) or one the client did
/// not offer fails the handshake (`SubProtocol error: Server sent no subprotocol`), as a browser
/// fails it; the error quotes no protocol. With no protocol this is [`connect`].
pub async fn connect_with_protocols<'h, 'p>(
    url: &str,
    headers: impl IntoIterator<Item = (&'h str, &'h str)>,
    protocols: impl IntoIterator<Item = &'p str>,
) -> Result<WebSocket<MaybeTlsStream<TcpStream>>, TransportError> {
    let mut request = url.into_client_request().map_err(failed)?;
    for (name, value) in headers {
        request.headers_mut().insert(
            HeaderName::from_bytes(name.as_bytes()).map_err(failed)?,
            HeaderValue::from_str(value).map_err(failed)?,
        );
    }
    let protocols: Vec<&str> = protocols.into_iter().collect();
    if !protocols.is_empty() {
        request.headers_mut().insert(
            SEC_WEBSOCKET_PROTOCOL,
            HeaderValue::from_str(&protocols.join(", ")).map_err(failed)?,
        );
    }
    let (stream, response) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(failed)?;
    let protocol = response
        .headers()
        .get(SEC_WEBSOCKET_PROTOCOL)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    Ok(WebSocket {
        stream,
        protocol,
        closed: None,
    })
}

/// A server's WebSocket on an accepted connection (a `TcpStream`), with [`Limits::default`]'s
/// message size.
pub async fn accept<S>(stream: S) -> Result<WebSocket<S>, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    accept_with(stream, Limits::default()).await
}

/// [`accept`] for the message size of `limits` (pass the same limits to `serve`).
pub async fn accept_with<S>(stream: S, limits: Limits) -> Result<WebSocket<S>, TransportError>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let stream =
        tokio_tungstenite::accept_async_with_config(stream, Some(config(limits.message_bytes)))
            .await
            .map_err(failed)?;
    Ok(WebSocket::from_stream(stream))
}

impl<S> WebSocket<S> {
    /// A WebSocket the application opened itself (another handshake, a TLS stream of its own, a
    /// server that selects a subprotocol).
    pub fn from_stream(stream: WebSocketStream<S>) -> WebSocket<S> {
        WebSocket {
            stream,
            protocol: None,
            closed: None,
        }
    }

    /// The subprotocol the server selected, for a WebSocket of [`connect_with_protocols`]; `None`
    /// when none was offered (and for one of [`connect`], [`accept`] or
    /// [`WebSocket::from_stream`]).
    pub fn protocol(&self) -> Option<&str> {
        self.protocol.as_deref()
    }
}

impl<S> WebSocket<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    /// Sends a close frame with `code` and `reason`, within [`CLOSE_WAIT`] (a peer that does not
    /// read cannot hold the connection longer).
    async fn say(&mut self, code: CloseCode, reason: &str) -> bool {
        let frame = CloseFrame {
            code,
            reason: close_reason(reason).into(),
        };
        let mut wait = Delay::new(CLOSE_WAIT);
        let mut close = std::pin::pin!(self.stream.close(Some(frame)));
        poll_fn(|cx| {
            if let Poll::Ready(sent) = close.as_mut().poll(cx) {
                return Poll::Ready(sent.is_ok());
            }
            Pin::new(&mut wait).poll(cx).map(|()| false)
        })
        .await
    }

    /// After a close frame of ours: the frames still coming are read until the peer's close or
    /// the end, for at most [`CLOSE_WAIT`], so the connection ends by the closing handshake.
    async fn handshake(&mut self) {
        let mut wait = Delay::new(CLOSE_WAIT);
        poll_fn(|cx| {
            loop {
                match self.stream.poll_next_unpin(cx) {
                    Poll::Ready(Some(Ok(Message::Close(_))) | Some(Err(_)) | None) => {
                        return Poll::Ready(());
                    }
                    Poll::Ready(Some(Ok(_))) => continue,
                    Poll::Pending => break,
                }
            }
            Pin::new(&mut wait).poll(cx)
        })
        .await
    }

    /// After a close frame of ours for a frame over the limit, which the WebSocket refused at its
    /// header and will not read: the write side is shut (the peer reads the close frame, then the
    /// end), and what the peer still sends is read away unparsed, up to [`DRAIN_BYTES`] and for
    /// [`CLOSE_WAIT`], until it closes. Without it the peer, still sending, would get a reset and
    /// lose the close frame.
    async fn drain(&mut self) {
        let mut wait = Delay::new(CLOSE_WAIT);
        let mut shut = false;
        let mut left = DRAIN_BYTES;
        let mut scratch = [0u8; 8192];
        let stream = self.stream.get_mut();
        poll_fn(|cx| {
            if !shut {
                match Pin::new(&mut *stream).poll_shutdown(cx) {
                    Poll::Ready(_) => shut = true,
                    Poll::Pending => return Pin::new(&mut wait).poll(cx),
                }
            }
            loop {
                let mut buffer = ReadBuf::new(&mut scratch);
                match Pin::new(&mut *stream).poll_read(cx, &mut buffer) {
                    Poll::Ready(Ok(())) => {
                        let read = buffer.filled().len();
                        if read == 0 || read > left {
                            return Poll::Ready(());
                        }
                        left -= read;
                    }
                    Poll::Ready(Err(_)) => return Poll::Ready(()),
                    Poll::Pending => break,
                }
            }
            Pin::new(&mut wait).poll(cx)
        })
        .await
    }
}

impl<S> Transport for WebSocket<S>
where
    S: AsyncRead + AsyncWrite + Unpin + Send,
{
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        self.stream.send(Message::text(text)).await.map_err(failed)
    }

    async fn close(&mut self) {
        let _ = self.stream.close(None).await;
    }

    /// A close frame with the code and the reason; then the peer's close is awaited (at most
    /// [`CLOSE_WAIT`]), so the connection ends by the closing handshake.
    async fn close_with(&mut self, code: u16, reason: &str) {
        if self.say(CloseCode::from(code), reason).await {
            self.handshake().await;
        }
    }

    fn closed_with(&self) -> Option<TransportError> {
        self.closed.clone()
    }

    /// Cancel-safe while the connection is in order: each step is one `next()` of the stream.
    /// (Closing it for a frame it will not read takes several steps; nothing is lost if that is
    /// cancelled, the connection is then dropped as it was in 0.5.0.)
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Close(frame))) => {
                    self.closed = frame.map(|frame| {
                        TransportError::closed(frame.code.into(), frame.reason.to_string())
                    });
                    return Ok(None);
                }
                None
                | Some(Err(
                    Error::ConnectionClosed
                    | Error::AlreadyClosed
                    | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake),
                )) => return Ok(None),
                Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
                Some(Ok(Message::Binary(_))) => {
                    let why = "a binary message: the protocol is text";
                    if self.say(CloseCode::Unsupported, why).await {
                        self.handshake().await;
                    }
                    return Err(TransportError::new(why));
                }
                Some(Ok(_)) => continue, // ping, pong, a raw frame
                Some(Err(error)) => {
                    if matches!(error, Error::Capacity(CapacityError::MessageTooLong { .. }))
                        && self.say(CloseCode::Size, "message too large").await
                    {
                        self.drain().await;
                    }
                    return Err(failed(error));
                }
            }
        }
    }
}
