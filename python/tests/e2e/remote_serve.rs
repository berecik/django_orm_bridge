//! The data API end to end on the database (features `seaorm` and `remote-tokio`): Django against
//! `RemoteStore` → `serve` → `SeaOrmStore`, under an allow-all policy, over a loopback and over a
//! real WebSocket on localhost, every case of `tests/e2e/queries.py`; then the policy on real rows:
//! a condition across a relation is no oracle, a write that leaves the writer's rows is undone (on
//! `SeaOrmStore` and on `MemoryStore`), an `@expression` member not named is refused, and
//! `deny_all` refuses every operation on every model.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes `DATABASE_URL`,
//! `BRIDGE_QUERIES_FILE` and `BRIDGE_QUERY_ROWS_FILE`. Every server runs on a transaction rolled
//! back when its connection ends: nothing here changes the database.

#![cfg(all(feature = "seaorm", feature = "remote-tokio"))]

mod proof;

use django_models::remote::{Models, SCHEMA, models};
use django_models::shop::{product, shop};
use django_orm_bridge::remote::protocol::Op;
use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Limits, Policy, RemoteStore, serve};
use django_orm_bridge::{MemoryStore, Q, Query, RawQuery, SeaOrmStore, Store, StoreError};
use proof::{ask, failure, read, same};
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

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_store_answers_as_django() {
    let Some(queries) = read("BRIDGE_QUERIES_FILE") else {
        println!("remote serve: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    };
    let base = SeaOrmStore::new(connect().await);
    let policy = allow_all();
    let mut failures = Vec::new();
    for case in &queries {
        let store = base.begin().await.expect("a transaction");
        let found = through(&store, &policy, (), async |remote| ask(remote, case).await).await;
        store.rollback().await.expect("rolled back");
        if !same(case, &found) {
            failures.push(failure(case, &found));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("remote serve: {} queries answered as Django through RemoteStore, serve and SeaOrmStore", queries.len());
}

#[tokio::test(flavor = "multi_thread")]
async fn over_a_websocket_too() {
    use django_orm_bridge::remote::tokio::{accept, connect as connect_ws};

    let Some(queries) = read("BRIDGE_QUERIES_FILE") else {
        println!("websocket: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let base = SeaOrmStore::new(connect().await);
    tokio::spawn(async move {
        let policy = std::sync::Arc::new(allow_all());
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (base, policy) = (SeaOrmStore::new(base.connection().clone()), policy.clone());
            tokio::spawn(async move {
                let socket = accept(stream).await.unwrap();
                // a transaction per connection, rolled back when it ends
                let store = base.begin().await.unwrap();
                let _ = serve(socket, &store, &Models, &policy, (), Limits::default()).await;
                store.rollback().await.unwrap();
            });
        }
    });
    let mut failures = Vec::new();
    for case in &queries {
        let socket = connect_ws(&format!("ws://{address}/data"), []).await.unwrap();
        let (remote, driver) = RemoteStore::connect(socket, SCHEMA).await.expect("welcomed");
        let driver = tokio::spawn(driver);
        let found = ask(&remote, case).await;
        drop(remote);
        driver.await.unwrap().expect("the connection closes in good order");
        if !same(case, &found) {
            failures.push(failure(case, &found));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("websocket: {} queries answered as Django over a WebSocket on localhost", queries.len());
}

// --- the policy on real rows ---------------------------------------------------------------------

/// The caller: a member of one shop.
#[derive(Clone)]
struct Staff {
    shop: i64,
}

fn shop_staff() -> Policy<Staff> {
    Policy::deny_all()
        .read::<shop::Model, _>(|_| Some(Q::all()))
        .read::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
        .update::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
        .insert::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
}

/// Two shops with products, and a product of the second.
async fn two_shops<S: Store>(store: &S) -> (i64, i64, product::Model) {
    let products = store.list(Query::<product::Model>::all().order_by([product::fields::ID.asc()]).unwrap()).await.unwrap();
    let first = products[0].shop_id;
    let other = products.iter().find(|p| p.shop_id != first).expect("products of two shops").clone();
    (first, other.shop_id, other)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_policy_on_the_database() {
    if std::env::var("BRIDGE_QUERIES_FILE").is_err() {
        println!("remote policy: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    }
    let _serial = WRITERS.lock().await;
    let base = SeaOrmStore::new(connect().await);
    let store = base.begin().await.unwrap();
    let (mine, theirs, other) = two_shops(&store).await;
    let me = Staff { shop: mine };
    let policy = shop_staff();

    // Review Focus 1: shops counted by a product I may not read tell nothing about it
    let by_title = |title: &str| {
        Query::<shop::Model>::all().filter(shop::fields::PRODUCTS.via(product::fields::TITLE.exact(title))).unwrap()
    };
    let before = through(&store, &policy, me.clone(), async |r| r.count(by_title(&other.title)).await).await.unwrap();
    store.update::<product::Model>(other.id, serde_json::from_value(json!({"title": "renamed"})).unwrap()).await.unwrap();
    let after = through(&store, &policy, me.clone(), async |r| r.count(by_title("renamed")).await).await.unwrap();
    assert_eq!((before, after), (0, 0));
    assert_eq!(store.count(by_title("renamed")).await.unwrap(), 1);

    // a narrowing that crosses a relation itself (a product is mine through its shop) composes
    // inside a step: shops counted by their products, on the database
    let through_shop = Policy::<Staff>::deny_all()
        .read::<shop::Model, _>(|_| Some(Q::all()))
        .read::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP.via(shop::fields::ID.exact(s.shop))));
    let mine_title = store.list(Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(mine)).unwrap()).await.unwrap()[0].title.clone();
    let found = through(&store, &through_shop, me.clone(), async |r| r.count(by_title(&mine_title)).await).await.unwrap();
    assert_eq!(found, 1);
    let other_now = store.get::<product::Model>(other.id).await.unwrap().unwrap();
    let hidden = through(&store, &through_shop, me.clone(), async |r| r.count(by_title(&other_now.title)).await).await.unwrap();
    assert_eq!(hidden, 0);
    store.update::<product::Model>(other.id, serde_json::from_value(json!({"title": "renamed twice"})).unwrap()).await.unwrap();
    let hidden = through(&store, &through_shop, me.clone(), async |r| r.count(by_title("renamed twice")).await).await.unwrap();
    assert_eq!(hidden, 0);

    // a bulk write acts only on rows the caller may also read: with update and delete rules wider
    // than the read rule, a guess at the hidden product's title changes nothing and answers as a
    // wrong guess does
    let tick_any = Policy::<Staff>::deny_all()
        .read::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP_ID.exact(s.shop)))
        .update::<product::Model, _>(|_| Some(Q::all()))
        .delete::<product::Model, _>(|_| Some(Q::all()));
    let held = store.get::<product::Model>(other.id).await.unwrap();
    let mut answers = Vec::new();
    for prefix in ["renamed", "wrong"] {
        let guess = || Query::<product::Model>::all().filter(product::fields::ID.exact(other.id) & product::fields::TITLE.startswith(prefix)).unwrap();
        let answer = through(&store, &tick_any, me.clone(), async |r| {
            let updated = r.update_where(guess(), serde_json::from_value(json!({"price_cents": 1})).unwrap()).await;
            let deleted = r.delete_where(guess()).await;
            (updated, deleted)
        })
        .await;
        answers.push(answer);
    }
    assert_eq!(answers[0], answers[1], "ORACLE: a bulk write tells the hidden title");
    assert_eq!(answers[0].0, Ok(0));
    assert_eq!(store.get::<product::Model>(other.id).await.unwrap(), held);

    // Review Focus 2: a product moved to the other shop is refused, and rolled back
    let refused = Err(StoreError::Refused("shop.Product: not allowed".into()));
    let a_product = store.list(Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(mine)).unwrap()).await.unwrap()[0].clone();
    let moved = through(&store, &policy, me.clone(), async |r| {
        r.update::<product::Model>(a_product.id, serde_json::from_value(json!({"shop_id": theirs})).unwrap()).await
    })
    .await;
    assert_eq!(moved.map(|p| p.id), refused.clone());
    assert_eq!(store.get::<product::Model>(a_product.id).await.unwrap(), Some(a_product.clone()));
    let inserted = through(&store, &policy, me.clone(), async |r| {
        r.insert::<product::Model>(serde_json::from_value(json!({"shop_id": theirs, "title": "x"})).unwrap()).await
    })
    .await;
    assert_eq!(inserted.map(|p| p.id), refused.clone());
    assert_eq!(store.count(Query::<product::Model>::all().filter(product::fields::TITLE.exact("x")).unwrap()).await.unwrap(), 0);
    // the same on a MemoryStore holding the rows Django wrote
    let rows = read("BRIDGE_QUERY_ROWS_FILE").expect("BRIDGE_QUERY_ROWS_FILE");
    let memory = MemoryStore::new(django_models::registry());
    memory.load_parity_rows(&rows).unwrap();
    memory.mark_all_complete().unwrap();
    let held = memory.get::<product::Model>(a_product.id).await.unwrap();
    let moved = through(&memory, &policy, me.clone(), async |r| {
        r.update::<product::Model>(a_product.id, serde_json::from_value(json!({"shop_id": theirs})).unwrap()).await
    })
    .await;
    assert_eq!(moved.map(|p| p.id), refused);
    assert_eq!(memory.get::<product::Model>(a_product.id).await.unwrap(), held);

    // Review Focus 3: an @expression member not named is refused
    let counted = through(&store, &policy, me.clone(), async |r| {
        r.count(Query::<shop::Model>::all().filter(shop::expressions::PRODUCT_COUNT.gt(0)).unwrap()).await
    })
    .await;
    assert_eq!(counted, Err(StoreError::Refused("shop.Shop.product_count: not allowed".into())));
    let values = through(&store, &policy, me, async |r| r.expression_values::<shop::Model>("product_count", vec![mine]).await).await;
    assert_eq!(values, Err(StoreError::Refused("shop.Shop.product_count: not allowed".into())));

    // M4 of the review: a write is a JSON object, through the generated crate's dispatcher
    let array = django_models::remote::dispatch(&store, Op::Insert { model: "shop.Product".into(), new: json!([mine, "x", 1, null]) }).await;
    assert!(matches!(array, Err(StoreError::Refused(_))), "{array:?}");

    // a delete cascades only within the caller's rules (the shop's products: CASCADE)
    let products_of = |id: i64| Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(id)).unwrap();
    let held = store.count(products_of(theirs)).await.unwrap();
    assert!(held > 0);
    let shops = || Policy::<()>::deny_all().read::<shop::Model, _>(|_| Some(Q::all())).delete::<shop::Model, _>(|_| Some(Q::all()));
    let deleted = through(&store, &shops(), (), async |r| r.delete::<shop::Model>(theirs).await).await;
    assert_eq!(deleted, Err(StoreError::Refused("shop.Shop: not allowed".into())));
    assert!(store.get::<shop::Model>(theirs).await.unwrap().is_some());
    assert_eq!(store.count(products_of(theirs)).await.unwrap(), held);
    let with_products = shops().delete::<product::Model, _>(|_| Some(Q::all()));
    let deleted = through(&store, &with_products, (), async |r| r.delete::<shop::Model>(theirs).await).await.unwrap();
    // the answer counts the models the caller may read: not the products, not the links
    assert_eq!(deleted, django_orm_bridge::Deleted::from_counts([("shop.Shop".to_owned(), 1)]));
    assert_eq!(store.count(products_of(theirs)).await.unwrap(), 0);

    // a SET_NULL that moves a row out of the caller's update rule is refused and rolled back: a
    // category's children get their parent set to NULL by its delete
    use django_models::shop::category;
    let parent = store
        .list(Query::<category::Model>::all().filter(category::fields::PARENT_ID.isnull(false)).unwrap())
        .await
        .unwrap()[0]
        .parent_id
        .clone()
        .expect("a child category");
    let children = || Query::<category::Model>::all().filter(category::fields::PARENT_ID.exact(parent.as_str())).unwrap();
    let held = store.count(children()).await.unwrap();
    let categories = Policy::<()>::deny_all()
        .delete::<category::Model, _>(|_| Some(Q::all()))
        .update::<category::Model, _>(|_| Some(category::fields::PARENT_ID.isnull(false)));
    let deleted = through(&store, &categories, (), async |r| r.delete::<category::Model>(parent.clone()).await).await;
    assert_eq!(deleted, Err(StoreError::Refused("shop.Category: not allowed".into())));
    assert!(store.get::<category::Model>(parent.clone()).await.unwrap().is_some());
    assert_eq!(store.count(children()).await.unwrap(), held);

    // an explicit model pointing with CASCADE (a membership) needs its delete rule; the link rows
    // of a many-to-many Django made (a club's fans) follow the club
    use django_models::shapes::{club, membership};
    let memberships = store.list(Query::<membership::Model>::all()).await.unwrap();
    if let Some(member) = memberships.first() {
        let of_club = || Query::<membership::Model>::all().filter(membership::fields::CLUB_ID.exact(member.club_id)).unwrap();
        let held = store.count(of_club()).await.unwrap();
        let clubs = || Policy::<()>::deny_all().delete::<club::Model, _>(|_| Some(Q::all()));
        let deleted = through(&store, &clubs(), (), async |r| r.delete::<club::Model>(member.club_id).await).await;
        assert_eq!(deleted, Err(StoreError::Refused("shapes.Club: not allowed".into())));
        assert_eq!(store.count(of_club()).await.unwrap(), held);
        let with_members = clubs().delete::<membership::Model, _>(|_| Some(Q::all()));
        through(&store, &with_members, (), async |r| r.delete::<club::Model>(member.club_id).await).await.unwrap();
        assert_eq!(store.count(of_club()).await.unwrap(), 0);
    } else {
        panic!("the rows have a membership");
    }
    store.rollback().await.unwrap();
    println!("remote policy: the via oracle, a moved row on both stores, an unnamed member, cascades");
}

/// The tests that write (each in transactions of its own) run one after the other: their row
/// locks are each other's business only within a test.
static WRITERS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Two connections whose bulk writes ask for opposite orderings of the same rows, many rounds at
/// once, each write committed: the rows are locked in key order whatever the client's ordering,
/// so they wait for each other and never deadlock. (Each write sets a value the row holds: the
/// rows Django wrote stay as they are for the proof running beside it.)
#[tokio::test(flavor = "multi_thread")]
async fn bulk_writes_in_opposite_orders_do_not_deadlock() {
    if std::env::var("BRIDGE_QUERIES_FILE").is_err() {
        println!("opposite orders: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    }
    let _serial = WRITERS.lock().await;
    let store = SeaOrmStore::new(connect().await);
    let (mine, _, _) = two_shops(&store).await;
    let rows = store.count(Query::<product::Model>::all().filter(product::fields::SHOP_ID.exact(mine)).unwrap()).await.unwrap();
    assert!(rows >= 2, "the shop has {rows} products");
    let policy = allow_all();
    let rounds = |desc: bool| {
        let (store, policy) = (&store, &policy);
        async move {
            through(store, policy, (), async |r| {
                let mut answers = Vec::new();
                for _ in 0..40 {
                    let order = if desc { product::fields::ID.desc() } else { product::fields::ID.asc() };
                    let query = Query::<product::Model>::all()
                        .filter(product::fields::SHOP_ID.exact(mine))
                        .unwrap()
                        .order_by([order])
                        .unwrap();
                    answers.push(r.update_where(query, serde_json::from_value(json!({"shop_id": mine})).unwrap()).await);
                }
                answers
            })
            .await
        }
    };
    let (up, down) = tokio::join!(rounds(false), rounds(true));
    let failed: Vec<_> = up.iter().chain(&down).filter(|a| a.is_err()).collect();
    assert!(failed.is_empty(), "{} of 80 failed: {:?}", failed.len(), failed.first());
    assert!(up.iter().chain(&down).all(|a| a == &Ok(rows)));
    println!("opposite orders: 80 bulk writes of {rows} rows, no deadlock");
}

/// A narrowing that crosses a relation, composed into a step, is a nested `EXISTS` on the
/// database: no cap on the rows it reaches, no row fetched to compose it. A shop with 150 000
/// products answers as one with three.
#[tokio::test(flavor = "multi_thread")]
async fn a_shop_with_150000_products() {
    use sea_orm::ConnectionTrait;
    if std::env::var("BRIDGE_QUERIES_FILE").is_err() {
        println!("150 000 products: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    }
    let _serial = WRITERS.lock().await;
    let base = SeaOrmStore::new(connect().await);
    let store = base.begin().await.unwrap();
    let (mine, _, other) = two_shops(&store).await;
    store
        .connection()
        .execute_unprepared(&format!(
            "INSERT INTO {} (shop_id, title, price_cents) SELECT {mine}, 'bulk' || g, g FROM generate_series(1, 150000) g",
            <product::Model as django_orm_bridge::BridgeModel>::TABLE
        ))
        .await
        .unwrap();
    let me = Staff { shop: mine };
    let through_shop = Policy::<Staff>::deny_all()
        .read::<shop::Model, _>(|_| Some(Q::all()))
        .read::<product::Model, _>(|s: &Staff| Some(product::fields::SHOP.via(shop::fields::ID.exact(s.shop))))
        .update::<shop::Model, _>(|_| Some(Q::all()));
    let by_title = |title: &str| {
        Query::<shop::Model>::all().filter(shop::fields::PRODUCTS.via(product::fields::TITLE.exact(title))).unwrap()
    };
    let started = std::time::Instant::now();
    let (found, hidden, with_any, products) = through(&store, &through_shop, me, async |r| {
        (
            r.count(by_title("bulk77777")).await,
            r.count(by_title(&other.title)).await,
            r.count(Query::<shop::Model>::all().filter(shop::fields::PRODUCTS.exists()).unwrap()).await,
            r.count(Query::<product::Model>::all()).await,
        )
    })
    .await;
    assert_eq!(found, Ok(1));
    assert_eq!(hidden, Ok(0));
    assert_eq!(with_any, Ok(1));
    assert!(products.unwrap() > 150_000);
    store.rollback().await.unwrap();
    println!("150 000 products: a nested step on the database in {:?}", started.elapsed());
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
    let _serial = WRITERS.lock().await;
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

    // the JSON value null of a NOT NULL JSONField is a value: a typed client saves it, on both
    // stores, and the row reads back the same (what 0.5.0 did)
    let mut nulled = through(&store, &allow_all(), (), async |r| r.get::<shop::Model>(id).await).await.unwrap().unwrap();
    nulled.meta = serde_json::Value::Null;
    assert!(serde_json::to_string(&nulled).unwrap().contains(r#""meta":null"#));
    let saved = through(&store, &allow_all(), (), async |r| r.save(nulled.clone()).await).await.expect("JSON null is saved");
    assert_eq!(saved.meta, serde_json::Value::Null);
    let back = through(&store, &allow_all(), (), async |r| r.get::<shop::Model>(id).await).await.unwrap().unwrap();
    assert_eq!((back.meta.clone(), back.name.clone()), (serde_json::Value::Null, first.name.clone()));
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
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    let elsewhere = store.update::<shop::Model>(id, serde_json::from_value(json!({"name": "elsewhere"})).unwrap()).await.unwrap();
    assert!(elsewhere.changed > stale.changed, "the other writer moved `changed` on");
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    stale.name = "mine".to_owned();
    let saved = through(&store, &policy, (), async |r| r.save(stale.clone()).await).await.expect("a stale row is saved");
    assert_eq!(saved.name, "mine");
    assert_eq!(saved.opened, first.opened);
    assert!(saved.changed > elsewhere.changed, "`changed` is the store's: set on this save");
    // a value of the caller's own for either is never written
    let mut forged = saved.clone();
    forged.opened = saved.opened + std::time::Duration::from_secs(86_400);
    forged.changed = saved.changed + std::time::Duration::from_secs(86_400);
    let again = through(&store, &policy, (), async |r| r.save(forged.clone()).await).await.unwrap();
    assert_eq!(again.opened, first.opened);
    assert!(again.changed < forged.changed);
    assert_eq!(store.get::<shop::Model>(id).await.unwrap(), Some(again));
    store.rollback().await.unwrap();
    println!("0.5.1: a null for a NOT NULL field refused on both stores, the JSON null of a JSON field saved; a stale row saved, its auto fields the store's");
}

#[tokio::test(flavor = "multi_thread")]
async fn deny_all_refuses_every_operation_on_every_model() {
    if std::env::var("BRIDGE_QUERIES_FILE").is_err() {
        println!("deny all: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    }
    let store = SeaOrmStore::new(connect().await).begin().await.unwrap();
    let policy = Policy::<()>::deny_all();
    let mut refused = 0;
    for meta in models() {
        let m = || meta.label.to_owned();
        let ops = [
            Op::Get { model: m(), pk: json!(1) },
            Op::List { model: m(), query: RawQuery::default() },
            Op::Count { model: m(), query: RawQuery::default() },
            Op::Insert { model: m(), new: json!({}) },
            Op::Update { model: m(), pk: json!(1), changes: json!({}) },
            Op::Save { model: m(), row: json!({}) },
            Op::Delete { model: m(), pk: json!(1) },
            Op::UpdateWhere { model: m(), query: RawQuery::default(), changes: json!({}) },
            Op::DeleteWhere { model: m(), query: RawQuery::default() },
            Op::ExpressionValues { model: m(), name: "x".into(), pks: vec![] },
        ];
        for op in ops {
            assert_eq!(policy.apply(&(), op), Err(StoreError::Refused(format!("{}: not allowed", meta.label))));
            refused += 1;
        }
    }
    // and through the server: the same refusal
    let found = through(&store, &policy, (), async |r| r.count(Query::<shop::Model>::all()).await).await;
    assert_eq!(found, Err(StoreError::Refused("shop.Shop: not allowed".into())));
    store.rollback().await.unwrap();
    println!("deny all: {refused} operations refused on {} models", models().len());
}
