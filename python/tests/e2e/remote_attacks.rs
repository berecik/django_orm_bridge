//! The review's attacks on `serve` over `SeaOrmStore` on the connection itself (real `BEGIN` /
//! `COMMIT`, not a savepoint), kept (tool 0.5, Tasks 4 and 5): a client that stops reading holds
//! no transaction and blocks no other connection; rows moved out or planted are rolled back; a
//! unit nested in a unit is a savepoint, as on `MemoryStore`.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py` and run on its own (it commits
//! to the database and puts the rows back), after the other proofs.

#![cfg(all(feature = "seaorm", feature = "remote-tokio"))]

use std::sync::Arc;
use std::time::Duration;

use django_models::remote::{Models, SCHEMA};
use django_models::shop::product;
use django_orm_bridge::remote::protocol::{Hello, Op, Request};
use django_orm_bridge::remote::transport::{Loopback, Transport, TransportError, loopback};
use django_orm_bridge::remote::{Limits, Policy, RemoteStore, serve};
use django_orm_bridge::{Q, Query, SeaOrmStore, Store};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, Statement};
use serde_json::{Value, json};

async fn connect() -> DatabaseConnection {
    Database::connect(std::env::var("DATABASE_URL").unwrap()).await.unwrap()
}

#[derive(Clone)]
struct Staff {
    shop: i64,
}

fn policy() -> Policy<Staff> {
    Policy::deny_all()
        .read::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
        .update::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
        .insert::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
}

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

async fn idle_in_transaction(db: &DatabaseConnection) -> i64 {
    let row = db
        .query_one(Statement::from_string(
            db.get_database_backend(),
            "select count(*) as n from pg_stat_activity where datname = current_database() and state like 'idle in transaction%'",
        ))
        .await
        .unwrap()
        .unwrap();
    row.try_get("", "n").unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_client_that_stops_reading_holds_transactions_and_row_locks() {
    let db = connect().await;
    let diag = connect().await;
    let store = Arc::new(SeaOrmStore::new(db.clone()));
    let p = store
        .list(Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(2)).unwrap())
        .await
        .unwrap()[0]
        .clone();
    let pol = Arc::new(policy());
    // the attacker, a member of shop 2: five updates of its own product, then stops reading
    let (mut near, far) = loopback();
    let (s, pp) = (store.clone(), pol.clone());
    let attacker = tokio::spawn(async move {
        serve(Stuck { inner: far, sent: 0 }, &*s, &Models, &*pp, Staff { shop: 2 }, Limits::default()).await
    });
    near.send(serde_json::to_string(&Hello { protocol: 1, schema: SCHEMA.into() }).unwrap()).await.unwrap();
    let _welcome = near.recv().await.unwrap().unwrap();
    for id in 1..=32u64 {
        let op = Op::Update { model: "shop.Product".into(), pk: json!(p.id), changes: json!({"title": format!("a{id}")}) };
        near.send(serde_json::to_string(&Request { id, op }).unwrap()).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    let frozen = idle_in_transaction(&diag).await;
    for row in diag.query_all(Statement::from_string(diag.get_database_backend(),
        "select state, left(query, 90) as q from pg_stat_activity where datname = current_database() and pid <> pg_backend_pid()")).await.unwrap() {
        let state: Option<String> = row.try_get("", "state").unwrap();
        let q: Option<String> = row.try_get("", "q").unwrap();
        println!("review:   {state:?} {q:?}");
    }
    println!("review: idle in transaction after the attacker stopped reading: {frozen}");
    assert_eq!(frozen, 0, "the attacker's units wait on the peer inside their transactions");
    // the victim: another member of shop 2, on another connection, updates the same product
    let (vnear, vfar) = loopback();
    let (s, pp) = (store.clone(), pol.clone());
    tokio::spawn(async move { serve(vfar, &*s, &Models, &*pp, Staff { shop: 2 }, Limits::default()).await });
    let (remote, driver) = RemoteStore::connect(vnear, SCHEMA).await.unwrap();
    tokio::spawn(driver);
    let victim = tokio::time::timeout(
        Duration::from_secs(5),
        remote.update::<product::Model>(p.id, serde_json::from_value(json!({"title": "victim"})).unwrap()),
    )
    .await;
    println!("review: victim's update within 5 s: {:?}", victim.as_ref().map(|r| r.is_ok()));
    // the attacker's connection is dropped (as on a disconnect): is anything left behind?
    attacker.abort();
    let ended = attacker.await;
    println!("review: attacker task ended, panicked: {}", ended.as_ref().err().is_some_and(|e| e.is_panic()));
    tokio::time::sleep(Duration::from_secs(1)).await;
    let left = idle_in_transaction(&diag).await;
    println!("review: idle in transaction after the drop: {left}");
    assert_eq!(left, 0);
    let after = tokio::time::timeout(
        Duration::from_secs(5),
        remote.update::<product::Model>(p.id, serde_json::from_value(json!({"title": "victim2"})).unwrap()),
    )
    .await;
    println!("review: victim's second update within 5 s: {:?}", after.as_ref().map(|r| r.is_ok()));
    let now = SeaOrmStore::new(diag.clone()).get::<product::Model>(p.id).await.unwrap().unwrap();
    println!("review: title now {:?}", now.title);
    // restore
    SeaOrmStore::new(diag.clone())
        .update::<product::Model>(p.id, serde_json::from_value(json!({"title": p.title})).unwrap())
        .await
        .unwrap();
    assert!(victim.is_ok_and(|r| r.is_ok()), "the victim waits on the attacker's frozen transaction");
    assert!(after.is_ok_and(|r| r.is_ok()));
    println!("attacks: a client that stops reading holds no transaction");
}

/// Focus 2 on a connection-level SeaOrmStore (real BEGIN/COMMIT, not a savepoint).
#[tokio::test(flavor = "multi_thread")]
async fn moved_and_planted_rows_are_rolled_back_on_real_transactions() {
    let db = connect().await;
    let store = SeaOrmStore::new(db.clone());
    let mine = store
        .list(Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(2)).unwrap())
        .await
        .unwrap();
    let before_total = store.count(Query::<product::Model>::all()).await.unwrap();
    let pol = policy();
    let (near, far) = loopback();
    let server = serve(far, &store, &Models, &pol, Staff { shop: 2 }, Limits::default());
    let client = async {
        let (remote, driver) = RemoteStore::connect(near, SCHEMA).await.unwrap();
        let work = async {
            let moved = remote
                .update::<product::Model>(mine[0].id, serde_json::from_value(json!({"shop_id": 4})).unwrap())
                .await;
            let planted = remote
                .insert::<product::Model>(serde_json::from_value(json!({"shop_id": 4, "title": "planted"})).unwrap())
                .await;
            let all = remote
                .update_where::<product::Model>(Query::all(), serde_json::from_value(json!({"shop_id": 5})).unwrap())
                .await;
            // the Conflict oracle on a key of another shop
            let other = Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(4)).unwrap();
            let _ = other;
            drop(remote);
            (moved, planted, all)
        };
        let (found, _) = tokio::join!(work, driver);
        found
    };
    let (_, (moved, planted, all)) = tokio::join!(server, client);
    println!("review: moved {moved:?}\nreview: planted {:?}\nreview: update_where {all:?}", planted.as_ref().map(|p| p.id));
    assert!(moved.is_err() && planted.is_err() && all.is_err());
    let again = store
        .list(Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(2)).unwrap())
        .await
        .unwrap();
    assert_eq!(again, mine);
    assert_eq!(store.count(Query::<product::Model>::all()).await.unwrap(), before_total);
    let _ = (Q::<product::Model>::all(),);
    let _: Option<Value> = None;
}

/// Inserts a product, then runs `inner` nested, then fails when `fail`.
struct Unit {
    shop: i64,
    title: &'static str,
    inner: Option<Box<Unit>>,
    fail: bool,
}

impl django_orm_bridge::AtomicUnit for Unit {
    type Output = ();

    async fn run<S: Store>(self, store: &S) -> Result<(), django_orm_bridge::StoreError> {
        store
            .insert::<product::Model>(serde_json::from_value(json!({"shop_id": self.shop, "title": self.title})).unwrap())
            .await?;
        if let Some(inner) = self.inner {
            // the outer unit goes on after its savepoint failed
            let _ = Box::pin(store.atomic(*inner)).await;
        }
        if self.fail {
            return Err(django_orm_bridge::StoreError::Refused("no".into()));
        }
        Ok(())
    }
}

/// A unit nested in a unit is a savepoint on `SeaOrmStore`, as on `MemoryStore`.
#[tokio::test]
async fn a_nested_unit_is_a_savepoint() {
    let store = SeaOrmStore::new(connect().await).begin().await.unwrap();
    let shop = store.list(Query::<product::Model>::all()).await.unwrap()[0].shop_id;
    let titled = |t: &'static str| Query::<product::Model>::all().filter(product::fields::TITLE.exact(t)).unwrap();
    let unit = |title, inner: Option<Unit>, fail| Unit { shop, title, inner: inner.map(Box::new), fail };
    store.atomic(unit("outer", Some(unit("inner", None, false)), false)).await.unwrap();
    assert_eq!((store.count(titled("outer")).await.unwrap(), store.count(titled("inner")).await.unwrap()), (1, 1));
    store.atomic(unit("outer2", Some(unit("inner2", None, true)), false)).await.unwrap();
    assert_eq!((store.count(titled("outer2")).await.unwrap(), store.count(titled("inner2")).await.unwrap()), (1, 0));
    assert!(store.atomic(unit("outer3", Some(unit("inner3", None, false)), true)).await.is_err());
    assert_eq!((store.count(titled("outer3")).await.unwrap(), store.count(titled("inner3")).await.unwrap()), (0, 0));
    store.rollback().await.unwrap();
    println!("attacks: a nested unit is a savepoint");
}
