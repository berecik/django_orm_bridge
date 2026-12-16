//! The Tokio WebSocket transports, 0.5.1 (feature `remote-tokio`), on localhost:
//!
//! - **H**: a frame over the limit, or a binary frame, ends with a close frame carrying a code and
//!   a short reason (1009, 1003) and then the end of the connection, never a TCP reset;
//! - **L**: the close code reaches the client, `RemoteStore::closed_with` (a session the
//!   application ended with 4401 is told from a network loss);
//! - **A**: the client opens with subprotocols and learns the one the server selected.
//!
//! A peer of 0.5.0 is played by the WebSocket library itself, read as 0.5.0's transport read it
//! (a close frame is the end, an error an error): both directions of the wire detail that changed.

#![cfg(feature = "remote-tokio")]

mod library;

use std::sync::Arc;
use std::time::Duration;

use django_orm_bridge::remote::tokio::{accept_with, connect, connect_with_protocols};
use django_orm_bridge::remote::transport::{Transport, TransportError};
use django_orm_bridge::remote::{
    Dispatch, Limits, ModelVisitor, Policy, RemoteStore, ServeError, serve,
};
use django_orm_bridge::{ModelMeta, Query, Store, StoreError};
use futures_util::{SinkExt, StreamExt};
use library::{Author, Book, BookTags, Tag};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const SCHEMA: &str = "library-ws";

static METAS: std::sync::LazyLock<Vec<&'static ModelMeta>> =
    std::sync::LazyLock::new(|| library::REGISTRY.iter().collect());

struct Models;

impl Dispatch for Models {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        Ok(match label {
            "library.Author" => visitor.visit::<Author>(),
            "library.Book" => visitor.visit::<Book>(),
            "library.Tag" => visitor.visit::<Tag>(),
            "library.BookTags" => visitor.visit::<BookTags>(),
            _ => return Err(visitor),
        })
    }
    fn schema(&self) -> &'static str {
        SCHEMA
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        library::REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        &METAS
    }
}

type Served = tokio::task::JoinHandle<Result<(), ServeError>>;

/// A server of the library on localhost, for one connection: its URL and how `serve` ended.
async fn server(limits: Limits) -> (String, Served) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    let served = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let socket = accept_with(stream, limits).await.unwrap();
        let store = library::store();
        let policy = Policy::<()>::allow_all(&Models, &METAS);
        serve(socket, &store, &Models, &policy, (), limits).await
    });
    (url, served)
}

type Raw = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// A raw WebSocket peer, greeted: what is on the wire, frame by frame.
async fn raw_peer(url: &str) -> Raw {
    let (mut socket, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let hello = format!(r#"{{"hello":{{"protocol":1,"schema":"{SCHEMA}"}}}}"#);
    socket.send(Message::text(hello)).await.unwrap();
    let welcome = socket.next().await.unwrap().unwrap();
    assert!(welcome.to_text().unwrap().starts_with(r#"{"welcome""#));
    socket
}

/// Everything the peer receives until the connection ends: the text frames, the close frame, and
/// the error the stream ended with, if any (a reset is one).
async fn until_the_end(socket: &mut Raw) -> (Vec<String>, Option<CloseFrame>, Option<WsError>) {
    let mut texts = Vec::new();
    let mut close = None;
    loop {
        let next = tokio::time::timeout(Duration::from_secs(20), socket.next())
            .await
            .expect("the connection ends");
        match next {
            None => return (texts, close, None),
            Some(Ok(Message::Text(text))) => texts.push(text.to_string()),
            Some(Ok(Message::Close(frame))) => close = frame,
            Some(Ok(_)) => {}
            Some(Err(WsError::ConnectionClosed | WsError::AlreadyClosed)) => {
                return (texts, close, None);
            }
            Some(Err(error)) => return (texts, close, Some(error)),
        }
    }
}

/// A text message of `bytes` bytes that is a request (never carried out: it is over the limit).
fn request_of(bytes: usize) -> String {
    let head = r#"{"id":1,"op":"insert","model":"library.Tag","new":{"slug":""#;
    let tail = r#""}}"#;
    format!(
        "{head}{}{tail}",
        "x".repeat(bytes - head.len() - tail.len())
    )
}

/// H: 5 MB where the limit is 1 MiB. The WebSocket refuses the frame at its header (twice the
/// limit), says so in a close frame (1009) and reads the rest of the frame away so that the
/// connection ends in order. 0.5.0 dropped the connection there: a TCP reset, no close frame.
#[tokio::test(flavor = "multi_thread")]
async fn a_frame_far_over_the_limit_ends_with_a_close_frame() {
    let (url, served) = server(Limits::default()).await;
    let mut peer = raw_peer(&url).await;
    // sent whole: the server keeps reading, so the peer is not left with a half-written frame
    peer.send(Message::text(request_of(5_000_000)))
        .await
        .expect("the frame is taken, not cut by a reset");
    let (texts, close, error) = until_the_end(&mut peer).await;
    assert!(error.is_none(), "no reset: {error:?}");
    let close = close.expect("a close frame");
    assert_eq!(close.code, CloseCode::Size);
    assert_eq!(u16::from(close.code), 1009);
    assert_eq!(close.reason.as_str(), "message too large");
    assert_eq!(texts, [] as [&str; 0]);
    // the peer gone, the server ends at once (it waits `CLOSE_WAIT` for one that stays)
    drop(peer);
    let ended = served.await.unwrap();
    assert!(
        matches!(&ended, Err(ServeError::Transport(e)) if e.message().contains("too long")),
        "{ended:?}"
    );
}

/// H: a little over the limit (under twice): the frame reaches `serve`, which says why in the
/// protocol's closing message, as in 0.5.0, and now in a close frame too.
#[tokio::test(flavor = "multi_thread")]
async fn a_frame_a_little_over_the_limit_ends_with_the_reason_and_a_close_frame() {
    let (url, served) = server(Limits::default()).await;
    let mut peer = raw_peer(&url).await;
    let bytes = (1 << 20) + 1000;
    peer.send(Message::text(request_of(bytes))).await.unwrap();
    let (texts, close, error) = until_the_end(&mut peer).await;
    assert!(error.is_none(), "no reset: {error:?}");
    let reason = format!("a message of {bytes} bytes is over the limit of 1048576");
    assert_eq!(texts, [format!(r#"{{"closing":"{reason}"}}"#)]);
    let close = close.expect("a close frame");
    assert_eq!(
        (u16::from(close.code), close.reason.as_str()),
        (1009, reason.as_str())
    );
    let ended = served.await.unwrap();
    assert!(
        matches!(ended, Err(ServeError::MessageTooLarge { bytes: b, limit: 1048576 }) if b == bytes),
        "{ended:?}"
    );
}

/// H: a binary frame (the protocol is text): a close frame 1003, then the end.
#[tokio::test(flavor = "multi_thread")]
async fn a_binary_frame_ends_with_a_close_frame() {
    let (url, served) = server(Limits::default()).await;
    let mut peer = raw_peer(&url).await;
    peer.send(Message::binary(vec![1u8, 2, 3])).await.unwrap();
    let (texts, close, error) = until_the_end(&mut peer).await;
    assert!(error.is_none(), "no reset: {error:?}");
    let close = close.expect("a close frame");
    assert_eq!(close.code, CloseCode::Unsupported);
    assert_eq!(u16::from(close.code), 1003);
    assert_eq!(
        close.reason.as_str(),
        "a binary message: the protocol is text"
    );
    assert_eq!(texts, [] as [&str; 0]);
    let ended = served.await.unwrap();
    assert!(
        matches!(&ended, Err(ServeError::Transport(e)) if e.message() == "a binary message: the protocol is text"),
        "{ended:?}"
    );
}

/// 0.5.0's transport, as it read the wire: a close frame (whatever it carries) and a reset
/// without one are the end, anything else an error.
async fn recv_as_0_5_0(socket: &mut Raw) -> Result<Option<String>, String> {
    use tokio_tungstenite::tungstenite::error::ProtocolError;
    loop {
        match socket.next().await {
            None
            | Some(Ok(Message::Close(_)))
            | Some(Err(
                WsError::ConnectionClosed
                | WsError::AlreadyClosed
                | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake),
            )) => return Ok(None),
            Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
            Some(Ok(Message::Binary(_))) => return Err("a binary message".into()),
            Some(Ok(_)) => continue,
            Some(Err(error)) => return Err(error.to_string()),
        }
    }
}

/// A 0.5.0 client on a 0.5.1 service: the new close frames read as the end of the connection,
/// which is what 0.5.0 made of the reset (`"the server closed the connection"`).
#[tokio::test(flavor = "multi_thread")]
async fn a_0_5_0_client_reads_the_close_frames_as_the_end() {
    for frame in [
        Message::text(request_of(5_000_000)),
        Message::text(request_of((1 << 20) + 1000)),
        Message::binary(vec![1u8, 2, 3]),
    ] {
        let (url, _served) = server(Limits::default()).await;
        let mut peer = raw_peer(&url).await;
        let over = frame.len() > 2 << 20;
        peer.send(frame).await.unwrap();
        let mut texts = Vec::new();
        while let Some(text) = recv_as_0_5_0(&mut peer).await.expect("no error") {
            texts.push(text);
        }
        // only the protocol's own closing message, where 0.5.0's `serve` sent it too
        assert!(texts.len() <= 1 && texts.iter().all(|t| t.starts_with(r#"{"closing""#)));
        assert!(!over || texts.is_empty());
    }
}

/// A server that greets as protocol 1 and then ends the connection as `end` says.
async fn ending_server(end: Option<CloseFrame>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
        let hello = socket.next().await.unwrap().unwrap();
        assert!(hello.to_text().unwrap().starts_with(r#"{"hello""#));
        let welcome = format!(r#"{{"welcome":{{"protocol":1,"schema":"{SCHEMA}"}}}}"#);
        socket.send(Message::text(welcome)).await.unwrap();
        // the first request ends the session
        let _request = socket.next().await;
        match end {
            Some(frame) => {
                socket.close(Some(frame)).await.unwrap();
                // the closing handshake, to its end
                while let Some(Ok(_)) = socket.next().await {}
            }
            // a network loss, or a 0.5.0 server refusing a frame: the connection dropped
            None => drop(socket),
        }
    });
    url
}

async fn remote(url: &str) -> (RemoteStore, tokio::task::JoinHandle<Result<(), StoreError>>) {
    let transport = connect(url, []).await.unwrap();
    let (store, driver) = RemoteStore::connect(transport, SCHEMA).await.unwrap();
    (store, tokio::spawn(driver))
}

/// L: the application's server ends a session with its own close code. The call fails as in
/// 0.5.0 (`Unavailable`, the same text); the store now says with what the connection was closed.
#[tokio::test(flavor = "multi_thread")]
async fn the_close_code_reaches_the_client() {
    let url = ending_server(Some(CloseFrame {
        code: CloseCode::from(4401),
        reason: "session ended".into(),
    }))
    .await;
    let (store, driver) = remote(&url).await;
    assert_eq!(store.closed_with(), None, "open");
    let unavailable = StoreError::Unavailable("the server closed the connection".into());
    let answer = store.count(Query::<Book>::all()).await;
    assert_eq!(answer, Err(unavailable.clone()));
    assert_eq!(driver.await.unwrap(), Err(unavailable.clone()));
    let closed = store.closed_with().expect("a close frame");
    assert_eq!(closed.close_code(), Some(4401));
    assert_eq!(closed.close_reason(), Some("session ended"));
    assert_eq!(closed, TransportError::closed(4401, "session ended"));
    assert_eq!(closed.to_string(), "closed with code 4401: session ended");
    // a clone of the store, and a later call: the same
    let again = store.clone();
    assert_eq!(again.count(Query::<Book>::all()).await, Err(unavailable));
    assert_eq!(again.closed_with(), Some(closed));
}

/// L: a network loss carries no close frame, and neither does a 0.5.0 server refusing a frame
/// (a 0.5.1 client on a 0.5.0 service): unavailable as before, no code.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_connection_has_no_close_code() {
    let url = ending_server(None).await;
    let (store, driver) = remote(&url).await;
    let answer = store.count(Query::<Book>::all()).await;
    assert!(
        matches!(answer, Err(StoreError::Unavailable(_))),
        "{answer:?}"
    );
    assert!(matches!(
        driver.await.unwrap(),
        Err(StoreError::Unavailable(_))
    ));
    assert_eq!(store.closed_with(), None);
}

/// L and H together: a typed client whose request is over the service's limit learns why.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_over_the_limit_learns_the_code() {
    let (url, _served) = server(Limits::default()).await;
    let (store, driver) = remote(&url).await;
    let new = library::row(serde_json::json!({"slug": "x".repeat(5_000_000)}));
    let answer = store.insert::<Tag>(new).await;
    assert_eq!(
        answer,
        Err(StoreError::Unavailable(
            "the server closed the connection".into()
        ))
    );
    assert!(driver.await.unwrap().is_err());
    let closed = store.closed_with().expect("a close frame");
    assert_eq!(closed.close_code(), Some(1009));
    assert_eq!(closed.close_reason(), Some("message too large"));
}

#[test]
fn a_transport_error_may_carry_a_close_frame() {
    let plain = TransportError::new("connection reset");
    assert_eq!((plain.close_code(), plain.close_reason()), (None, None));
    assert_eq!(plain.message(), "connection reset");
    let closed = TransportError::closed(1001, "");
    assert_eq!(
        (closed.close_code(), closed.close_reason()),
        (Some(1001), Some(""))
    );
    assert_eq!(closed.message(), "closed with code 1001");
    assert_ne!(closed, TransportError::new("closed with code 1001"));
}

/// A server that selects one of the subprotocols it knows, then serves; what the client offered.
async fn selecting_server(
    known: &'static [&'static str],
) -> (String, tokio::task::JoinHandle<Vec<String>>) {
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    let offered = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut offered = Vec::new();
        let select = |request: &Request, mut response: Response| {
            let header = request.headers().get("sec-websocket-protocol");
            offered = header
                .and_then(|v| v.to_str().ok())
                .map(|v| v.split(',').map(|p| p.trim().to_owned()).collect())
                .unwrap_or_default();
            if let Some(chosen) = offered.iter().find(|p| known.contains(&p.as_str())) {
                response
                    .headers_mut()
                    .insert("sec-websocket-protocol", chosen.parse().unwrap());
            }
            Ok(response)
        };
        let socket = tokio_tungstenite::accept_hdr_async(stream, select)
            .await
            .unwrap();
        let socket = django_orm_bridge::remote::tokio::WebSocket::from_stream(socket);
        let store = Arc::new(library::store());
        let policy = Policy::<()>::allow_all(&Models, &METAS);
        let _ = serve(socket, &*store, &Models, &policy, (), Limits::default()).await;
        offered
    });
    (url, offered)
}

/// A: the client offers subprotocols (a token among them, as a browser front must: it sets no
/// header) and learns the one the server selected.
#[tokio::test(flavor = "multi_thread")]
async fn the_client_opens_with_subprotocols_and_learns_the_selected_one() {
    let (url, offered) = selecting_server(&["bridge.v1"]).await;
    let transport =
        connect_with_protocols(&url, [("x-trace", "t1")], ["bridge.v1", "token.abc123"])
            .await
            .unwrap();
    assert_eq!(transport.protocol(), Some("bridge.v1"));
    let (store, driver) = RemoteStore::connect(transport, SCHEMA).await.unwrap();
    let driver = tokio::spawn(driver);
    assert_eq!(store.count(Query::<Author>::all()).await, Ok(3));
    drop(store);
    assert_eq!(driver.await.unwrap(), Ok(()));
    assert_eq!(offered.await.unwrap(), ["bridge.v1", "token.abc123"]);

    // `connect` as before: no subprotocol offered, none selected
    let (url, offered) = selecting_server(&["bridge.v1"]).await;
    let mut transport = connect(&url, [("authorization", "Bearer t")])
        .await
        .unwrap();
    assert_eq!(transport.protocol(), None);
    transport.close().await;
    assert_eq!(offered.await.unwrap(), [] as [&str; 0]);
}

/// A message a little over the limit: `serve` says why in its closing message and then in the
/// close frame; the client reads on to the frame, so the code is there when the call fails.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_a_little_over_the_limit_learns_the_code_too() {
    let (url, _served) = server(Limits::default()).await;
    let (store, driver) = remote(&url).await;
    let new = library::row(serde_json::json!({"slug": "x".repeat((1 << 20) + 1000)}));
    let answer = store.insert::<Tag>(new).await;
    let Err(StoreError::Unavailable(why)) = &answer else {
        panic!("{answer:?}");
    };
    assert!(
        why.starts_with("the server closed the connection: a message of ")
            && why.ends_with(" bytes is over the limit of 1048576"),
        "{why}"
    );
    assert!(driver.await.unwrap().is_err());
    let closed = store
        .closed_with()
        .expect("the close frame after the closing message");
    assert_eq!(closed.close_code(), Some(1009));
    assert_eq!(
        closed.close_reason(),
        why.strip_prefix("the server closed the connection: ")
    );
}

/// A server that selects none of the offered subprotocols (one that does not know them: any
/// `accept`, any 0.5.0 service) fails the client's handshake, as it fails a browser's; the error
/// quotes no protocol (one may be a token).
#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_selects_no_subprotocol_fails_the_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = django_orm_bridge::remote::tokio::accept(stream).await;
    });
    let refused = connect_with_protocols(&url, [], ["bridge.v1", "token.abc123"]).await;
    let error = refused.expect_err("no subprotocol selected");
    assert_eq!(
        error.message(),
        "WebSocket protocol error: SubProtocol error: Server sent no subprotocol"
    );
    assert!(!error.message().contains("abc123") && error.close_code().is_none());
}

// --- a session that ends under `serve`, as docs/remote.md shows it ---------------------------------

/// A transport that ends when the caller's session does, and says so with a close code: `serve`
/// owns the transport, so the session's end reaches the connection through it.
struct UntilSessionEnds<T> {
    inner: T,
    /// Set to true when the session ends (logout, expiry, a changed password).
    ended: tokio::sync::watch::Receiver<bool>,
}

impl<T: Transport> Transport for UntilSessionEnds<T> {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        self.inner.send(text).await
    }

    // cancel-safe as the transport inside is: the next message, or the session's end
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        let ended = async {
            let _ = self.ended.wait_for(|ended| *ended).await;
        };
        tokio::select! {
            message = self.inner.recv() => message,
            () = ended => {
                // the application's own code (4000 to 4999): the front signs in again
                self.inner.close_with(4401, "session ended").await;
                Ok(None)
            }
        }
    }

    async fn close(&mut self) {
        self.inner.close().await
    }

    async fn close_with(&mut self, code: u16, reason: &str) {
        self.inner.close_with(code, reason).await
    }

    fn closed_with(&self) -> Option<TransportError> {
        self.inner.closed_with()
    }
}

/// The recipe run: the service ends a session while `serve` holds the connection; `serve` ends in
/// order, and the client's store says the session ended (4401), not that the network failed.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_ended_under_serve_reaches_the_client_as_its_close_code() {
    let (end, ended) = tokio::sync::watch::channel(false);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    let served = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let inner = django_orm_bridge::remote::tokio::accept(stream)
            .await
            .unwrap();
        let transport = UntilSessionEnds { inner, ended };
        let store = library::store();
        let policy = Policy::<()>::allow_all(&Models, &METAS);
        serve(transport, &store, &Models, &policy, (), Limits::default()).await
    });
    let (store, driver) = remote(&url).await;
    assert_eq!(store.count(Query::<Author>::all()).await, Ok(3));
    assert_eq!(store.closed_with(), None);

    end.send(true).unwrap();
    let unavailable = StoreError::Unavailable("the server closed the connection".into());
    assert_eq!(driver.await.unwrap(), Err(unavailable.clone()));
    assert_eq!(store.count(Query::<Author>::all()).await, Err(unavailable));
    assert_eq!(
        store.closed_with(),
        Some(TransportError::closed(4401, "session ended"))
    );
    let ended = served.await.unwrap();
    assert!(
        ended.is_ok(),
        "serve ends as when the client closed: {ended:?}"
    );
}
