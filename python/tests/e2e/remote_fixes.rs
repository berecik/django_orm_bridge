//! The fixes of 0.5.1 on the database (features `seaorm` and `remote-tokio`), through `serve` on
//! `SeaOrmStore` and on `MemoryStore`: a `null` for a field that is not nullable is refused, the
//! JSON value `null` of a JSON field is saved and read back, and a row read before another update
//! is saved, its `auto_now` and `auto_now_add` fields the store's.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes `DATABASE_URL`
//! and `BRIDGE_QUERIES_FILE`. A test binary of its own, so it runs after `remote_serve.rs`'s
//! proofs, not beside them; it reads the rows Django wrote and writes only a shop of its own, in a
//! transaction rolled back: nothing here changes the database.

#![cfg(all(feature = "seaorm", feature = "remote-tokio"))]

use django_models::remote::{Models, SCHEMA, models};
use django_models::shop::shop;
use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Limits, Policy, RemoteStore, serve};
use django_orm_bridge::{MemoryStore, Q, Query, SeaOrmStore, Store, StoreError};
use sea_orm::{Database, DatabaseConnection};
use serde_json::json;

async fn connect() -> DatabaseConnection {
    Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL names the migrated database"))
        .await
        .expect("the database")
}

fn allow_all() -> Policy<()> {
    Policy::allow_all(&Models, models())
}

/// `ask` on a `RemoteStore` connected over a loopback to a server of `store` under `policy`.
async fn through<S: Store, C: Send + Sync, T>(
    store: &S,
    policy: &Policy<C>,
    ctx: C,
    work: impl AsyncFnOnce(&RemoteStore) -> T,
) -> T {
    let (near, far) = loopback();
    let server = serve(far, store, &Models, policy, ctx, Limits::default());
    let client = async {
        let (remote, driver) = RemoteStore::connect(near, SCHEMA).await.expect("welcomed");
        let (found, _) = tokio::join!(
            async {
                let found = work(&remote).await;
                drop(remote);
                found
            },
            driver
        );
        found
    };
    let (served, found) = tokio::join!(server, client);
    served.expect("the server ends when the client goes");
    found
}

/// A raw peer of a server of `store` under `policy`: the frames sent after the handshake, and the
/// answers (what a client that is not this crate's can send).
async fn raw<S: Store>(store: &S, policy: &Policy<()>, frames: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    use django_orm_bridge::remote::transport::Transport;

    let (mut near, far) = loopback();
    let server = serve(far, store, &Models, policy, (), Limits::default());
    let client = async move {
        near.send(json!({"hello": {"protocol": 1, "schema": SCHEMA}}).to_string()).await.unwrap();
        near.recv().await.unwrap().expect("the welcome");
        let mut answers = Vec::new();
        for frame in frames {
            near.send(frame.to_string()).await.unwrap();
            let answer = near.recv().await.unwrap().expect("an answer");
            answers.push(serde_json::from_str(&answer).unwrap());
        }
        answers
    };
    let (served, answers) = tokio::join!(server, client);
    served.expect("the server ends when the peer goes");
    answers
}

/// 0.5.1 on the database. B: a `null` for a field that is not nullable is refused, in the single
/// and the bulk forms, and nothing is written. J: a `save` of a shop read before another update,
/// its `auto_now` and `auto_now_add` fields read-only, is carried out, and both are the store's.
#[tokio::test(flavor = "multi_thread")]
async fn nulls_and_stale_rows_on_the_database() {
    if std::env::var("BRIDGE_QUERIES_FILE").is_err() {
        println!("0.5.1: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    }
    let base = SeaOrmStore::new(connect().await);
    let store = base.begin().await.unwrap();
    let first = store.list(Query::<shop::Model>::all().order_by([shop::fields::ID.asc()]).unwrap()).await.unwrap()[0].clone();
    let id = first.id;

    // B: on SeaOrmStore and on MemoryStore, the same refusal, the row as it was
    let memory = MemoryStore::new(django_models::registry());
    memory.load_json("shop.Shop", [serde_json::to_value(&first).unwrap()]).unwrap();
    let frames = || vec![
        json!({"id": 1, "op": "update", "model": "shop.Shop", "pk": id, "changes": {"name": null}}),
        json!({"id": 2, "op": "update_where", "model": "shop.Shop", "query": {}, "changes": {"name": null}}),
        json!({"id": 3, "op": "insert", "model": "shop.Shop", "new": {"name": null, "location": "SRID=4326;POINT (1 2)"}}),
    ];
    let refusal = |id: u64, part: &str| json!({"id": id, "error": {"kind": "query", "error": {
        "kind": "bad_json", "model": "shop.Shop", "what": format!("{part}: null for `name`, which is not nullable")}}});
    let expected = vec![refusal(1, "Changes"), refusal(2, "Changes"), refusal(3, "New")];
    let shops = store.count(Query::<shop::Model>::all()).await.unwrap();
    assert_eq!(raw(&store, &allow_all(), frames()).await, expected);
    assert_eq!(store.get::<shop::Model>(id).await.unwrap(), Some(first.clone()));
    assert_eq!(store.count(Query::<shop::Model>::all()).await.unwrap(), shops);
    assert_eq!(raw(&memory, &allow_all(), frames()).await, expected);
    assert_eq!(memory.get::<shop::Model>(id).await.unwrap(), Some(first.clone()));

    // from here on a shop of this test's own, inserted in its transaction: no row Django wrote
    // is locked for long under the proofs running beside this test (`first` was only read)
    let own = store.save(shop::Model { id: first.id + 1_000_000, name: "0.5.1".to_owned(), owner_id: None, ..first.clone() }).await.expect("a shop of the test's own");
    let id = own.id;
    memory.load_json("shop.Shop", [serde_json::to_value(&own).unwrap()]).unwrap();
    memory.mark_all_complete().unwrap();

    // the JSON value null of a NOT NULL JSONField is a value: a typed client saves it, on both
    // stores, and the row reads back the same (what 0.5.0 did)
    let mut nulled = through(&store, &allow_all(), (), async |r| r.get::<shop::Model>(id).await).await.unwrap().unwrap();
    nulled.meta = serde_json::Value::Null;
    assert!(serde_json::to_string(&nulled).unwrap().contains(r#""meta":null"#));
    let saved = through(&store, &allow_all(), (), async |r| r.save(nulled.clone()).await).await.expect("JSON null is saved");
    assert_eq!(saved.meta, serde_json::Value::Null);
    let back = through(&store, &allow_all(), (), async |r| r.get::<shop::Model>(id).await).await.unwrap().unwrap();
    assert_eq!((back.meta.clone(), back.name.as_str()), (serde_json::Value::Null, "0.5.1"));
    // read with its null, saved back unchanged
    let again = through(&store, &allow_all(), (), async |r| r.save(back.clone()).await).await.expect("saved back");
    assert_eq!(again.meta, serde_json::Value::Null);
    let on_memory = through(&memory, &allow_all(), (), async |r| {
        let saved = r.save(nulled.clone()).await?;
        Ok::<_, StoreError>((saved.meta, r.get::<shop::Model>(id).await?.map(|s| s.meta)))
    }).await;
    assert_eq!(on_memory, Ok((serde_json::Value::Null, Some(serde_json::Value::Null))));

    // J: read, changed elsewhere (the store sets `changed`), then the first copy saved
    let policy = Policy::<()>::deny_all()
        .read::<shop::Model, _>(|_| Some(Q::all()))
        .update::<shop::Model, _>(|_| Some(Q::all()))
        .readonly_fields::<shop::Model>(["opened", "changed"]);
    let mut stale = through(&store, &policy, (), async |r| r.get::<shop::Model>(id).await).await.unwrap().unwrap();
    let opened = stale.opened;
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let elsewhere = store.update::<shop::Model>(id, serde_json::from_value(json!({"name": "elsewhere"})).unwrap()).await.unwrap();
    assert!(elsewhere.changed > stale.changed, "the other writer moved `changed` on");
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    stale.name = "mine".to_owned();
    let saved = through(&store, &policy, (), async |r| r.save(stale.clone()).await).await.expect("a stale row is saved");
    assert_eq!(saved.name, "mine");
    assert_eq!(saved.opened, opened);
    assert!(saved.changed > elsewhere.changed, "`changed` is the store's: set on this save");
    // a value of the caller's own for either is never written
    let mut forged = saved.clone();
    forged.opened = saved.opened + std::time::Duration::from_secs(86_400);
    forged.changed = saved.changed + std::time::Duration::from_secs(86_400);
    let again = through(&store, &policy, (), async |r| r.save(forged.clone()).await).await.unwrap();
    assert_eq!(again.opened, opened);
    assert!(again.changed < forged.changed);
    assert_eq!(store.get::<shop::Model>(id).await.unwrap(), Some(again));
    store.rollback().await.unwrap();
    println!("0.5.1: a null for a NOT NULL field refused on both stores, the JSON null of a JSON field saved; a stale row saved, its auto fields the store's");
}
