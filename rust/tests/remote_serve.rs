//! `serve` (feature `remote`): a `RemoteStore` and a server over the loopback, on a `MemoryStore`.
//! Under an allow-all policy the client answers as the store behind it; a write that leaves the
//! writer's rows is undone (Review Focus 2); a row outside the narrowing is a missing row, after
//! the same store calls; and a slow or hostile peer meets the limits (Review Focus 4): 32 requests
//! in flight, a message over 1 MiB, an answer over 1 000 rows.

#![cfg(feature = "remote")]

mod library;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use django_orm_bridge::remote::protocol::{Hello, Welcome};
use django_orm_bridge::remote::transport::{Loopback, Transport, loopback};
use django_orm_bridge::remote::{
    Dispatch, ErrorEvent, Limits, ModelVisitor, Policy, RemoteStore, ServeError, serve,
};
use django_orm_bridge::{
    AtomicUnit, BridgeModel, Deleted, MemoryStore, ModelMeta, Q, Query, QuerySet, Store,
    StoreError, Value,
};
use library::{Author, Badge, Book, BookTags, Loan, Note, Review, Tag, author, book, row};
use serde_json::json;

const SCHEMA: &str = "library-schema";

static LIBRARY: std::sync::LazyLock<Vec<&'static ModelMeta>> =
    std::sync::LazyLock::new(|| library::REGISTRY.iter().collect());

/// The library's models, as a generated crate's `Models`.
struct Library;

impl Dispatch for Library {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        Ok(match label {
            "library.Author" => visitor.visit::<Author>(),
            "library.Book" => visitor.visit::<Book>(),
            "library.Tag" => visitor.visit::<Tag>(),
            "library.BookTags" => visitor.visit::<BookTags>(),
            "library.Review" => visitor.visit::<Review>(),
            "library.Loan" => visitor.visit::<Loan>(),
            "library.Note" => visitor.visit::<Note>(),
            "library.Badge" => visitor.visit::<Badge>(),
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
        &LIBRARY
    }
}

/// The caller: an author.
#[derive(Clone)]
struct Reader {
    author: i64,
}

fn allow<M: BridgeModel>(policy: Policy<Reader>) -> Policy<Reader> {
    let mut policy = policy
        .read::<M, _>(|_| Some(Q::all()))
        .insert::<M, _>(|_| Some(Q::all()))
        .update::<M, _>(|_| Some(Q::all()))
        .delete::<M, _>(|_| Some(Q::all()));
    for member in M::EXPRESSIONS {
        policy = policy.expression::<M>(member.name);
    }
    policy
}

fn allow_all() -> Policy<Reader> {
    let p = Policy::deny_all();
    let p = allow::<Author>(allow::<Book>(allow::<Tag>(allow::<BookTags>(p))));
    allow::<Review>(allow::<Loan>(allow::<Note>(allow::<Badge>(p))))
}

/// A reader of every author; a writer of their own books only.
fn own_books() -> Policy<Reader> {
    Policy::deny_all()
        .read::<Author, _>(|_| Some(Q::all()))
        .read::<Book, _>(|r: &Reader| Some(book::AUTHOR_ID.exact(r.author)))
        .insert::<Book, _>(|r: &Reader| Some(book::AUTHOR_ID.exact(r.author)))
        .update::<Book, _>(|r: &Reader| Some(book::AUTHOR_ID.exact(r.author)))
        .delete::<Book, _>(|r: &Reader| Some(book::AUTHOR_ID.exact(r.author)))
}

/// A client on a server of `store` under `policy`, for `reader`; the server's task.
async fn client<S: Store + 'static>(
    store: Arc<S>,
    policy: Policy<Reader>,
    reader: Reader,
    limits: Limits,
) -> (RemoteStore, tokio::task::JoinHandle<Result<(), ServeError>>) {
    let (near, far) = loopback();
    let server =
        tokio::spawn(async move { serve(far, &*store, &Library, &policy, reader, limits).await });
    let (remote, driver) = RemoteStore::connect(near, SCHEMA).await.expect("welcomed");
    tokio::spawn(driver);
    (remote, server)
}

async fn mine(policy: Policy<Reader>, author: i64) -> (RemoteStore, Arc<MemoryStore>) {
    let store = Arc::new(library::store());
    let (remote, _server) =
        client(store.clone(), policy, Reader { author }, Limits::default()).await;
    (remote, store)
}

#[tokio::test(flavor = "multi_thread")]
async fn under_an_allow_all_policy_the_client_answers_as_the_store() {
    let (remote, store) = mine(allow_all(), 1).await;
    let books = || Query::<Book>::all();
    let queries = [
        books(),
        books().filter(book::PAGES.gt(60)).unwrap(),
        books()
            .exclude(book::PAGES.gt(60))
            .unwrap()
            .order_by([book::TITLE.desc()])
            .unwrap(),
        books()
            .filter(book::TAGS.via(library::tag::SLUG.exact("fun")))
            .unwrap(),
        books()
            .filter(!book::REVIEWS.exists())
            .unwrap()
            .order_by([book::ID.asc()])
            .unwrap()
            .slice(1, Some(3)),
        books()
            .filter(book::AUTHOR.via(author::NAME.icontains("ë")))
            .unwrap(),
    ];
    for q in queries {
        assert_eq!(
            remote.list(q.clone()).await.unwrap(),
            store.list(q.clone()).await.unwrap(),
            "{q:?}"
        );
        assert_eq!(
            remote.count(q.clone()).await.unwrap(),
            store.count(q.clone()).await.unwrap(),
            "{q:?}"
        );
    }
    // a queryset on the remote store, Django's interface
    let first = QuerySet::<Book, _>::new(&remote)
        .order_by([book::TITLE.asc()])
        .first()
        .await
        .unwrap();
    assert_eq!(
        first,
        QuerySet::<Book, _>::new(&*store)
            .order_by([book::TITLE.asc()])
            .first()
            .await
            .unwrap()
    );
    assert_eq!(
        remote.get::<Book>(3).await.unwrap(),
        store.get::<Book>(3).await.unwrap()
    );
    assert_eq!(remote.get::<Book>(99).await.unwrap(), None);
    // writes, through the server's atomic unit
    let written = remote
        .insert::<Book>(row(
            json!({"author_id": 3, "title": "New", "pages": 1, "price": null}),
        ))
        .await
        .unwrap();
    assert_eq!(
        store.get::<Book>(written.id).await.unwrap(),
        Some(written.clone())
    );
    let changed = remote
        .update::<Book>(written.id, row(json!({"title": "Renamed"})))
        .await
        .unwrap();
    assert_eq!(changed.title, "Renamed");
    assert_eq!(
        remote
            .update_where(
                books().filter(book::ID.exact(written.id)).unwrap(),
                row(json!({"pages": 7}))
            )
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        remote.delete::<Book>(written.id).await.unwrap(),
        Deleted::from_counts([("library.Book".into(), 1)])
    );
    // the expression values the store holds
    store
        .load_expression_values::<Author>("book_count", [(1, json!(2)), (2, json!(2))])
        .unwrap();
    assert_eq!(
        remote
            .expression_values::<Author>("book_count", vec![1, 2])
            .await
            .unwrap(),
        [(1, json!(2)), (2, json!(2))]
    );
}

/// Review Focus 2: a write that moves a row out of the writer's narrowing is refused and leaves
/// nothing behind.
#[tokio::test]
async fn a_write_that_leaves_the_writers_rows_is_undone() {
    let (remote, store) = mine(own_books(), 1).await;
    let sorted = |mut rows: Vec<Value>| {
        rows.sort_by_key(|r| r.to_string());
        rows
    };
    let before = sorted(store.rows_json("library.Book").unwrap());
    let refused =
        |e: StoreError| assert_eq!(e, StoreError::Refused("library.Book: not allowed".into()));
    // an update moving my book to another author
    refused(
        remote
            .update::<Book>(1, row(json!({"author_id": 2})))
            .await
            .unwrap_err(),
    );
    // a bulk update moving them all
    let all_mine = Query::<Book>::all();
    refused(
        remote
            .update_where(all_mine, row(json!({"author_id": 2})))
            .await
            .unwrap_err(),
    );
    // an insert of another's book
    refused(
        remote
            .insert::<Book>(row(
                json!({"author_id": 2, "title": "x", "pages": 1, "price": null}),
            ))
            .await
            .unwrap_err(),
    );
    // a save that moves it
    let mut book: Book = store.get::<Book>(1).await.unwrap().unwrap();
    book.author_id = 2;
    refused(remote.save(book).await.unwrap_err());
    assert_eq!(sorted(store.rows_json("library.Book").unwrap()), before);
    // within the narrowing, the same writes go through
    let mine = remote
        .update::<Book>(1, row(json!({"title": "Mine"})))
        .await
        .unwrap();
    assert_eq!((mine.author_id, mine.title.as_str()), (1, "Mine"));
}

#[tokio::test]
async fn a_row_outside_the_narrowing_is_a_missing_row() {
    let counting = Arc::new(Counting::new());
    let (remote, _server) = client(
        counting.clone(),
        own_books(),
        Reader { author: 1 },
        Limits::default(),
    )
    .await;
    // book 3 is author 2's; book 99 does not exist
    let mut seen = Vec::new();
    for pk in [3, 99] {
        let before = counting.calls();
        let got = remote.get::<Book>(pk).await;
        let updated = remote.update::<Book>(pk, row(json!({"title": "x"}))).await;
        let deleted = remote.delete::<Book>(pk).await;
        seen.push((got, updated, deleted, counting.calls() - before));
    }
    assert_eq!(seen[0], seen[1]);
    let (got, updated, deleted, _) = &seen[0];
    assert_eq!(got, &Ok(None));
    assert_eq!(
        updated,
        &Err(StoreError::DoesNotExist {
            model: "library.Book".into()
        })
    );
    assert_eq!(deleted, &Ok(Deleted::default()));
    // and the list, the count: the other author's rows are not there
    assert_eq!(remote.count(Query::<Book>::all()).await.unwrap(), 2);
}

/// Review Focus 3, through the server: a member not named is refused; a named one answers only
/// the rows the caller may read.
#[tokio::test]
async fn an_expression_through_the_server() {
    let (remote, store) = mine(
        own_books()
            .expression::<Author>("book_count")
            .read::<Author, _>(|r: &Reader| Some(author::ID.exact(r.author))),
        1,
    )
    .await;
    store
        .load_expression_values::<Author>("book_count", [(1, json!(2)), (2, json!(2))])
        .unwrap();
    assert_eq!(
        remote
            .expression_values::<Author>("book_count", vec![1, 2])
            .await
            .unwrap(),
        [(1, json!(2))]
    );
    let (remote, _) = mine(own_books(), 1).await;
    assert_eq!(
        remote
            .expression_values::<Author>("book_count", vec![1])
            .await
            .unwrap_err(),
        StoreError::Refused("library.Author.book_count: not allowed".into())
    );
}

#[tokio::test]
async fn deny_all_refuses_every_operation() {
    let (remote, _) = mine(Policy::deny_all(), 1).await;
    let refused = |model: &str| StoreError::Refused(format!("{model}: not allowed"));
    assert_eq!(
        remote.get::<Book>(1).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(
        remote.list(Query::<Tag>::all()).await.unwrap_err(),
        refused("library.Tag")
    );
    assert_eq!(
        remote.count(Query::<Author>::all()).await.unwrap_err(),
        refused("library.Author")
    );
    assert_eq!(
        remote.update::<Book>(1, row(json!({}))).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(
        remote.delete::<Review>(1).await.unwrap_err(),
        refused("library.Review")
    );
    assert_eq!(
        remote.delete_where(Query::<Note>::all()).await.unwrap_err(),
        refused("library.Note")
    );
}

#[tokio::test]
async fn an_answer_over_the_row_limit_is_refused_never_cut() {
    let store = MemoryStore::new(library::REGISTRY);
    store
        .load_json(
            "library.Author",
            [json!({"id": 1, "name": "a", "born": null, "home": null})],
        )
        .unwrap();
    store
        .load_json(
            "library.Book",
            (1..=5_000).map(
                |id| json!({"id": id, "author_id": 1, "title": "t", "pages": null, "price": null}),
            ),
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    let (remote, _server) = client(
        Arc::new(store),
        allow_all(),
        Reader { author: 1 },
        Limits::default(),
    )
    .await;
    assert_eq!(
        remote.list(Query::<Book>::all()).await.unwrap_err(),
        StoreError::Refused("more than 1000 rows: slice the query".into())
    );
    let page = Query::<Book>::all()
        .order_by([book::ID.asc()])
        .unwrap()
        .slice(1_000, Some(2_000));
    let rows = remote.list(page).await.unwrap();
    assert_eq!((rows.len(), rows[0].id), (1_000, 1_001));
    assert_eq!(remote.count(Query::<Book>::all()).await.unwrap(), 5_000);
    // a bulk update of them all: refused too, nothing changed
    assert_eq!(
        remote
            .update_where(Query::<Book>::all(), row(json!({"pages": 1})))
            .await
            .unwrap_err(),
        StoreError::Refused("more than 1000 rows: narrow the query".into())
    );
}

// --- the raw peer --------------------------------------------------------------------------------

async fn greet(peer: &mut Loopback, schema: &str, protocol: u32) -> Welcome {
    peer.send(
        serde_json::to_string(&Hello {
            protocol,
            schema: schema.into(),
        })
        .unwrap(),
    )
    .await
    .unwrap();
    serde_json::from_str(&peer.recv().await.unwrap().unwrap()).unwrap()
}

#[tokio::test]
async fn the_handshake_refuses_another_schema_or_protocol() {
    for (schema, protocol, part) in [
        ("other-schema", 1, "other-schema"),
        (SCHEMA, 2, "protocol 2"),
    ] {
        let (mut peer, far) = loopback();
        let store = library::store();
        let server = tokio::spawn(async move {
            serve(
                far,
                &store,
                &Library,
                &allow_all(),
                Reader { author: 1 },
                Limits::default(),
            )
            .await
        });
        let Welcome::Refused {
            reason,
            schema: ours,
            ..
        } = greet(&mut peer, schema, protocol).await
        else {
            panic!()
        };
        assert!(reason.contains(part), "{reason}");
        assert!(protocol == 2 || reason.contains(SCHEMA), "{reason}");
        assert_eq!(ours, SCHEMA);
        assert!(matches!(
            server.await.unwrap(),
            Err(ServeError::Handshake(_))
        ));
    }
    // and the client names both hashes
    let (near, far) = loopback();
    let store = library::store();
    tokio::spawn(async move {
        serve(
            far,
            &store,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            Limits::default(),
        )
        .await
    });
    let err = RemoteStore::connect(near, "client-schema")
        .await
        .unwrap_err();
    let StoreError::Refused(text) = &err else {
        panic!("{err:?}")
    };
    assert!(
        text.contains("client-schema") && text.contains(SCHEMA),
        "{text}"
    );
}

#[tokio::test]
async fn a_message_over_the_limit_closes_the_connection_with_the_reason() {
    let (near, far) = loopback();
    let store = library::store();
    let server = tokio::spawn(async move {
        serve(
            far,
            &store,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            Limits::default(),
        )
        .await
    });
    let (remote, driver) = RemoteStore::connect(near, SCHEMA).await.unwrap();
    let driver = tokio::spawn(driver);
    // a 2 MiB title
    let big = "x".repeat(2 << 20);
    let err = remote
        .insert::<Book>(row(json!({"author_id": 1, "title": big})))
        .await
        .unwrap_err();
    let StoreError::Unavailable(text) = &err else {
        panic!("{err:?}")
    };
    assert!(
        text.starts_with("the server closed the connection: a message of ")
            && text.ends_with("over the limit of 1048576"),
        "{text}"
    );
    assert!(matches!(
        server.await.unwrap(),
        Err(ServeError::MessageTooLarge {
            limit: 1_048_576,
            ..
        })
    ));
    assert!(driver.await.unwrap().is_err());
}

#[tokio::test]
async fn a_message_that_is_no_request() {
    let (mut peer, far) = loopback();
    let store = library::store();
    let server = tokio::spawn(async move {
        serve(
            far,
            &store,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            Limits::default(),
        )
        .await
    });
    assert!(matches!(
        greet(&mut peer, SCHEMA, 1).await,
        Welcome::Accepted { .. }
    ));
    // with an id: answered, refused; the connection stays
    peer.send(r#"{"id":5,"op":"truncate","model":"library.Book"}"#.into())
        .await
        .unwrap();
    let answer: Value = serde_json::from_str(&peer.recv().await.unwrap().unwrap()).unwrap();
    assert_eq!(answer["id"], 5);
    assert_eq!(answer["error"]["kind"], "refused");
    peer.send(r#"{"id":6,"op":"count","model":"library.Book","query":{}}"#.into())
        .await
        .unwrap();
    let answer: Value = serde_json::from_str(&peer.recv().await.unwrap().unwrap()).unwrap();
    assert_eq!(answer, json!({"id": 6, "ok": {"count": 4}}));
    // without one: closed, with the reason
    peer.send("garbage".into()).await.unwrap();
    let closing: Value = serde_json::from_str(&peer.recv().await.unwrap().unwrap()).unwrap();
    assert!(
        closing["closing"].as_str().unwrap().contains("no id"),
        "{closing}"
    );
    assert!(matches!(
        server.await.unwrap(),
        Err(ServeError::Protocol(_))
    ));
}

/// Review Focus 4: 32 requests at once; the 33rd is not read until one is answered.
#[tokio::test(flavor = "multi_thread")]
async fn at_most_32_requests_run_at_once() {
    let gated = Arc::new(Gated::default());
    let (mut peer, far) = loopback();
    let store = gated.clone();
    let server = tokio::spawn(async move {
        serve(
            far,
            &*store,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            Limits::default(),
        )
        .await
    });
    assert!(matches!(
        greet(&mut peer, SCHEMA, 1).await,
        Welcome::Accepted { .. }
    ));
    for id in 1..=40 {
        peer.send(
            json!({"id": id, "op": "count", "model": "library.Book", "query": {}}).to_string(),
        )
        .await
        .unwrap();
    }
    for _ in 0..200 {
        if gated.started.load(Ordering::SeqCst) >= 32 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(gated.started.load(Ordering::SeqCst), 32);
    gated.open.store(true, Ordering::SeqCst);
    let mut ids = Vec::new();
    for _ in 1..=40 {
        let answer: Value = serde_json::from_str(&peer.recv().await.unwrap().unwrap()).unwrap();
        assert_eq!(answer["ok"], json!({"count": 4}), "{answer}");
        ids.push(answer["id"].as_u64().unwrap());
    }
    ids.sort();
    assert_eq!(ids, (1..=40).collect::<Vec<_>>());
    assert_eq!(gated.started.load(Ordering::SeqCst), 40);
    drop(peer);
    assert!(server.await.unwrap().is_ok());
}

// --- stores for the tests ------------------------------------------------------------------------

/// A store that counts its calls (atomic units run on it, counted too).
struct Counting {
    inner: MemoryStore,
    calls: AtomicUsize,
}

impl Counting {
    fn new() -> Counting {
        Counting {
            inner: library::store(),
            calls: AtomicUsize::new(0),
        }
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn call(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

/// A store whose `count` waits until the gate opens, counting the calls that started.
#[derive(Default)]
struct Gated {
    started: AtomicUsize,
    open: AtomicBool,
}

macro_rules! delegate {
    ($store:ty, $inner:expr, $before:ident) => {
        impl Store for $store {
            async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
                self.$before().await;
                $inner(self).get(pk).await
            }
            async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
                self.$before().await;
                $inner(self).list(query).await
            }
            async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
                self.$before().await;
                $inner(self).count(query).await
            }
            async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
                self.$before().await;
                $inner(self).insert(new).await
            }
            async fn update<M: BridgeModel>(
                &self,
                pk: M::Pk,
                changes: M::Changes,
            ) -> Result<M, StoreError> {
                self.$before().await;
                $inner(self).update(pk, changes).await
            }
            async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
                self.$before().await;
                $inner(self).save(row).await
            }
            async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
                self.$before().await;
                $inner(self).delete::<M>(pk).await
            }
            async fn expression_values<M: BridgeModel>(
                &self,
                name: &str,
                pks: Vec<M::Pk>,
            ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
                self.$before().await;
                $inner(self).expression_values::<M>(name, pks).await
            }
            async fn update_where<M: BridgeModel>(
                &self,
                query: Query<M>,
                changes: M::Changes,
            ) -> Result<u64, StoreError> {
                self.$before().await;
                $inner(self).update_where(query, changes).await
            }
            async fn delete_where<M: BridgeModel>(
                &self,
                query: Query<M>,
            ) -> Result<Deleted, StoreError> {
                self.$before().await;
                $inner(self).delete_where(query).await
            }
            async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
                unit.run(self).await
            }
        }
    };
}

impl Counting {
    async fn before(&self) {
        self.call();
    }
}

static GATED_ROWS: std::sync::OnceLock<MemoryStore> = std::sync::OnceLock::new();

impl Gated {
    async fn before(&self) {
        self.started.fetch_add(1, Ordering::SeqCst);
        while !self.open.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

fn gated_rows(_: &Gated) -> &'static MemoryStore {
    GATED_ROWS.get_or_init(library::store)
}

fn counting_rows(s: &Counting) -> &MemoryStore {
    &s.inner
}

delegate!(Counting, counting_rows, before);
delegate!(Gated, gated_rows, before);

/// A real WebSocket on localhost (feature `remote-tokio`): the same client, the same server.
#[cfg(feature = "remote-tokio")]
#[tokio::test(flavor = "multi_thread")]
async fn over_a_websocket_on_localhost() {
    use django_orm_bridge::remote::tokio::{accept, connect};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let store = Arc::new(library::store());
    let served = store.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let socket = accept(stream).await.unwrap();
        serve(
            socket,
            &*served,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            Limits::default(),
        )
        .await
    });
    let socket = connect(
        &format!("ws://{address}/data"),
        [("authorization", "Bearer t")],
    )
    .await
    .unwrap();
    let (remote, driver) = RemoteStore::connect(socket, SCHEMA).await.unwrap();
    let driver = tokio::spawn(driver);
    let q = Query::<Book>::all()
        .filter(book::PAGES.gt(60))
        .unwrap()
        .order_by([book::ID.asc()])
        .unwrap();
    assert_eq!(
        remote.list(q.clone()).await.unwrap(),
        store.list(q).await.unwrap()
    );
    assert_eq!(
        remote.get::<Book>(3).await.unwrap(),
        store.get::<Book>(3).await.unwrap()
    );
    drop(remote);
    assert_eq!(driver.await.unwrap(), Ok(()));
    let ended = server.await.unwrap();
    assert!(ended.is_ok(), "{ended:?}");
}

// --- a peer that stops reading or goes away (review C1) ----------------------------------------

/// A store whose `update` waits after it wrote (a unit busy in its transaction); its units run on
/// the same delay.
struct Slow<'a, S> {
    inner: &'a S,
}

struct SlowUnit<U>(U);

impl<U: AtomicUnit> AtomicUnit for SlowUnit<U> {
    type Output = U::Output;
    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.0.run(&Slow { inner: store }).await
    }
}

impl<S: Store> Store for Slow<'_, S> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.inner.get(pk).await
    }
    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.inner.list(query).await
    }
    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.inner.count(query).await
    }
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.inner.insert(new).await
    }
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let done = self.inner.update(pk, changes).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        done
    }
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.inner.save(row).await
    }
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.inner.expression_values::<M>(name, pks).await
    }
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.inner.update_where(query, changes).await
    }
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.inner.delete_where(query).await
    }
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        self.inner.atomic(SlowUnit(unit)).await
    }
}

/// A transport whose sends hang after the welcome (a peer that stopped reading, its window full).
struct Stuck {
    inner: Loopback,
    sent: usize,
}

impl Transport for Stuck {
    async fn send(
        &mut self,
        text: String,
    ) -> Result<(), django_orm_bridge::remote::transport::TransportError> {
        self.sent += 1;
        if self.sent > 1 {
            std::future::pending::<()>().await;
        }
        self.inner.send(text).await
    }
    async fn recv(
        &mut self,
    ) -> Result<Option<String>, django_orm_bridge::remote::transport::TransportError> {
        self.inner.recv().await
    }
}

fn request(id: u64, op: django_orm_bridge::remote::protocol::Op) -> String {
    serde_json::to_string(&django_orm_bridge::remote::protocol::Request { id, op }).unwrap()
}

/// A peer that takes no answer within the send timeout loses the connection; the update still
/// running in its unit is cancelled and rolled back.
#[tokio::test(flavor = "multi_thread")]
async fn a_peer_that_takes_no_answer_is_closed_and_its_units_rolled_back() {
    use django_orm_bridge::remote::protocol::Op;
    let memory = Arc::new(library::store());
    let before = memory.get::<Book>(1).await.unwrap();
    let (mut peer, far) = loopback();
    let store = memory.clone();
    let server = tokio::spawn(async move {
        let slow = Slow { inner: &*store };
        let limits = Limits::default().send_timeout(Duration::from_millis(100));
        serve(
            Stuck {
                inner: far,
                sent: 0,
            },
            &slow,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            limits,
        )
        .await
    });
    assert!(matches!(
        greet(&mut peer, SCHEMA, 1).await,
        Welcome::Accepted { .. }
    ));
    // an update (in its unit for 300 ms) and a read answered at once, which the peer never takes
    peer.send(request(
        1,
        Op::Update {
            model: "library.Book".into(),
            pk: json!(1),
            changes: json!({"title": "never"}),
        },
    ))
    .await
    .unwrap();
    peer.send(request(
        2,
        Op::Count {
            model: "library.Book".into(),
            query: Default::default(),
        },
    ))
    .await
    .unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("serve ends")
        .unwrap();
    assert!(
        matches!(ended, Err(ServeError::SendTimeout { .. })),
        "{ended:?}"
    );
    assert_eq!(memory.get::<Book>(1).await.unwrap(), before);
}

/// A peer that goes away in the middle of a unit: the unit is cancelled and rolled back.
#[tokio::test(flavor = "multi_thread")]
async fn a_disconnect_mid_unit_rolls_it_back() {
    use django_orm_bridge::remote::protocol::Op;
    let memory = Arc::new(library::store());
    let before = memory.get::<Book>(1).await.unwrap();
    let (mut peer, far) = loopback();
    let store = memory.clone();
    let server = tokio::spawn(async move {
        let slow = Slow { inner: &*store };
        serve(
            far,
            &slow,
            &Library,
            &allow_all(),
            Reader { author: 1 },
            Limits::default(),
        )
        .await
    });
    assert!(matches!(
        greet(&mut peer, SCHEMA, 1).await,
        Welcome::Accepted { .. }
    ));
    peer.send(request(
        1,
        Op::Update {
            model: "library.Book".into(),
            pk: json!(1),
            changes: json!({"title": "never"}),
        },
    ))
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    drop(peer);
    let ended = tokio::time::timeout(Duration::from_secs(5), server)
        .await
        .expect("serve ends")
        .unwrap();
    assert!(ended.is_ok(), "{ended:?}");
    assert_eq!(memory.get::<Book>(1).await.unwrap(), before);
}

/// Review I1: a write rule wider than the read rule does not read past it: the row written is
/// not answered (`NotShown` on the client: the write was made), a bulk update and a delete count
/// only the rows the caller may read.
#[tokio::test]
async fn a_write_answer_shows_only_what_the_caller_may_read() {
    // author 1 reads only their own books, but may write any
    let policy = Policy::deny_all()
        .read::<Book, _>(|r: &Reader| Some(book::AUTHOR_ID.exact(r.author)))
        .insert::<Book, _>(|_| Some(Q::all()))
        .update::<Book, _>(|_| Some(Q::all()))
        .delete::<Book, _>(|_| Some(Q::all()))
        .update::<Review, _>(|_| Some(Q::all()))
        .delete::<Note, _>(|_| Some(Q::all()));
    let (remote, store) = mine(policy, 1).await;
    let not_shown = |e: StoreError| {
        assert!(
            matches!(e, StoreError::NotShown { ref model } if model == "library.Book"),
            "{e:?}"
        )
    };
    // an update of another's book: made, not shown
    not_shown(
        remote
            .update::<Book>(3, row(json!({"title": "retitled"})))
            .await
            .unwrap_err(),
    );
    assert_eq!(
        store.get::<Book>(3).await.unwrap().unwrap().title,
        "retitled"
    );
    // an insert of a book of another author: made, not shown
    not_shown(
        remote
            .insert::<Book>(row(
                json!({"author_id": 2, "title": "theirs", "pages": 1, "price": null}),
            ))
            .await
            .unwrap_err(),
    );
    // my own: shown
    assert_eq!(
        remote
            .update::<Book>(1, row(json!({"title": "mine"})))
            .await
            .unwrap()
            .title,
        "mine"
    );
    // every book retitled: the answer counts mine only (2 of 5)
    assert_eq!(
        remote
            .update_where(Query::<Book>::all(), row(json!({"pages": 1})))
            .await
            .unwrap(),
        2
    );
    // a delete of another's book counts nothing
    assert_eq!(remote.delete::<Book>(4).await.unwrap(), Deleted::default());
    assert_eq!(store.get::<Book>(4).await.unwrap(), None);
    // my book 1 with its note (deletable, unreadable): the book only
    assert_eq!(
        remote.delete::<Book>(1).await.unwrap(),
        Deleted::from_counts([("library.Book".into(), 1)])
    );
}

/// A store whose unit is followed, once it has committed, by another caller's write: the row the
/// unit wrote moved into the reader's narrowing.
struct MovedAfter {
    inner: Arc<MemoryStore>,
}

impl Store for MovedAfter {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.inner.get(pk).await
    }
    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.inner.list(query).await
    }
    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.inner.count(query).await
    }
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.inner.insert(new).await
    }
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        self.inner.update(pk, changes).await
    }
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.inner.save(row).await
    }
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.inner.expression_values::<M>(name, pks).await
    }
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.inner.update_where(query, changes).await
    }
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.inner.delete_where(query).await
    }
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        let done = self.inner.atomic(unit).await;
        // another caller, right after the commit
        self.inner
            .update::<Book>(3, row(json!({"author_id": 1})))
            .await
            .unwrap();
        done
    }
}

/// The read rule is checked in the write's own unit, on the row it wrote: a row moved into the
/// reader's narrowing after the commit does not make the answer show what was written outside it.
#[tokio::test]
async fn the_answer_of_a_write_is_the_row_checked_in_its_unit() {
    let memory = Arc::new(library::store());
    let store = Arc::new(MovedAfter {
        inner: memory.clone(),
    });
    let policy = Policy::deny_all()
        .read::<Book, _>(|r: &Reader| Some(book::AUTHOR_ID.exact(r.author)))
        .update::<Book, _>(|_| Some(Q::all()));
    let (remote, _server) = client(store, policy, Reader { author: 1 }, Limits::default()).await;
    // book 3 is author 2's when it is written: not shown, though it is author 1's a moment later
    let err = remote
        .update::<Book>(3, row(json!({"title": "written"})))
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::NotShown { .. }), "{err:?}");
    assert_eq!(memory.get::<Book>(3).await.unwrap().unwrap().author_id, 1);
}

/// No changes: 0, as Django's `QuerySet.update()` answers, whatever the rows.
#[tokio::test]
async fn an_update_where_without_changes_answers_zero() {
    let (remote, _) = mine(allow_all(), 1).await;
    assert_eq!(
        remote
            .update_where(Query::<Book>::all(), row(json!({})))
            .await
            .unwrap(),
        0
    );
}

/// A store whose `count` fails with a backend's text holding a value.
struct Failing;

impl Store for Failing {
    async fn get<M: BridgeModel>(&self, _: M::Pk) -> Result<Option<M>, StoreError> {
        Ok(None)
    }
    async fn list<M: BridgeModel>(&self, _: Query<M>) -> Result<Vec<M>, StoreError> {
        Ok(Vec::new())
    }
    async fn count<M: BridgeModel>(&self, _: Query<M>) -> Result<u64, StoreError> {
        Err(StoreError::Backend(
            "database error 23514: value 's3cr3t' violates check".into(),
        ))
    }
    async fn insert<M: BridgeModel>(&self, _: M::New) -> Result<M, StoreError> {
        Err(StoreError::Refused("no".into()))
    }
    async fn update<M: BridgeModel>(&self, _: M::Pk, _: M::Changes) -> Result<M, StoreError> {
        Err(StoreError::Refused("no".into()))
    }
    async fn save<M: BridgeModel>(&self, _: M) -> Result<M, StoreError> {
        Err(StoreError::Refused("no".into()))
    }
    async fn delete<M: BridgeModel>(&self, _: M::Pk) -> Result<Deleted, StoreError> {
        Ok(Deleted::default())
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        _: &str,
        _: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        Ok(Vec::new())
    }
    async fn update_where<M: BridgeModel>(
        &self,
        _: Query<M>,
        _: M::Changes,
    ) -> Result<u64, StoreError> {
        Ok(0)
    }
}

static LOGGED: std::sync::Mutex<Vec<(u64, String)>> = std::sync::Mutex::new(Vec::new());

fn log_error(event: &ErrorEvent<'_>) {
    assert!(event.connection > 0);
    LOGGED
        .lock()
        .unwrap()
        .push((event.request, event.error.to_string()));
}

/// The operator's hook gets the whole error; the client gets the request's id only.
#[tokio::test]
async fn the_operators_hook_sees_what_the_client_does_not() {
    let limits = Limits::default().on_error(log_error);
    let (remote, _server) =
        client(Arc::new(Failing), allow_all(), Reader { author: 1 }, limits).await;
    let err = remote.count(Query::<Book>::all()).await.unwrap_err();
    assert_eq!(
        err,
        StoreError::Backend("request 1 failed on the server".into())
    );
    let logged = LOGGED.lock().unwrap().clone();
    assert_eq!(
        logged,
        [(
            1,
            "database error 23514: value 's3cr3t' violates check".to_owned()
        )]
    );
}
