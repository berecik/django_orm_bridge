//! The data API's server: the library's models on PostgreSQL (`DATABASE_URL`), served over a
//! WebSocket under a policy. A client holds a `RemoteStore` and uses the same models
//! (`src/bin/client.rs`).
//!
//! `DATABASE_URL=postgres://... cargo run --features remote --bin server [-- 127.0.0.1:8765]`
//!
//! The caller is an author, known from the token on the upgrade request (the `Authorization`
//! header, or for a front in a browser, which sets none, a subprotocol `bearer.<token>`); the
//! policy lets every author read the catalogue and write their own books only.

use std::sync::Arc;

use django_orm_bridge::remote::tokio::WebSocket;
use django_orm_bridge::remote::{Limits, Policy, serve};
use django_orm_bridge::{Q, SeaOrmStore};
use library_models::library::{author, book, tag};
use library_models::remote::Models;
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

/// The subprotocol a browser front offers beside its token, and the server selects.
const PROTOCOL: &str = "library.v1";

/// Who is on the other end of a connection: what the policy's rules read.
struct Caller {
    author: i64,
}

/// The tokens of the example: an application checks its own sessions here.
fn caller(token: &str) -> Option<Caller> {
    match token {
        "le-guin" => Some(Caller { author: 1 }),
        "lem" => Some(Caller { author: 2 }),
        _ => None,
    }
}

/// Every author reads the catalogue; an author writes their own books, and only those. A book's
/// key is the database's (an `AutoField`): a client may not choose it, by default.
fn policy() -> Policy<Caller> {
    let own = |me: &Caller| Some(book::fields::AUTHOR_ID.exact(me.author));
    Policy::deny_all()
        .read::<author::Model, _>(|_| Some(Q::all()))
        .read::<book::Model, _>(|_| Some(Q::all()))
        .read::<tag::Model, _>(|_| Some(Q::all()))
        .expression::<author::Model>("book_count")
        .insert::<book::Model, _>(own)
        .update::<book::Model, _>(own)
        .delete::<book::Model, _>(own)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL").map_err(|_| "set DATABASE_URL")?;
    let address = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "127.0.0.1:8765".to_owned());
    let db = sea_orm::Database::connect(url.as_str()).await?;
    django_orm_bridge::ensure_schema(&db, &library_models::SCHEMA_VERSION).await?;
    let store = Arc::new(SeaOrmStore::new(db));
    let policy = Arc::new(policy());

    let listener = TcpListener::bind(&address).await?;
    println!("Serving the library on ws://{}", listener.local_addr()?);
    loop {
        let (stream, _) = listener.accept().await?;
        let (store, policy) = (store.clone(), policy.clone());
        tokio::spawn(async move {
            // the token is checked on the upgrade request: no token, no WebSocket
            let mut found = None;
            let check = |request: &Request, mut response: Response| {
                let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok());
                // a browser sets no header on a WebSocket: a front there offers the subprotocols
                // `library.v1` and `bearer.<token>`, and the server selects the first
                let offered = header("sec-websocket-protocol").unwrap_or_default();
                let mut offered = offered.split(',').map(str::trim);
                let token = header("authorization")
                    .and_then(|v| v.strip_prefix("Bearer "))
                    .or_else(|| offered.clone().find_map(|p| p.strip_prefix("bearer.")));
                found = token.and_then(caller);
                if found.is_some() {
                    if offered.any(|p| p == PROTOCOL) {
                        let selected = HeaderValue::from_static(PROTOCOL);
                        response
                            .headers_mut()
                            .insert("sec-websocket-protocol", selected);
                    }
                    Ok(response)
                } else {
                    let mut refused = ErrorResponse::new(Some("unknown token".to_owned()));
                    *refused.status_mut() = StatusCode::UNAUTHORIZED;
                    Err(refused)
                }
            };
            // frames up to twice the message limit reach `serve`, which closes with the reason
            let limits = Limits::default();
            let config = WebSocketConfig::default()
                .max_message_size(Some(2 * limits.message_bytes))
                .max_frame_size(Some(2 * limits.message_bytes));
            let Ok(socket) =
                tokio_tungstenite::accept_hdr_async_with_config(stream, check, Some(config)).await
            else {
                return;
            };
            let Some(me) = found else { return };
            let transport = WebSocket::from_stream(socket);
            if let Err(error) = serve(transport, &*store, &Models, &*policy, me, limits).await {
                eprintln!("a connection ended: {error}");
            }
        });
    }
}
