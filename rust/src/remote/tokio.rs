//! WebSocket transports on Tokio (feature `remote-tokio`): [`connect`] for a client,
//! [`accept`] for a server, both over [`tokio_tungstenite`]. Text frames carry the protocol's
//! messages; pings are answered by the library; a binary frame is an error; a close is the end.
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

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::http::{HeaderName, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{Error, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::server::Limits;
use super::transport::{Transport, TransportError};

/// A WebSocket as a [`Transport`].
#[derive(Debug)]
pub struct WebSocket<S> {
    stream: WebSocketStream<S>,
}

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
    let mut request = url.into_client_request().map_err(failed)?;
    for (name, value) in headers {
        request.headers_mut().insert(
            HeaderName::from_bytes(name.as_bytes()).map_err(failed)?,
            HeaderValue::from_str(value).map_err(failed)?,
        );
    }
    let (stream, _) = tokio_tungstenite::connect_async(request)
        .await
        .map_err(failed)?;
    Ok(WebSocket { stream })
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
    Ok(WebSocket { stream })
}

impl<S> WebSocket<S> {
    /// A WebSocket the application opened itself (another handshake, a TLS stream of its own).
    pub fn from_stream(stream: WebSocketStream<S>) -> WebSocket<S> {
        WebSocket { stream }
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

    /// Cancel-safe: each step is one `next()` of the stream.
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        loop {
            match self.stream.next().await {
                None
                | Some(Ok(Message::Close(_)))
                | Some(Err(
                    Error::ConnectionClosed
                    | Error::AlreadyClosed
                    | Error::Protocol(ProtocolError::ResetWithoutClosingHandshake),
                )) => return Ok(None),
                Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
                Some(Ok(Message::Binary(_))) => {
                    return Err(TransportError::new(
                        "a binary message: the protocol is text",
                    ));
                }
                Some(Ok(_)) => continue, // ping, pong, a raw frame
                Some(Err(error)) => return Err(failed(error)),
            }
        }
    }
}
