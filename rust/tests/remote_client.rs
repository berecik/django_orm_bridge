//! `RemoteStore` (feature `remote`) over the loopback, against a scripted peer: the handshake,
//! one request per `Store` method, answers matched by id in any order, the timeout, a closed
//! connection, no request left behind (a dropped call, a timeout, a closed transport), and secret
//! fields, which never leave the process.

#![cfg(feature = "remote")]

mod library;

use std::time::Duration;

use django_orm_bridge::remote::RemoteStore;
use django_orm_bridge::remote::transport::{Loopback, Transport, loopback};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Deleted, ExpressionMeta, Field, FieldKind, FieldMeta, Query,
    QueryError, RelationMeta, Store, StoreError,
};
use library::{Book, book};
use serde_json::{Map, Value, json};

const SCHEMA: &str = "0123abcd";

/// The peer's side: the next message as JSON.
async fn next(peer: &mut Loopback) -> Value {
    let text = peer.recv().await.unwrap().expect("a message");
    serde_json::from_str(&text).unwrap()
}

async fn send(peer: &mut Loopback, value: Value) {
    peer.send(value.to_string()).await.unwrap();
}

/// The peer reads the hello and welcomes the client.
async fn welcome(peer: &mut Loopback) {
    assert_eq!(
        next(peer).await,
        json!({"hello": {"protocol": 1, "schema": SCHEMA}})
    );
    send(peer, json!({"welcome": {"protocol": 1, "schema": SCHEMA}})).await;
}

/// A store connected to a scripted peer, its driver spawned.
async fn connected() -> (
    RemoteStore,
    Loopback,
    tokio::task::JoinHandle<Result<(), StoreError>>,
) {
    let (client, mut peer) = loopback();
    let (store, driver) = RemoteStore::new(client, SCHEMA);
    let driver = tokio::spawn(driver);
    welcome(&mut peer).await;
    (store, peer, driver)
}

/// The next request, its id taken out.
async fn request(peer: &mut Loopback) -> (u64, Value) {
    let mut message = next(peer).await;
    let id = message
        .as_object_mut()
        .unwrap()
        .remove("id")
        .unwrap()
        .as_u64()
        .unwrap();
    (id, message)
}

async fn answer(peer: &mut Loopback, id: u64, ok: Value) {
    send(peer, json!({"id": id, "ok": ok})).await;
}

fn book_json(id: i64, title: &str) -> Value {
    json!({"id": id, "author_id": 1, "title": title, "pages": null, "price": null})
}

fn a_book(id: i64, title: &str) -> Book {
    serde_json::from_value(book_json(id, title)).unwrap()
}

fn row(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_store_method_is_one_request() {
    let (store, mut peer, _driver) = connected().await;
    let peer = &mut peer;
    let books = || Query::<Book>::all();

    // get
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, op) = request(peer).await;
        assert_eq!(op, json!({"op": "get", "model": "library.Book", "pk": 1}));
        answer(peer, id, json!({"row": book_json(1, "Earthsea")})).await;
    });
    assert_eq!(got.unwrap(), Some(a_book(1, "Earthsea")));
    let (got, ()) = tokio::join!(store.get::<Book>(9), async {
        let (id, _) = request(peer).await;
        answer(peer, id, json!({"row": null})).await;
    });
    assert_eq!(got.unwrap(), None);

    // list, count: the query's JSON form
    let query = books()
        .filter(book::PAGES.gt(60))
        .unwrap()
        .order_by([book::TITLE.asc()])
        .unwrap()
        .slice(0, Some(10));
    let (got, ()) = tokio::join!(store.list(query.clone()), async {
        let (id, op) = request(peer).await;
        assert_eq!(
            op,
            json!({"op": "list", "model": "library.Book", "query": {
                "filter": {"lookup": {"field": "pages", "op": "gt", "value": 60}},
                "order": [{"field": {"name": "title", "desc": false}}],
                "limit": 10
            }})
        );
        answer(
            peer,
            id,
            json!({"rows": [book_json(2, "A"), book_json(1, "B")]}),
        )
        .await;
    });
    assert_eq!(got.unwrap(), [a_book(2, "A"), a_book(1, "B")]);
    let (got, ()) = tokio::join!(store.count(books()), async {
        let (id, op) = request(peer).await;
        assert_eq!(
            op,
            json!({"op": "count", "model": "library.Book", "query": {}})
        );
        answer(peer, id, json!({"count": 4})).await;
    });
    assert_eq!(got.unwrap(), 4);

    // insert, update, save: the row as stored
    let new = row(json!({"author_id": 1, "title": "New"}));
    let (got, ()) = tokio::join!(store.insert::<Book>(new), async {
        let (id, op) = request(peer).await;
        assert_eq!(
            op,
            json!({"op": "insert", "model": "library.Book", "new": {"author_id": 1, "title": "New"}})
        );
        answer(peer, id, json!({"row": book_json(5, "New")})).await;
    });
    assert_eq!(got.unwrap(), a_book(5, "New"));
    let (got, ()) = tokio::join!(
        store.update::<Book>(5, row(json!({"title": "Renamed"}))),
        async {
            let (id, op) = request(peer).await;
            assert_eq!(
                op,
                json!({"op": "update", "model": "library.Book", "pk": 5, "changes": {"title": "Renamed"}})
            );
            answer(peer, id, json!({"row": book_json(5, "Renamed")})).await;
        }
    );
    assert_eq!(got.unwrap(), a_book(5, "Renamed"));
    let (got, ()) = tokio::join!(store.save(a_book(5, "Saved")), async {
        let (id, op) = request(peer).await;
        assert_eq!(
            op,
            json!({"op": "save", "model": "library.Book", "row": book_json(5, "Saved")})
        );
        answer(peer, id, json!({"row": book_json(5, "Saved")})).await;
    });
    assert_eq!(got.unwrap(), a_book(5, "Saved"));

    // delete, delete_where: what was deleted
    let deleted =
        json!({"deleted": {"total": 2, "by_model": [["library.Book", 1], ["library.Review", 1]]}});
    let expected = Deleted::from_counts([
        ("library.Book".to_owned(), 1),
        ("library.Review".to_owned(), 1),
    ]);
    let (got, ()) = tokio::join!(store.delete::<Book>(5), async {
        let (id, op) = request(peer).await;
        assert_eq!(
            op,
            json!({"op": "delete", "model": "library.Book", "pk": 5})
        );
        answer(peer, id, deleted.clone()).await;
    });
    assert_eq!(got.unwrap(), expected);
    let (got, ()) = tokio::join!(
        store.delete_where(books().filter(book::TITLE.exact("x")).unwrap()),
        async {
            let (id, op) = request(peer).await;
            assert_eq!(
                op,
                json!({"op": "delete_where", "model": "library.Book", "query":
                    {"filter": {"lookup": {"field": "title", "op": "exact", "value": "x"}}}})
            );
            answer(peer, id, deleted.clone()).await;
        }
    );
    assert_eq!(got.unwrap(), expected);

    // update_where: how many rows matched
    let (got, ()) = tokio::join!(
        store.update_where(books(), row(json!({"pages": 1}))),
        async {
            let (id, op) = request(peer).await;
            assert_eq!(
                op,
                json!({"op": "update_where", "model": "library.Book", "query": {}, "changes": {"pages": 1}})
            );
            answer(peer, id, json!({"count": 3})).await;
        }
    );
    assert_eq!(got.unwrap(), 3);

    // expression_values: keys read as the model's
    let (got, ()) = tokio::join!(
        store.expression_values::<library::Author>("book_count", vec![1, 2]),
        async {
            let (id, op) = request(peer).await;
            assert_eq!(
                op,
                json!({"op": "expression_values", "model": "library.Author", "name": "book_count", "pks": [1, 2]})
            );
            answer(peer, id, json!({"values": [[1, 3], [2, 0]]})).await;
        }
    );
    assert_eq!(got.unwrap(), [(1, json!(3)), (2, json!(0))]);
}

#[tokio::test]
async fn a_sliced_bulk_write_is_refused_locally() {
    let (store, mut peer, _driver) = connected().await;
    let sliced = Query::<Book>::all().slice(0, Some(1));
    let err = store
        .update_where(sliced.clone(), row(json!({"pages": 1})))
        .await
        .unwrap_err();
    assert_eq!(
        err,
        StoreError::Query(QueryError::Sliced(
            "Cannot update a query once a slice has been taken."
        ))
    );
    let err = store.delete_where(sliced).await.unwrap_err();
    assert_eq!(
        err,
        StoreError::Query(QueryError::Sliced(
            "Cannot use 'limit' or 'offset' with delete()."
        ))
    );
    // nothing was sent: the next message is the next call's
    let (got, ()) = tokio::join!(store.count(Query::<Book>::all()), async {
        let (id, op) = request(&mut peer).await;
        assert_eq!(op["op"], "count");
        answer(&mut peer, id, json!({"count": 0})).await;
    });
    assert_eq!(got.unwrap(), 0);
}

#[tokio::test]
async fn the_servers_errors_arrive_as_store_errors() {
    let (store, mut peer, _driver) = connected().await;
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        send(
            &mut peer,
            json!({"id": id, "error": {"kind": "does_not_exist", "model": "library.Book"}}),
        )
        .await;
    });
    assert_eq!(
        got.unwrap_err(),
        StoreError::DoesNotExist {
            model: "library.Book".into()
        }
    );
    let (got, ()) = tokio::join!(store.count(Query::<Book>::all()), async {
        let (id, _) = request(&mut peer).await;
        send(
            &mut peer,
            json!({"id": id, "error": {"kind": "backend", "request": id}}),
        )
        .await;
    });
    assert_eq!(
        got.unwrap_err(),
        StoreError::Backend("request 2 failed on the server".into())
    );
}

#[tokio::test]
async fn an_answer_that_does_not_read_fails_only_its_call() {
    let (store, mut peer, _driver) = connected().await;
    // the wrong kind of answer
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"count": 1})).await;
    });
    let err = got.unwrap_err();
    assert!(
        matches!(&err, StoreError::Backend(m) if m.contains("get") && m.contains("count")),
        "{err:?}"
    );
    // an answer that is not one of protocol 1
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"rowz": 1})).await;
    });
    assert!(matches!(got.unwrap_err(), StoreError::Backend(_)));
    // a row that is not the model's: the kind of value, never the value
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"row": {"id": "s3cr3t"}})).await;
    });
    let err = got.unwrap_err();
    assert!(
        matches!(&err, StoreError::Backend(m) if m.starts_with("library.Book") && !m.contains("s3cr3t")),
        "{err:?}"
    );
    // the connection is still there
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"row": null})).await;
    });
    assert_eq!(got.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn answers_are_matched_by_id_in_any_order() {
    let (store, mut peer, _driver) = connected().await;
    let calls = async {
        tokio::join!(
            store.get::<Book>(1),
            store.get::<Book>(2),
            store.count(Query::<Book>::all()),
        )
    };
    let peer_side = async {
        let mut requests = Vec::new();
        for _ in 0..3 {
            requests.push(request(&mut peer).await);
        }
        assert_eq!(store.in_flight(), 3);
        // answered in reverse order
        for (id, op) in requests.into_iter().rev() {
            let ok = match (op["op"].as_str().unwrap(), op.get("pk")) {
                ("get", Some(pk)) => {
                    let pk = pk.as_i64().unwrap();
                    json!({"row": book_json(pk, &format!("book {pk}"))})
                }
                ("count", None) => json!({"count": 7}),
                other => panic!("{other:?}"),
            };
            answer(&mut peer, id, ok).await;
        }
    };
    let ((one, two, count), ()) = tokio::join!(calls, peer_side);
    assert_eq!(one.unwrap(), Some(a_book(1, "book 1")));
    assert_eq!(two.unwrap(), Some(a_book(2, "book 2")));
    assert_eq!(count.unwrap(), 7);
    assert_eq!(store.in_flight(), 0);
}

#[tokio::test]
async fn a_call_times_out_and_leaves_nothing_behind() {
    let (store, mut peer, _driver) = connected().await;
    let store = store.with_timeout(Duration::from_millis(50));
    assert_eq!(store.timeout(), Duration::from_millis(50));
    let (got, (id, _)) = tokio::join!(store.get::<Book>(1), request(&mut peer));
    let err = got.unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("no answer")),
        "{err:?}"
    );
    assert_eq!(store.in_flight(), 0);
    // the late answer is dropped, and the connection still works
    answer(&mut peer, id, json!({"row": book_json(1, "late")})).await;
    let (got, ()) = tokio::join!(store.get::<Book>(2), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"row": book_json(2, "on time")})).await;
    });
    assert_eq!(got.unwrap(), Some(a_book(2, "on time")));
}

#[tokio::test]
async fn the_default_timeout_is_30_seconds() {
    let (client, _peer) = loopback();
    let (store, _driver) = RemoteStore::new(client, SCHEMA);
    assert_eq!(store.timeout(), Duration::from_secs(30));
}

#[tokio::test]
async fn a_dropped_call_leaves_nothing_behind() {
    let (store, mut peer, _driver) = connected().await;
    let call = tokio::spawn({
        let store = store.clone();
        async move { store.get::<Book>(1).await }
    });
    let (id, _) = request(&mut peer).await;
    assert_eq!(store.in_flight(), 1);
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    assert_eq!(store.in_flight(), 0);
    // its answer comes to nobody
    answer(&mut peer, id, json!({"row": null})).await;
    let (got, ()) = tokio::join!(store.count(Query::<Book>::all()), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"count": 1})).await;
    });
    assert_eq!(got.unwrap(), 1);
}

#[tokio::test]
async fn a_call_dropped_before_its_request_went_out_is_never_sent() {
    let (client, mut peer) = loopback();
    let (store, driver) = RemoteStore::new(client, SCHEMA);
    let _driver = tokio::spawn(driver);
    // queued until the server welcomes the client
    let call = tokio::spawn({
        let store = store.clone();
        async move { store.get::<Book>(1).await }
    });
    tokio::task::yield_now().await;
    assert_eq!(store.in_flight(), 1);
    call.abort();
    assert!(call.await.unwrap_err().is_cancelled());
    assert_eq!(store.in_flight(), 0);
    welcome(&mut peer).await;
    let (got, ()) = tokio::join!(store.count(Query::<Book>::all()), async {
        // the first request the server sees is the count
        let (id, op) = request(&mut peer).await;
        assert_eq!(op["op"], "count");
        answer(&mut peer, id, json!({"count": 2})).await;
    });
    assert_eq!(got.unwrap(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_closed_connection_fails_every_waiting_and_later_call() {
    let (store, mut peer, driver) = connected().await;
    let calls = async { tokio::join!(store.get::<Book>(1), store.count(Query::<Book>::all())) };
    let close = async {
        request(&mut peer).await;
        request(&mut peer).await;
        drop(peer);
    };
    let ((one, two), ()) = tokio::join!(calls, close);
    for err in [one.unwrap_err(), two.unwrap_err()] {
        assert!(matches!(err, StoreError::Unavailable(_)), "{err:?}");
    }
    assert_eq!(store.in_flight(), 0);
    let later = store.get::<Book>(1).await.unwrap_err();
    assert!(matches!(later, StoreError::Unavailable(_)), "{later:?}");
    let ended = driver.await.unwrap().unwrap_err();
    assert!(matches!(ended, StoreError::Unavailable(_)), "{ended:?}");
}

#[tokio::test]
async fn a_message_without_an_id_closes_the_connection() {
    let (store, mut peer, driver) = connected().await;
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        request(&mut peer).await;
        send(&mut peer, json!({"hello": "there"})).await;
    });
    let err = got.unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("protocol")),
        "{err:?}"
    );
    assert!(driver.await.unwrap().is_err());
    // the client hung up
    assert_eq!(peer.recv().await.unwrap(), None);
}

#[tokio::test]
async fn the_driver_ends_when_the_last_store_is_dropped() {
    let (store, mut peer, driver) = connected().await;
    let second = store.clone();
    drop(store);
    tokio::task::yield_now().await;
    assert!(!driver.is_finished());
    drop(second);
    assert_eq!(driver.await.unwrap(), Ok(()));
    assert_eq!(peer.recv().await.unwrap(), None);
}

#[tokio::test]
async fn without_its_driver_a_store_is_unavailable() {
    let (client, _peer) = loopback();
    let (store, driver) = RemoteStore::new(client, SCHEMA);
    drop(driver);
    let err = store.get::<Book>(1).await.unwrap_err();
    assert!(matches!(err, StoreError::Unavailable(_)), "{err:?}");
}

#[tokio::test]
async fn connect_waits_for_the_welcome() {
    let (client, mut peer) = loopback();
    let server = tokio::spawn(async move {
        welcome(&mut peer).await;
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"count": 3})).await;
        peer
    });
    let (store, driver) = RemoteStore::connect(client, SCHEMA).await.unwrap();
    let _driver = tokio::spawn(driver);
    assert_eq!(store.count(Query::<Book>::all()).await.unwrap(), 3);
    server.await.unwrap();
}

#[tokio::test]
async fn another_schema_is_refused_naming_both_hashes() {
    // the server welcomes, but its schema is another: the client refuses
    let (client, mut peer) = loopback();
    let server = tokio::spawn(async move {
        next(&mut peer).await;
        send(
            &mut peer,
            json!({"welcome": {"protocol": 1, "schema": "ffff9999"}}),
        )
        .await;
        peer
    });
    let err = RemoteStore::connect(client, SCHEMA).await.unwrap_err();
    let StoreError::Refused(message) = &err else {
        panic!("{err:?}")
    };
    assert!(
        message.contains(SCHEMA) && message.contains("ffff9999"),
        "{message}"
    );
    let mut peer = server.await.unwrap();
    assert_eq!(peer.recv().await.unwrap(), None);

    // the server refuses: its reason, and both hashes
    let (client, mut peer) = loopback();
    let (store, driver) = RemoteStore::new(client, SCHEMA);
    let driver = tokio::spawn(driver);
    next(&mut peer).await;
    send(
        &mut peer,
        json!({"refused": {"protocol": 1, "schema": "ffff9999", "reason": "the schemas differ"}}),
    )
    .await;
    let ended = driver.await.unwrap().unwrap_err();
    let StoreError::Refused(message) = &ended else {
        panic!("{ended:?}")
    };
    for part in [SCHEMA, "ffff9999", "the schemas differ"] {
        assert!(message.contains(part), "{message}");
    }
    // and every call after it fails with the same
    assert_eq!(store.get::<Book>(1).await.unwrap_err(), ended);
}

#[tokio::test]
async fn another_protocol_is_refused() {
    let (client, mut peer) = loopback();
    let server = tokio::spawn(async move {
        next(&mut peer).await;
        send(
            &mut peer,
            json!({"welcome": {"protocol": 2, "schema": SCHEMA}}),
        )
        .await;
        peer
    });
    let err = RemoteStore::connect(client, SCHEMA).await.unwrap_err();
    let StoreError::Refused(message) = &err else {
        panic!("{err:?}")
    };
    assert!(
        message.contains("protocol 2") && message.contains("protocol 1"),
        "{message}"
    );
    server.await.unwrap();

    // a first message that is no welcome
    let (client, mut peer) = loopback();
    let server = tokio::spawn(async move {
        next(&mut peer).await;
        send(&mut peer, json!({"id": 1, "ok": {"count": 1}})).await;
        peer
    });
    let err = RemoteStore::connect(client, SCHEMA).await.unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("protocol")),
        "{err:?}"
    );
    server.await.unwrap();

    // a server that hangs up
    let (client, peer) = loopback();
    drop(peer);
    let err = RemoteStore::connect(client, SCHEMA).await.unwrap_err();
    assert!(matches!(err, StoreError::Unavailable(_)), "{err:?}");
}

// --- secret fields -------------------------------------------------------------------------------

/// A model with a secret field, as the generator writes one.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Token {
    id: i64,
    owner: String,
    #[serde(
        skip_serializing_if = "django_orm_bridge::__private::secret_hidden",
        default
    )]
    hash: Option<String>,
}

impl BridgeModel for Token {
    type Pk = i64;
    type New = Map<String, Value>;
    type Changes = Map<String, Value>;
    const LABEL: &'static str = "keys.Token";
    const TABLE: &'static str = "keys_token";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("owner", "owner", FieldKind::Text, false),
        FieldMeta::new("hash", "hash", FieldKind::Text, false).secret(),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

    fn pk(&self) -> i64 {
        self.id
    }
}

const HASH: Field<Token, Option<String>> = Field::new("hash");
const OWNER: Field<Token, String> = Field::new("owner");
const SECRET: &str = "S3CR3THASH";

#[tokio::test]
async fn a_secret_never_leaves_the_process() {
    let (store, mut peer, _driver) = connected().await;
    let refused = |e: &StoreError| matches!(e, StoreError::Refused(m) if !m.contains(SECRET));

    // a query on a secret field: the same error as its JSON form gives, on every store
    let query = Query::<Token>::all().filter(HASH.exact(SECRET)).unwrap();
    let err = store.list(query.clone()).await.unwrap_err();
    assert_eq!(
        err,
        StoreError::Query(QueryError::Secret {
            model: "keys.Token".into(),
            field: "hash".into()
        })
    );
    assert_eq!(
        err,
        StoreError::Query(query.clone().canonical().unwrap_err())
    );
    assert_eq!(store.count(query.clone()).await.unwrap_err(), err);
    assert_eq!(store.delete_where(query.clone()).await.unwrap_err(), err);
    assert_eq!(
        store
            .update_where(query, row(json!({"owner": "x"})))
            .await
            .unwrap_err(),
        err
    );

    // an insert of a model with a secret field: either the secret would leave or it is missing
    for new in [
        row(json!({"owner": "ada", "hash": SECRET})),
        row(json!({"owner": "ada"})),
    ] {
        let err = store.insert::<Token>(new).await.unwrap_err();
        assert!(refused(&err), "{err:?}");
    }
    // a write that sets a secret
    let err = store
        .update::<Token>(1, row(json!({"hash": SECRET})))
        .await
        .unwrap_err();
    assert!(refused(&err), "{err:?}");
    let err = store
        .update_where(
            Query::<Token>::all().filter(OWNER.exact("ada")).unwrap(),
            row(json!({"hash": SECRET})),
        )
        .await
        .unwrap_err();
    assert!(refused(&err), "{err:?}");
    let with_secret = Token {
        id: 1,
        owner: "ada".into(),
        hash: Some(SECRET.into()),
    };
    let err = store.save(with_secret).await.unwrap_err();
    assert!(refused(&err), "{err:?}");
    assert_eq!(store.in_flight(), 0);

    // a row whose secret was not read is saved without it (the server keeps the stored one), and
    // a row read back has none
    let not_read = Token {
        id: 1,
        owner: "grace".into(),
        hash: None,
    };
    let (got, ()) = tokio::join!(store.save(not_read.clone()), async {
        // the first request the server sees: nothing above was sent
        let (id, op) = request(&mut peer).await;
        assert_eq!(
            op,
            json!({"op": "save", "model": "keys.Token", "row": {"id": 1, "owner": "grace"}})
        );
        answer(&mut peer, id, json!({"row": {"id": 1, "owner": "grace"}})).await;
    });
    assert_eq!(got.unwrap(), not_read);
}

// --- a hostile or broken peer -------------------------------------------------------------------

#[tokio::test]
async fn an_answer_with_an_unknown_id_is_dropped() {
    let (store, mut peer, _driver) = connected().await;
    answer(&mut peer, 999, json!({"row": book_json(1, "nobody's")})).await;
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, 998, json!({"row": book_json(1, "nobody's")})).await;
        answer(&mut peer, id, json!({"row": book_json(1, "mine")})).await;
    });
    assert_eq!(got.unwrap(), Some(a_book(1, "mine")));
    assert_eq!(store.in_flight(), 0);
}

#[tokio::test]
async fn a_second_answer_for_one_request_reaches_no_one() {
    let (store, mut peer, _driver) = connected().await;
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"row": book_json(1, "first")})).await;
        answer(&mut peer, id, json!({"row": book_json(1, "second")})).await;
    });
    assert_eq!(got.unwrap(), Some(a_book(1, "first")));
    // the next call (another id) gets its own answer, not the duplicate
    let (got, ()) = tokio::join!(store.get::<Book>(2), async {
        let (id, _) = request(&mut peer).await;
        answer(&mut peer, id, json!({"row": book_json(2, "own")})).await;
        answer(&mut peer, id - 1, json!({"row": book_json(1, "third")})).await;
    });
    assert_eq!(got.unwrap(), Some(a_book(2, "own")));
    assert_eq!(store.in_flight(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn many_waiters_all_fail_when_the_connection_closes() {
    let (store, mut peer, driver) = connected().await;
    let calls: Vec<_> = (0..50)
        .map(|pk| {
            let store = store.clone();
            tokio::spawn(async move { store.get::<Book>(pk).await })
        })
        .collect();
    for _ in 0..50 {
        request(&mut peer).await;
    }
    assert_eq!(store.in_flight(), 50);
    drop(peer);
    for call in calls {
        let err = call.await.unwrap().unwrap_err();
        assert!(matches!(err, StoreError::Unavailable(_)), "{err:?}");
    }
    assert_eq!(store.in_flight(), 0);
    assert!(driver.await.unwrap().is_err());
}

#[tokio::test]
async fn without_a_running_driver_calls_end_by_their_timeout() {
    let (client, _peer) = loopback();
    let (store, _driver) = RemoteStore::new(client, SCHEMA);
    let store = store.with_timeout(Duration::from_millis(30));
    let err = store.get::<Book>(1).await.unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("no answer")),
        "{err:?}"
    );
    assert_eq!(store.in_flight(), 0);
}

/// A message the client cannot place closes the connection: every call ends, none hangs.
async fn closes_on(message: &str) {
    let (store, mut peer, driver) = connected().await;
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        request(&mut peer).await;
        peer.send(message.to_owned()).await.unwrap();
    });
    let err = got.unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("protocol")),
        "{message}: {err:?}"
    );
    assert_eq!(store.in_flight(), 0);
    assert!(driver.await.unwrap().is_err(), "{message}");
    assert_eq!(peer.recv().await.unwrap(), None, "{message}");
}

#[tokio::test]
async fn garbage_closes_the_connection() {
    for message in [
        "not json",
        "",
        "[1,2,3]",
        "{\"id\":-1,\"ok\":{\"count\":1}}",
        "{\"id\":1.5,\"ok\":{\"count\":1}}",
        "{\"id\":\"1\",\"ok\":{\"count\":1}}",
        // beyond u64
        "{\"id\":18446744073709551616,\"ok\":{\"count\":1}}",
        "{\"id\":1e300,\"ok\":{\"count\":1}}",
        // a second welcome
        "{\"welcome\":{\"protocol\":1,\"schema\":\"0123abcd\"}}",
        // deeply nested
        &format!("{}{}", "[".repeat(10_000), "]".repeat(10_000)),
    ] {
        closes_on(message).await;
    }
}

#[tokio::test]
async fn an_answer_before_the_welcome_closes_the_connection() {
    let (client, mut peer) = loopback();
    let (store, driver) = RemoteStore::new(client, SCHEMA);
    let driver = tokio::spawn(driver);
    let call = tokio::spawn({
        let store = store.clone();
        async move { store.get::<Book>(1).await }
    });
    next(&mut peer).await; // the hello
    send(&mut peer, json!({"id": 1, "ok": {"row": null}})).await;
    let err = call.await.unwrap().unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("protocol")),
        "{err:?}"
    );
    assert!(driver.await.unwrap().is_err());
    assert_eq!(store.in_flight(), 0);
}

#[tokio::test]
async fn keys_round_trip_exactly() {
    let (store, mut peer, _driver) = connected().await;
    // beyond 2^53, where a float would round
    for pk in [i64::MAX, (1_i64 << 53) + 1, i64::MIN] {
        let (got, ()) = tokio::join!(store.get::<Book>(pk), async {
            let text = peer.recv().await.unwrap().unwrap();
            assert!(text.contains(&format!("\"pk\":{pk}")), "{text}");
            let id: Value = serde_json::from_str(&text).unwrap();
            let id = id["id"].as_u64().unwrap();
            peer.send(format!(
                r#"{{"id":{id},"ok":{{"row":{{"id":{pk},"author_id":1,"title":"t","pages":null,"price":null}}}}}}"#
            ))
            .await
            .unwrap();
        });
        assert_eq!(got.unwrap().unwrap().id, pk);
    }
    // a text key (a tag's slug)
    let (got, ()) = tokio::join!(store.get::<library::Tag>("rust-🦀".to_owned()), async {
        let (id, op) = request(&mut peer).await;
        assert_eq!(op["pk"], "rust-🦀");
        answer(&mut peer, id, json!({"row": {"slug": "rust-🦀"}})).await;
    });
    assert_eq!(got.unwrap().unwrap().slug, "rust-🦀");
}

#[tokio::test]
async fn a_timeout_beyond_a_browser_timer_does_not_fire_at_once() {
    // `Duration::MAX` as "no timeout": the call waits for its answer
    let (store, mut peer, _driver) = connected().await;
    let store = store.with_timeout(Duration::MAX);
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        let (id, _) = request(&mut peer).await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        answer(&mut peer, id, json!({"row": null})).await;
    });
    assert_eq!(got.unwrap(), None);
}

#[tokio::test]
async fn connect_waits_for_the_welcome_as_long_as_asked() {
    let (client, mut peer) = loopback();
    let silent = tokio::spawn(async move {
        next(&mut peer).await;
        peer
    });
    let started = std::time::Instant::now();
    let err = RemoteStore::connect_with_timeout(client, SCHEMA, Duration::from_millis(40))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StoreError::Unavailable(m) if m.contains("no welcome")),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    drop(silent.await.unwrap());

    // the store keeps that timeout for its calls
    let (client, mut peer) = loopback();
    let server = tokio::spawn(async move {
        welcome(&mut peer).await;
        // kept open until the client is connected
        tokio::time::sleep(Duration::from_millis(500)).await;
        peer
    });
    let (store, _driver) =
        RemoteStore::connect_with_timeout(client, SCHEMA, Duration::from_millis(300))
            .await
            .unwrap();
    assert_eq!(store.timeout(), Duration::from_millis(300));
    drop(server.await.unwrap());
}

#[tokio::test]
async fn a_change_naming_a_secret_is_refused_even_as_null() {
    let (store, _peer, _driver) = connected().await;
    let err = store
        .update::<Token>(1, row(json!({"hash": null})))
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Refused(_)), "{err:?}");
    assert_eq!(store.in_flight(), 0);
}

#[tokio::test]
async fn the_servers_reason_for_closing_reaches_every_call() {
    let (store, mut peer, driver) = connected().await;
    let (got, ()) = tokio::join!(store.get::<Book>(1), async {
        request(&mut peer).await;
        send(
            &mut peer,
            json!({"closing": "a message of 2097152 bytes is over the limit of 1048576"}),
        )
        .await;
    });
    let err = got.unwrap_err();
    assert_eq!(
        err,
        StoreError::Unavailable(
            "the server closed the connection: a message of 2097152 bytes is over the limit of 1048576".into()
        )
    );
    assert_eq!(driver.await.unwrap(), Err(err.clone()));
    assert_eq!(store.get::<Book>(2).await.unwrap_err(), err);
}
