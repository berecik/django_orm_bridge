//! The browser front of `rust/tests/web/run.mjs`: the example library's models on a `RemoteStore`
//! whose transport is the browser's WebSocket (`django_orm_bridge::remote::web`), against the
//! example's server (`examples/library/app/src/bin/server.rs`). `run(url)` gives the lines of
//! what happened, which the runner compares with what it expects.

use django_orm_bridge::remote::RemoteStore;
use django_orm_bridge::remote::web::{self, WebSocket};
use django_orm_bridge::types::Decimal;
use django_orm_bridge::{Store, StoreError};
use library_models::library::{author, book};
use library_models::remote::SCHEMA;
use wasm_bindgen::prelude::*;

/// A store on `transport`, its driver on the page's event loop.
async fn store_on(transport: WebSocket) -> Result<RemoteStore, StoreError> {
    let (store, driver) = RemoteStore::connect(transport, SCHEMA).await?;
    wasm_bindgen_futures::spawn_local(async move {
        let _ = driver.await;
    });
    Ok(store)
}

fn offered(token: &str) -> [String; 2] {
    ["library.v1".to_owned(), format!("bearer.{token}")]
}

fn text<E: std::fmt::Display>(error: E) -> JsValue {
    JsValue::from_str(&error.to_string())
}

/// Everything, against the server at `url`; the lines of what happened, one per step.
#[wasm_bindgen]
pub async fn run(url: String) -> Result<String, JsValue> {
    let mut lines = Vec::new();

    // A: opened with subprotocols (the token among them); the one the server selected
    let transport = web::connect_with_protocols(&url, &offered("lem"))
        .await
        .map_err(text)?;
    lines.push(format!("selected: {:?}", transport.protocol()));
    let store = store_on(transport).await.map_err(text)?;
    lines.push("RemoteStore: connected as Stanisław Lem".to_owned());

    // a query
    let cheap = book::Model::objects(&store)
        .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
        .order_by([book::fields::PUBLISHED.desc()])
        .to_vec()
        .await
        .map_err(text)?;
    let titles: Vec<&str> = cheap.iter().map(|b| b.title.as_str()).collect();
    lines.push(format!("Books under 20.00, newest first: {}", titles.join(", ")));
    let lem = author::Model::objects(&store)
        .get(author::fields::NAME.startswith("Stanis"))
        .await
        .map_err(text)?;
    let le_guin = author::Model::objects(&store)
        .get(author::fields::NAME.startswith("Ursula"))
        .await
        .map_err(text)?;

    // an insert
    let made = book::Model::objects(&store)
        .create(book::New {
            id: None,
            author_id: lem.id,
            title: "The Cyberiad".into(),
            subtitle: None,
            price: Decimal::new(1450, 2),
            published: None,
        })
        .await
        .map_err(text)?;
    lines.push(format!("Created: {} | {}", made.title, made.price));

    // a refusal: the book would leave the caller's rows
    let moved = store
        .update::<book::Model>(
            made.id,
            book::Changes {
                author_id: Some(le_guin.id),
                ..Default::default()
            },
        )
        .await;
    lines.push(match moved {
        Err(StoreError::Refused(why)) => format!("Moving it to {}: refused ({why})", le_guin.name),
        other => format!("Moving it: expected a refusal, got {other:?}"),
    });
    // and one the policy has no rule for
    let deleted = store.delete::<author::Model>(lem.id).await;
    lines.push(match deleted {
        Err(StoreError::Refused(why)) => format!("Deleting an author: refused ({why})"),
        other => format!("Deleting an author: expected a refusal, got {other:?}"),
    });
    let gone = made.delete(&store).await.map_err(text)?;
    lines.push(format!("Deleted: {} row", gone.total));
    lines.push(format!("closed with: {:?}", store.closed_with()));

    // L and H: a request over the server's limit; the close frame's code reaches the page
    let huge = book::New {
        id: None,
        author_id: lem.id,
        title: "x".repeat(3_000_000),
        subtitle: None,
        price: Decimal::new(100, 2),
        published: None,
    };
    let answer = book::Model::objects(&store).create(huge).await;
    lines.push(format!("3 MB in one request: {:?}", answer.err()));
    let closed = store.closed_with();
    lines.push(format!(
        "closed with: {:?} {:?}",
        closed.as_ref().and_then(|c| c.close_code()),
        closed.as_ref().and_then(|c| c.close_reason())
    ));

    // an unknown token among the subprotocols, and none at all (`connect`): no WebSocket; the
    // error does not quote the protocols
    let refused = web::connect_with_protocols(&url, &offered("nobody")).await;
    lines.push(format!("A wrong token: {:?}", refused.err().map(|e| e.to_string())));
    let refused = web::connect(&url).await;
    lines.push(format!("No token: {:?}", refused.err().map(|e| e.to_string())));

    // A: a socket the page made itself
    let protocols = js_sys::Array::new();
    for protocol in offered("le-guin") {
        protocols.push(&JsValue::from_str(&protocol));
    }
    let socket = web_sys::WebSocket::new_with_str_sequence(&url, &protocols)?;
    let transport = web::from_socket(socket).await.map_err(text)?;
    lines.push(format!("from a socket of the page: {:?}", transport.protocol()));
    let store = store_on(transport).await.map_err(text)?;
    let books = store
        .count(django_orm_bridge::Query::<book::Model>::all())
        .await
        .map_err(text)?;
    lines.push(format!("Books now: {books}"));
    Ok(lines.join("\n"))
}
