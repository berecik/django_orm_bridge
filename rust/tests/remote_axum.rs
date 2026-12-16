//! The axum adapter of `docs/remote.md`, compiled and run: an axum route upgrades to a WebSocket
//! (after checking the caller's token), adapts it to `Transport` in a few lines, and serves the
//! models on it; a `RemoteStore` connects with `remote::tokio::connect` over localhost. The
//! support crate has no axum dependency: the adapter is the application's (axum is a
//! dev-dependency, for this test only).

#![cfg(feature = "remote-tokio")]

mod library;

use std::sync::{Arc, LazyLock};

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use django_orm_bridge::remote::transport::{Transport, TransportError};
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{MemoryStore, ModelMeta, Q, Query};
use library::{Author, Book, BookTags, Tag, book};

// --- the adapter, as docs/remote.md shows it ------------------------------------------------------

/// axum's WebSocket as a `Transport`.
struct Axum(WebSocket);

impl Transport for Axum {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let sent = self.0.send(Message::Text(text.into())).await;
        sent.map_err(|e| TransportError::new(e.to_string()))
    }

    // cancel-safe: one `recv` of the socket per step
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        loop {
            match self.0.recv().await {
                None | Some(Ok(Message::Close(_))) => return Ok(None),
                Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
                Some(Ok(Message::Binary(_))) => {
                    self.close_with(1003, "a binary message").await;
                    return Err(TransportError::new("a binary message"));
                }
                Some(Ok(_)) => continue, // ping, pong
                Some(Err(e)) => {
                    // a message over the WebSocket's own limit: the peer is told why
                    if e.to_string().contains("too long") {
                        self.close_with(1009, "message too large").await;
                    }
                    return Err(TransportError::new(e.to_string()));
                }
            }
        }
    }

    async fn close(&mut self) {
        let _ = self.0.send(Message::Close(None)).await;
    }

    // a close frame with the code (`serve`: 1009 for a message over its limit), then the peer's
    // own close, so the connection ends by the closing handshake
    async fn close_with(&mut self, code: u16, reason: &str) {
        let reason = reason.chars().take(100).collect::<String>().into();
        let frame = CloseFrame { code, reason };
        if self.0.send(Message::Close(Some(frame))).await.is_ok() {
            let closed = async { while let Some(Ok(_)) = self.0.recv().await {} };
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), closed).await;
        }
    }
}

/// `GET /data`: the caller is checked on the upgrade request, then served on the WebSocket.
async fn data(ws: WebSocketUpgrade, headers: HeaderMap, State(app): State<Arc<App>>) -> Response {
    let token = headers.get("authorization").and_then(|v| v.to_str().ok());
    let Some(caller) = token.and_then(|t| app.caller(t)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let limits = Limits::default();
    ws.max_message_size(2 * limits.message_bytes)
        .on_upgrade(move |socket| async move {
            let (store, policy) = (&app.store, &app.policy);
            let served = serve(Axum(socket), store, &Models, policy, caller, limits);
            if let Err(error) = served.await {
                eprintln!("a connection ended: {error}");
            }
        })
}

// --- the application around it -------------------------------------------------------------------

/// What the server holds: the store, the policy, and how a token names a caller.
struct App {
    store: MemoryStore,
    policy: Policy<Caller>,
}

struct Caller {
    author: i64,
}

impl App {
    fn caller(&self, token: &str) -> Option<Caller> {
        let author = token.strip_prefix("Bearer author-")?.parse().ok()?;
        Some(Caller { author })
    }
}

static METAS: LazyLock<Vec<&'static ModelMeta>> =
    LazyLock::new(|| library::REGISTRY.iter().collect());

/// The models of the test library, as a generated crate's `remote::Models`.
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
        "library-axum"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        library::REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        &METAS
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_store_through_axum() {
    let app = Arc::new(App {
        store: library::store(),
        policy: Policy::deny_all()
            .read::<Author, _>(|_| Some(Q::all()))
            .read::<Book, _>(|c: &Caller| Some(book::AUTHOR_ID.exact(c.author))),
    });
    let router = Router::new().route("/data", get(data)).with_state(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });

    // no token: no WebSocket
    let refused = django_orm_bridge::remote::tokio::connect(&url, []).await;
    assert!(refused.unwrap_err().message().contains("401"));

    let transport =
        django_orm_bridge::remote::tokio::connect(&url, [("Authorization", "Bearer author-2")])
            .await
            .unwrap();
    let (store, driver) = RemoteStore::connect(transport, "library-axum")
        .await
        .unwrap();
    tokio::spawn(driver);
    let books: Vec<Book> = django_orm_bridge::Store::list(&store, Query::all())
        .await
        .unwrap();
    let mut ids: Vec<i64> = books.iter().map(|b| b.id).collect();
    ids.sort();
    assert_eq!(ids, [3, 4]); // author 2's books only
    let authors = django_orm_bridge::Store::count(&store, Query::<Author>::all()).await;
    assert_eq!(authors.unwrap(), 3);
    // a model the policy does not name
    let tags = django_orm_bridge::Store::count(&store, Query::<Tag>::all()).await;
    assert_eq!(
        tags.unwrap_err(),
        django_orm_bridge::StoreError::Refused("library.Tag: not allowed".into())
    );
}

/// 0.5.1 (H) through the adapter: a binary frame, a message a little over `serve`'s limit and one
/// over the WebSocket's own each end with a close frame carrying a code, never a reset.
#[tokio::test(flavor = "multi_thread")]
async fn a_frame_the_adapter_will_not_read_ends_with_a_close_frame() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message as Frame;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;

    let app = Arc::new(App {
        store: library::store(),
        policy: Policy::deny_all().read::<Author, _>(|_| Some(Q::all())),
    });
    let router = Router::new().route("/data", get(data)).with_state(app);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/data", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });

    let text = |bytes: usize| Frame::text("x".repeat(bytes));
    let closing = |bytes: usize| {
        format!(r#"{{"closing":"a message of {bytes} bytes is over the limit of 1048576"}}"#)
    };
    let cases = [
        (Frame::binary(vec![1u8, 2, 3]), 1003, None),
        (
            text((1 << 20) + 1000),
            1009,
            Some(closing((1 << 20) + 1000)),
        ),
        (text(5_000_000), 1009, None),
    ];
    for (frame, code, said) in cases {
        let mut request = url.as_str().into_client_request().unwrap();
        let token = "Bearer author-2".parse().unwrap();
        request.headers_mut().insert("authorization", token);
        let (mut peer, _) = tokio_tungstenite::connect_async(request).await.unwrap();
        let hello = r#"{"hello":{"protocol":1,"schema":"library-axum"}}"#;
        peer.send(Frame::text(hello)).await.unwrap();
        peer.next().await.unwrap().unwrap();
        peer.send(frame).await.expect("the frame is taken");
        let (mut texts, mut close) = (Vec::new(), None);
        while let Some(next) = peer.next().await {
            match next.expect("no reset") {
                Frame::Text(text) => texts.push(text.to_string()),
                Frame::Close(frame) => close = frame,
                _ => {}
            }
        }
        assert_eq!(texts, Vec::from_iter(said), "{code}");
        let close = close.expect("a close frame");
        assert_eq!(u16::from(close.code), code);
        assert!(!close.reason.is_empty() && close.reason.len() <= 123);
    }
}
