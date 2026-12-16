//! The review's attacks on `serve` (tool 0.5, Tasks 4 and 5), kept: an authenticated caller, author 1 (the
//! "family"), under a policy shaped like the todo app's, tries to read, write and delete outside
//! its rows through a raw peer speaking the protocol to `serve` on a `MemoryStore`.
//!
//! Each test asserts the SECURE behaviour: a failing test is a finding.

#![cfg(feature = "remote")]

mod library;

use std::sync::Arc;
use std::time::Duration;

use django_orm_bridge::remote::protocol::{Hello, Op, Request, Welcome};
use django_orm_bridge::remote::transport::{Loopback, Transport, TransportError, loopback};
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, ServeError, serve};
use django_orm_bridge::{
    AtomicUnit, BridgeModel, Deleted, MemoryStore, ModelMeta, Q, Query, Store, StoreError, Value,
};
use library::{Author, Badge, Book, BookTags, Loan, Note, Review, Tag, author, book, tag};
use serde_json::json;

const SCHEMA: &str = "library-schema";

static LIBRARY: std::sync::LazyLock<Vec<&'static ModelMeta>> =
    std::sync::LazyLock::new(|| library::REGISTRY.iter().collect());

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

#[derive(Clone)]
struct Member {
    family: i64,
}

/// The todo app's shape: Book = todo (family = author_id), read/write only my family's;
/// `pages` = created_by (set on insert), `price` read-only; Author (family) readable in full so
/// the reverse relation is an oracle candidate; Tag readable only "fun"; one expression named;
/// everything else denied.
fn family_policy() -> Policy<Member> {
    Policy::deny_all()
        .read::<Author, _>(|_| Some(Q::all()))
        .read::<Book, _>(|m: &Member| Some(book::AUTHOR_ID.exact(m.family)))
        .insert::<Book, _>(|m: &Member| Some(book::AUTHOR_ID.exact(m.family)))
        .update::<Book, _>(|m: &Member| Some(book::AUTHOR_ID.exact(m.family)))
        .delete::<Book, _>(|m: &Member| Some(book::AUTHOR_ID.exact(m.family)))
        .read::<Tag, _>(|_| Some(tag::SLUG.exact("fun")))
        .set_on_insert(book::PAGES, |_| Some(42))
        .readonly_fields::<Book>(["price"])
        .expression::<Author>("book_count")
}

struct Peer {
    p: Loopback,
    id: u64,
}

impl Peer {
    async fn call(&mut self, op: Op) -> Value {
        self.id += 1;
        let id = self.id;
        self.p
            .send(serde_json::to_string(&Request { id, op }).unwrap())
            .await
            .unwrap();
        let v: Value = serde_json::from_str(&self.p.recv().await.unwrap().unwrap()).unwrap();
        assert_eq!(v["id"], id, "{v}");
        v
    }
}

async fn greet(peer: &mut Loopback) {
    peer.send(
        serde_json::to_string(&Hello {
            protocol: 1,
            schema: SCHEMA.into(),
        })
        .unwrap(),
    )
    .await
    .unwrap();
    let w: Welcome = serde_json::from_str(&peer.recv().await.unwrap().unwrap()).unwrap();
    assert!(matches!(w, Welcome::Accepted { .. }));
}

async fn attacker(
    store: Arc<MemoryStore>,
    policy: Policy<Member>,
) -> (Peer, tokio::task::JoinHandle<Result<(), ServeError>>) {
    let (mut near, far) = loopback();
    let server = tokio::spawn(async move {
        serve(
            far,
            &*store,
            &Library,
            &policy,
            Member { family: 1 },
            Limits::default(),
        )
        .await
    });
    greet(&mut near).await;
    (Peer { p: near, id: 0 }, server)
}

fn q<M: BridgeModel>(query: Query<M>) -> django_orm_bridge::RawQuery {
    query.into_raw()
}

fn books() -> Query<Book> {
    Query::<Book>::all()
}

fn list(model: &str, query: django_orm_bridge::RawQuery) -> Op {
    Op::List {
        model: model.into(),
        query,
    }
}

fn count(model: &str, query: django_orm_bridge::RawQuery) -> Op {
    Op::Count {
        model: model.into(),
        query,
    }
}

async fn all_books(store: &MemoryStore) -> Vec<Book> {
    let mut b = store.list(books()).await.unwrap();
    b.sort_by_key(|b| b.id);
    b
}

// --- 1. reads -------------------------------------------------------------------------------------

#[tokio::test]
async fn read_outside_is_missing_on_every_op() {
    let store = Arc::new(library::store());
    let (mut peer, _s) = attacker(store.clone(), family_policy()).await;
    // get: other family's row vs a missing row
    let other = peer
        .call(Op::Get {
            model: "library.Book".into(),
            pk: json!(3),
        })
        .await;
    let missing = peer
        .call(Op::Get {
            model: "library.Book".into(),
            pk: json!(999),
        })
        .await;
    assert_eq!(other["ok"], missing["ok"], "{other} / {missing}");
    // list / count by the family column
    let r = peer
        .call(list(
            "library.Book",
            q(books().filter(book::AUTHOR_ID.exact(2)).unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"rows": []}), "{r}");
    let r = peer.call(count("library.Book", q(books()))).await;
    assert_eq!(r["ok"], json!({"count": 2}), "{r}");
    // exclude / negation do not widen
    let r = peer
        .call(count(
            "library.Book",
            q(books().exclude(book::AUTHOR_ID.exact(1)).unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 0}), "{r}");
    let r = peer
        .call(count(
            "library.Book",
            q(books()
                .filter(book::AUTHOR_ID.exact(1) | !book::AUTHOR_ID.exact(1))
                .unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 2}), "{r}");
    // in / range / isnull on the family column
    let r = peer
        .call(count(
            "library.Book",
            q(books().filter(book::AUTHOR_ID.is_in([1, 2, 3])).unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 2}), "{r}");
    // update_where / delete_where as probes: nothing outside is touched or counted
    let r = peer
        .call(Op::UpdateWhere {
            model: "library.Book".into(),
            query: q(books().filter(book::TITLE.exact("Coffee")).unwrap()),
            changes: json!({"title": "probe"}),
        })
        .await;
    assert_eq!(r["ok"], json!({"count": 0}), "{r}");
    let r = peer
        .call(Op::DeleteWhere {
            model: "library.Book".into(),
            query: q(books().filter(book::TITLE.exact("Coffee")).unwrap()),
        })
        .await;
    assert_eq!(r["ok"]["deleted"]["total"], json!(0), "{r}");
    assert_eq!(all_books(&store).await.len(), 4);
    assert_eq!(all_books(&store).await[2].title, "Coffee");
    // max_rows: refused, not cut
    let (mut peer2, _s2) = attacker(store.clone(), family_policy().max_rows(1)).await;
    let r = peer2.call(list("library.Book", q(books()))).await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // ... but an offset steps through the rows one by one: max_rows is no total cap (by design)
    let r = peer2
        .call(list("library.Book", q(books().slice(1, Some(2)))))
        .await;
    assert_eq!(r["ok"]["rows"].as_array().map(Vec::len), Some(1), "{r}");
}

#[tokio::test]
async fn via_oracles_are_narrowed() {
    let store = Arc::new(library::store());
    let (mut peer, _s) = attacker(store.clone(), family_policy()).await;
    // reverse FK: authors by the title of a book of another family ("Coffee", author 2)
    let r = peer
        .call(count(
            "library.Author",
            q(Query::<Author>::all()
                .filter(author::BOOKS.via(book::TITLE.exact("Coffee")))
                .unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 0}), "reverse via: {r}");
    // exclude across it: no author is hidden by the other family's books
    let r = peer
        .call(count(
            "library.Author",
            q(Query::<Author>::all()
                .exclude(author::BOOKS.via(book::TITLE.exact("Coffee")))
                .unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 3}), "reverse not-via: {r}");
    // has-any across a relation: author 2 has books, but none readable
    let r = peer
        .call(list(
            "library.Author",
            q(Query::<Author>::all()
                .filter(author::BOOKS.exists())
                .unwrap()
                .order_by([author::ID.asc()])
                .unwrap()),
        ))
        .await;
    assert_eq!(
        r["ok"]["rows"].as_array().unwrap().len(),
        1,
        "exists via: {r}"
    );
    // many-to-many into a narrowed model: "drinks" is not readable
    let r = peer
        .call(count(
            "library.Book",
            q(books()
                .filter(book::TAGS.via(tag::SLUG.exact("drinks")))
                .unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 0}), "m2m via: {r}");
    let r = peer
        .call(count(
            "library.Book",
            q(books()
                .exclude(book::TAGS.via(tag::SLUG.exact("drinks")))
                .unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 2}), "m2m not-via: {r}");
    // a relation into a model without a read rule: refused, same text whatever the data
    let a = peer
        .call(count(
            "library.Book",
            q(books().filter(!book::REVIEWS.exists()).unwrap()),
        ))
        .await;
    let b = peer
        .call(count(
            "library.Book",
            q(books().filter(book::REVIEWS.exists()).unwrap()),
        ))
        .await;
    assert_eq!(a["error"], b["error"], "{a} / {b}");
    assert_eq!(a["error"]["kind"], "refused", "{a}");
    // forward FK into Author is readable in full: fine, but via author into a narrowed Book
    // from Tag (m2m reverse): books of tag "fun" that are not mine
    let r = peer
        .call(count(
            "library.Tag",
            q(Query::<Tag>::all()
                .filter(tag::BOOKS.via(book::AUTHOR_ID.exact(2)))
                .unwrap()),
        ))
        .await;
    assert_eq!(r["ok"], json!({"count": 0}), "m2m reverse via: {r}");
}

#[tokio::test]
async fn expressions_and_unknown_things_are_refused_alike() {
    let store = Arc::new(library::store());
    let (mut peer, _s) = attacker(store.clone(), family_policy()).await;
    // expression_values for an author: allowed (named); for a model without a rule: refused
    let r = peer
        .call(Op::ExpressionValues {
            model: "library.Book".into(),
            name: "nope".into(),
            pks: vec![json!(1)],
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // a reserved op
    let r = peer
        .call(Op::Subscribe {
            model: "library.Book".into(),
            query: q(books()),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // unknown model vs known model without rule: same text shape
    let a = peer.call(count("library.Nope", q(books()))).await;
    let b = peer.call(count("library.Note", q(books()))).await;
    eprintln!("unknown: {a}\nno rule: {b}");
}

// --- 2. writes ------------------------------------------------------------------------------------

#[tokio::test]
async fn writes_outside_are_refused_and_leave_nothing() {
    let store = Arc::new(library::store());
    let (mut peer, _s) = attacker(store.clone(), family_policy()).await;
    let before = all_books(&store).await;
    // insert into family 2
    let r = peer
        .call(Op::Insert {
            model: "library.Book".into(),
            new: json!({"author_id": 2, "title": "planted"}),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // insert with an explicit key of another family's row: Conflict tells the key exists
    let taken = peer
        .call(Op::Insert {
            model: "library.Book".into(),
            new: json!({"id": 3, "author_id": 1, "title": "x"}),
        })
        .await;
    eprintln!("insert on a taken key of another family: {taken}");
    // update that moves my row out
    let r = peer
        .call(Op::Update {
            model: "library.Book".into(),
            pk: json!(1),
            changes: json!({"author_id": 2}),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // update of another family's row: as missing
    let a = peer
        .call(Op::Update {
            model: "library.Book".into(),
            pk: json!(3),
            changes: json!({"author_id": 1}),
        })
        .await;
    let b = peer
        .call(Op::Update {
            model: "library.Book".into(),
            pk: json!(999),
            changes: json!({"author_id": 1}),
        })
        .await;
    assert_eq!(a["error"], b["error"], "{a} / {b}");
    // save onto another family's key, as mine and as theirs
    for author in [1, 2] {
        let r = peer
            .call(Op::Save {
                model: "library.Book".into(),
                row: json!({"id": 3, "author_id": author, "title": "stolen", "pages": 300, "price": "20.00"}),
            })
            .await;
        assert_eq!(r["error"]["kind"], "refused", "{r}");
    }
    // update_where moving everything out (both of my rows), atomically
    let r = peer
        .call(Op::UpdateWhere {
            model: "library.Book".into(),
            query: q(books()),
            changes: json!({"author_id": 2}),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // save-insert into family 2
    let r = peer
        .call(Op::Save {
            model: "library.Book".into(),
            row: json!({"id": 50, "author_id": 2, "title": "x", "pages": null, "price": null}),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    assert_eq!(all_books(&store).await, before);
}

#[tokio::test]
async fn readonly_and_set_on_insert_cannot_be_set() {
    let store = Arc::new(library::store());
    let (mut peer, _s) = attacker(store.clone(), family_policy()).await;
    let before = all_books(&store).await;
    // (a field set on insert is forced on an insert, never refused: see below)
    for op in [
        Op::Insert {
            model: "library.Book".into(),
            new: json!({"author_id": 1, "title": "t", "price": "1.00"}),
        },
        Op::Update {
            model: "library.Book".into(),
            pk: json!(1),
            changes: json!({"pages": 7}),
        },
        Op::Update {
            model: "library.Book".into(),
            pk: json!(1),
            changes: json!({"price": "0.01"}),
        },
        Op::UpdateWhere {
            model: "library.Book".into(),
            query: q(books()),
            changes: json!({"pages": 7}),
        },
        Op::Save {
            model: "library.Book".into(),
            row: json!({"id": 1, "author_id": 1, "title": "Tea time", "pages": 7, "price": "9.50"}),
        },
        Op::Save {
            model: "library.Book".into(),
            row: json!({"id": 1, "author_id": 1, "title": "Tea time", "pages": 100, "price": "0.01"}),
        },
        // save-insert with a read-only value
        Op::Save {
            model: "library.Book".into(),
            row: json!({"id": 60, "author_id": 1, "title": "t", "pages": null, "price": "0.01"}),
        },
    ] {
        let r = peer.call(op).await;
        assert_eq!(r["error"]["kind"], "refused", "{r}");
    }
    assert_eq!(all_books(&store).await, before);
    // set_on_insert wins on an insert (whatever the request says) and on a save-insert
    let r = peer
        .call(Op::Insert {
            model: "library.Book".into(),
            new: json!({"author_id": 1, "title": "t"}),
        })
        .await;
    assert_eq!(r["ok"]["row"]["pages"], 42, "{r}");
    let r = peer
        .call(Op::Insert {
            model: "library.Book".into(),
            new: json!({"author_id": 1, "title": "t", "pages": 7}),
        })
        .await;
    assert_eq!(r["ok"]["row"]["pages"], 42, "{r}");
    let r = peer
        .call(Op::Save {
            model: "library.Book".into(),
            row: json!({"id": 61, "author_id": 1, "title": "t", "pages": 7, "price": null}),
        })
        .await;
    assert_eq!(r["ok"]["row"]["pages"], 42, "{r}");
}

// --- 3. delete cascades ---------------------------------------------------------------------------

#[tokio::test]
async fn cascades_stop_at_the_policy() {
    let store = Arc::new(library::store());
    // my second book gets a Loan (PROTECT) to see what a refusal says about an unreadable row
    store
        .load_json("library.Loan", [json!({"id": 9, "book_id": 2})])
        .unwrap();
    let (mut peer, _s) = attacker(store.clone(), family_policy()).await;
    // book 1: a Note (CASCADE, no rule) and a Review (SET_NULL, no rule)
    let r = peer
        .call(Op::Delete {
            model: "library.Book".into(),
            pk: json!(1),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    let r = peer
        .call(Op::DeleteWhere {
            model: "library.Book".into(),
            query: q(books()),
        })
        .await;
    assert_eq!(r["error"]["kind"], "refused", "{r}");
    // a sliced delete_where is the store's to refuse (the walk is skipped on that path)
    let r = peer
        .call(Op::DeleteWhere {
            model: "library.Book".into(),
            query: q(books().filter(book::ID.exact(1)).unwrap().slice(0, Some(1))),
        })
        .await;
    assert_eq!(r["error"]["kind"], "query", "{r}");
    assert_eq!(all_books(&store).await.len(), 4);
    assert_eq!(store.list(Query::<Note>::all()).await.unwrap().len(), 1);
    // book 2: PROTECTed by a Loan the caller may not read: what does the refusal say?
    let r = peer
        .call(Op::Delete {
            model: "library.Book".into(),
            pk: json!(2),
        })
        .await;
    eprintln!("delete of my row protected by an unreadable row: {r}");
    // Note RESTRICT: author delete is not allowed anyway; check the MemoryStore restrict text
    let all = Policy::<Member>::deny_all()
        .read::<Author, _>(|_| Some(Q::all()))
        .delete::<Author, _>(|_| Some(Q::all()))
        .delete::<Book, _>(|_| Some(Q::all()))
        .update::<Badge, _>(|_| Some(Q::all()));
    let (mut peer3, _s3) = attacker(store.clone(), all).await;
    // a Note (no read rule) RESTRICTs author 3, who has no books: the walk passes, the store refuses
    store
        .load_json(
            "library.Note",
            [json!({"id": 77, "author_id": 3, "book_id": 3})],
        )
        .unwrap();
    let r = peer3
        .call(Op::Delete {
            model: "library.Author".into(),
            pk: json!(3),
        })
        .await;
    eprintln!("restrict refusal: {r}");
    assert!(
        !r["error"]["message"].as_str().unwrap_or("").contains("77"),
        "the refusal names the key of a row the caller may not read: {r}"
    );
}

// --- 4. the server loop ---------------------------------------------------------------------------

#[tokio::test]
async fn messages_before_and_after_hello() {
    // a request first
    let (mut near, far) = loopback();
    let store = library::store();
    let server = tokio::spawn(async move {
        serve(
            far,
            &store,
            &Library,
            &family_policy(),
            Member { family: 1 },
            Limits::default(),
        )
        .await
    });
    near.send(json!({"id": 1, "op": "count", "model": "library.Book", "query": {}}).to_string())
        .await
        .unwrap();
    let r: Value = serde_json::from_str(&near.recv().await.unwrap().unwrap()).unwrap();
    assert!(r.get("closing").is_some(), "{r}");
    assert!(matches!(
        server.await.unwrap(),
        Err(ServeError::Protocol(_))
    ));
    // a second hello
    let store = Arc::new(library::store());
    let (mut peer, server) = attacker(store, family_policy()).await;
    peer.p
        .send(json!({"hello": {"protocol": 1, "schema": "other"}}).to_string())
        .await
        .unwrap();
    let r: Value = serde_json::from_str(&peer.p.recv().await.unwrap().unwrap()).unwrap();
    assert!(r.get("closing").is_some(), "{r}");
    assert!(server.await.unwrap().is_err());
}

/// A transport whose sends never complete after the first `ok` (a client that stopped reading
/// and whose TCP window is full).
struct Stuck {
    inner: Loopback,
    sent: usize,
}

impl Transport for Stuck {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        self.sent += 1;
        if self.sent > 1 {
            std::future::pending::<()>().await;
        }
        self.inner.send(text).await
    }
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        self.inner.recv().await
    }
}

/// A MemoryStore whose atomic unit holds a lock shared by every connection for a moment (as a
/// transaction holds a pool connection and row locks), then runs.
struct Locking {
    inner: Arc<MemoryStore>,
    lock: Arc<std::sync::atomic::AtomicBool>,
}

macro_rules! delegate {
    ($store:ty) => {
        impl Store for $store {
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
            async fn delete_where<M: BridgeModel>(
                &self,
                query: Query<M>,
            ) -> Result<Deleted, StoreError> {
                self.inner.delete_where(query).await
            }
            async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
                use std::sync::atomic::Ordering::SeqCst;
                while self
                    .lock
                    .compare_exchange(false, true, SeqCst, SeqCst)
                    .is_err()
                {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                let done = self.inner.atomic(unit).await;
                self.lock.store(false, SeqCst);
                done
            }
        }
    };
}

delegate!(Locking);

/// Review Focus 4: a client that stops reading freezes its in-flight requests where they are,
/// including one inside an atomic unit; whatever that unit holds (on SeaOrmStore: a pool
/// connection, an open transaction, row locks) is held as long as the client likes, and other
/// connections wait on it.
#[tokio::test(flavor = "multi_thread")]
async fn a_client_that_never_reads_does_not_freeze_other_connections() {
    let memory = Arc::new(library::store());
    let lock = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let policy = Arc::new(family_policy());
    // the attacker
    let (mut near, far) = loopback();
    let store = Locking {
        inner: memory.clone(),
        lock: lock.clone(),
    };
    let p = policy.clone();
    let _attacker = tokio::spawn(async move {
        serve(
            Stuck {
                inner: far,
                sent: 0,
            },
            &store,
            &Library,
            &*p,
            Member { family: 1 },
            Limits::default(),
        )
        .await
    });
    greet(&mut near).await;
    // a write (enters its unit, holds the lock) then a read (answered first: the send hangs)
    near.send(
        serde_json::to_string(&Request {
            id: 1,
            op: Op::Update {
                model: "library.Book".into(),
                pk: json!(1),
                changes: json!({"title": "a"}),
            },
        })
        .unwrap(),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(20)).await;
    near.send(
        serde_json::to_string(&Request {
            id: 2,
            op: Op::Get {
                model: "library.Book".into(),
                pk: json!(1),
            },
        })
        .unwrap(),
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    // the victim, another member of family 1 on another connection
    let (vnear, vfar) = loopback();
    let store = Locking {
        inner: memory.clone(),
        lock: lock.clone(),
    };
    let p = policy.clone();
    tokio::spawn(async move {
        serve(
            vfar,
            &store,
            &Library,
            &*p,
            Member { family: 1 },
            Limits::default(),
        )
        .await
    });
    let mut victim = vnear;
    greet(&mut victim).await;
    let mut victim = Peer { p: victim, id: 0 };
    let answered = tokio::time::timeout(
        Duration::from_secs(3),
        victim.call(Op::Update {
            model: "library.Book".into(),
            pk: json!(2),
            changes: json!({"title": "b"}),
        }),
    )
    .await;
    assert!(
        answered.is_ok(),
        "the victim's write waits forever on the attacker's frozen unit"
    );
}

// --- 5. Store::atomic -----------------------------------------------------------------------------

struct Nested;

impl AtomicUnit for Nested {
    type Output = ();
    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        store
            .insert::<Book>(library::row(json!({"author_id": 1, "title": "outer"})))
            .await?;
        store.atomic(Inner).await
    }
}

struct Inner;

impl AtomicUnit for Inner {
    type Output = ();
    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        store
            .insert::<Book>(library::row(json!({"author_id": 1, "title": "inner"})))
            .await?;
        Ok(())
    }
}

/// `Store::atomic` nested (a savepoint on SeaOrmStore, says the rustdoc) on MemoryStore.
#[tokio::test]
async fn nested_atomic_on_memory_store_does_not_hang() {
    let store = library::store();
    let done = tokio::time::timeout(Duration::from_secs(2), store.atomic(Nested)).await;
    assert!(
        done.is_ok(),
        "nested MemoryStore::atomic deadlocks on its own gate"
    );
}

/// A unit that waits for something (as any unit that awaits more than store calls), and fails.
struct WaitThenFail(Arc<std::sync::atomic::AtomicBool>);

impl AtomicUnit for WaitThenFail {
    type Output = ();
    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        store
            .insert::<Book>(library::row(
                json!({"author_id": 1, "title": "mine, undone"}),
            ))
            .await?;
        while !self.0.load(std::sync::atomic::Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(StoreError::Refused("no".into()))
    }
}

/// Concern 3: a failed unit restores its snapshot, undoing a write made meanwhile outside a unit
/// (by the application itself, on the same MemoryStore).
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_unit_does_not_undo_anothers_write() {
    let store = Arc::new(library::store());
    let go = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let rx = go.clone();
    let s = store.clone();
    let unit = tokio::spawn(async move { s.atomic(WaitThenFail(rx)).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    // the other writer waits for the open unit (every write takes the gate of the units)
    let s = store.clone();
    let other = tokio::spawn(async move {
        s.insert::<Book>(library::row(
            json!({"author_id": 2, "title": "someone else's"}),
        ))
        .await
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    go.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(unit.await.unwrap().is_err());
    other.await.unwrap().unwrap();
    let titles: Vec<String> = all_books(&store)
        .await
        .into_iter()
        .map(|b| b.title)
        .collect();
    assert!(
        titles.contains(&"someone else's".to_owned()),
        "another writer's committed row was undone: {titles:?}"
    );
}

/// Serve-only: two connections on one MemoryStore, one refused write each in a loop, the other
/// committing writes: no committed write is lost (rules concern 3 out for `serve`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn under_serve_a_refused_write_never_undoes_another_connections_write() {
    let store = Arc::new(library::store());
    let (mut bad, _s1) = attacker(store.clone(), family_policy()).await;
    let (mut good, _s2) = attacker(store.clone(), family_policy()).await;
    let b = tokio::spawn(async move {
        for _ in 0..300 {
            let r = bad
                .call(Op::Insert {
                    model: "library.Book".into(),
                    new: json!({"author_id": 2, "title": "planted"}),
                })
                .await;
            assert_eq!(r["error"]["kind"], "refused");
        }
    });
    let mut ids = Vec::new();
    for i in 0..300 {
        let r = good
            .call(Op::Insert {
                model: "library.Book".into(),
                new: json!({"author_id": 1, "title": format!("g{i}")}),
            })
            .await;
        ids.push(r["ok"]["row"]["id"].as_i64().unwrap());
    }
    b.await.unwrap();
    let n = store
        .count(books().filter(book::TITLE.startswith("g")).unwrap())
        .await
        .unwrap();
    assert_eq!(n, 300);
    assert_eq!(
        store
            .count(books().filter(book::AUTHOR_ID.exact(2)).unwrap())
            .await
            .unwrap(),
        2
    );
}

/// A write's answer is the stored row: with an update rule wider than the read rule (here: any
/// member may mark any book, but reads only its family's), an empty update reads any row.
#[tokio::test]
async fn a_write_answer_does_not_read_past_the_read_rule() {
    let store = Arc::new(library::store());
    let policy = Policy::<Member>::deny_all()
        .read::<Book, _>(|m: &Member| Some(book::AUTHOR_ID.exact(m.family)))
        .update::<Book, _>(|_| Some(Q::all()));
    let (mut peer, _s) = attacker(store, policy).await;
    let read = peer
        .call(Op::Get {
            model: "library.Book".into(),
            pk: json!(3),
        })
        .await;
    assert_eq!(read["ok"], json!({"row": null}), "{read}");
    let r = peer
        .call(Op::Update {
            model: "library.Book".into(),
            pk: json!(3),
            changes: json!({}),
        })
        .await;
    assert!(
        r["ok"]["row"].is_null(),
        "an update answers a row the caller may not read: {r}"
    );
}
