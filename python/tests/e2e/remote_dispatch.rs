//! The data API end to end (feature `remote`): the generated dispatcher against the typed calls and
//! against Django. A server of protocol 1 runs in this test over the loopback, dispatching each
//! request with `remote::Models` on a `MemoryStore` holding the rows Django wrote; a
//! `RemoteStore` answers every case of `tests/e2e/queries.py` as Django did. Then each operation
//! dispatched equals the typed call, a `New` without a required field is a query error naming the
//! field, and a secret field neither leaves nor enters.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes
//! `BRIDGE_QUERY_ROWS_FILE`, `BRIDGE_QUERIES_FILE` and `BRIDGE_EXPRESSIONS_FILE` as for
//! `queries.rs`.

#![cfg(feature = "remote")]

mod proof;

use std::sync::Arc;

use django_models::remote::{Models, SCHEMA, models};
use django_models::shop::{product, shop};
use django_orm_bridge::remote::protocol::{Answer, Hello, Op, Request, Response, Welcome, WireError};
use django_orm_bridge::remote::transport::{Loopback, Transport, loopback};
use django_orm_bridge::remote::{Dispatch, RemoteStore};
use django_orm_bridge::{BridgeModel, MemoryStore, QueryError, RawQuery, Store, StoreError};
use proof::{ask, failure, read, same};
use serde_json::{Value, json};

fn store(rows: &[Value], expressions: &[Value]) -> MemoryStore {
    let store = MemoryStore::new(django_models::registry());
    store.load_parity_rows(rows).expect("the rows load");
    store.mark_all_complete().expect("every row is loaded");
    for member in ["product_count", "cheap_count", "top_price"] {
        let values = expressions.iter().map(|e| (e["pk"].clone(), e[member].clone()));
        store.load_expression_json("shop.Shop", member, values).expect("the values load");
    }
    store
}

/// A server of protocol 1: the welcome, then every request dispatched on `store`, in turn.
async fn serve(mut transport: Loopback, store: Arc<MemoryStore>) {
    let hello: Hello = serde_json::from_str(&transport.recv().await.unwrap().unwrap()).unwrap();
    assert_eq!(hello.schema, SCHEMA);
    let welcome = Welcome::Accepted { protocol: 1, schema: SCHEMA.to_owned() };
    transport.send(serde_json::to_string(&welcome).unwrap()).await.unwrap();
    while let Ok(Some(text)) = transport.recv().await {
        let Request { id, op } = serde_json::from_str(&text).expect("a request");
        let result = Models.dispatch(&*store, op).await.map_err(|e| WireError::from_store(e, id));
        let response = serde_json::to_string(&Response { id, result }).unwrap();
        if transport.send(response).await.is_err() {
            return;
        }
    }
}

/// A `RemoteStore` on a server of `store` in this process.
async fn remote(store: MemoryStore) -> RemoteStore {
    let (client, server) = loopback();
    tokio::spawn(serve(server, Arc::new(store)));
    let (remote, driver) = RemoteStore::connect(client, SCHEMA).await.expect("welcomed");
    tokio::spawn(driver);
    remote
}

#[tokio::test(flavor = "multi_thread")]
async fn a_remote_store_answers_as_django() {
    let (Some(rows), Some(queries), Some(expressions)) =
        (read("BRIDGE_QUERY_ROWS_FILE"), read("BRIDGE_QUERIES_FILE"), read("BRIDGE_EXPRESSIONS_FILE"))
    else {
        println!("remote: skipped (BRIDGE_QUERY_ROWS_FILE, BRIDGE_QUERIES_FILE or BRIDGE_EXPRESSIONS_FILE is not set)");
        return;
    };
    let shared = remote(store(&rows, &expressions)).await;
    let mut failures = Vec::new();
    for case in &queries {
        // a delete changes the rows: on a server of its own
        let found = if case["call"] == "delete" {
            ask(&remote(store(&rows, &expressions)).await, case).await
        } else {
            ask(&shared, case).await
        };
        if !same(case, &found) {
            failures.push(failure(case, &found));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(queries.len() > 170);
    println!("remote: {} queries answered as Django through RemoteStore and the dispatcher", queries.len());
}

#[tokio::test]
async fn each_op_dispatched_equals_the_typed_call() {
    let (Some(rows), Some(expressions)) = (read("BRIDGE_QUERY_ROWS_FILE"), read("BRIDGE_EXPRESSIONS_FILE")) else {
        println!("dispatch: skipped (BRIDGE_QUERY_ROWS_FILE or BRIDGE_EXPRESSIONS_FILE is not set)");
        return;
    };
    let (wire, typed) = (store(&rows, &expressions), store(&rows, &expressions));
    let label = || "shop.Product".to_owned();
    let row = |v: &Value| v.clone();
    let product = typed.rows_json("shop.Product").unwrap().into_iter().next().expect("a product");
    let pk = product["id"].clone();
    let typed_pk: i64 = serde_json::from_value(pk.clone()).unwrap();
    let as_answer = |m: &product::Model| Answer::Row(Some(serde_json::to_value(m).unwrap()));

    assert_eq!(
        Models.dispatch(&wire, Op::Get { model: label(), pk: pk.clone() }).await.unwrap(),
        as_answer(&typed.get::<product::Model>(typed_pk).await.unwrap().unwrap())
    );
    let query: RawQuery = serde_json::from_value(json!({"filter": {"lookup": {"field": "price_cents", "op": "gt", "value": 0}},
        "order": [{"field": {"name": "id", "desc": false}}]}))
    .unwrap();
    let typed_query = query.clone().validate::<product::Model>().unwrap();
    let listed = typed.list(typed_query.clone()).await.unwrap();
    assert_eq!(
        Models.dispatch(&wire, Op::List { model: label(), query: query.clone() }).await.unwrap(),
        Answer::Rows(listed.iter().map(|m| serde_json::to_value(m).unwrap()).collect())
    );
    assert_eq!(
        Models.dispatch(&wire, Op::Count { model: label(), query: query.clone() }).await.unwrap(),
        Answer::Count(typed.count(typed_query.clone()).await.unwrap())
    );
    // writes: the same on both stores
    let mut new = row(&product);
    new.as_object_mut().unwrap().remove("id");
    new["title"] = json!("Dispatched");
    assert_eq!(
        Models.dispatch(&wire, Op::Insert { model: label(), new: new.clone() }).await.unwrap(),
        as_answer(&typed.insert::<product::Model>(serde_json::from_value(new).unwrap()).await.unwrap())
    );
    let changes = json!({"title": "Changed"});
    assert_eq!(
        Models.dispatch(&wire, Op::Update { model: label(), pk: pk.clone(), changes: changes.clone() }).await.unwrap(),
        as_answer(&typed.update::<product::Model>(typed_pk, serde_json::from_value(changes).unwrap()).await.unwrap())
    );
    let mut saved = row(&product);
    saved["title"] = json!("Saved");
    assert_eq!(
        Models.dispatch(&wire, Op::Save { model: label(), row: saved.clone() }).await.unwrap(),
        as_answer(&typed.save::<product::Model>(serde_json::from_value(saved).unwrap()).await.unwrap())
    );
    assert_eq!(
        Models
            .dispatch(&wire, Op::UpdateWhere { model: label(), query: query.clone(), changes: json!({"note": "n"}) })
            .await
            .unwrap(),
        Answer::Count(
            typed.update_where(typed_query.clone(), serde_json::from_value(json!({"note": "n"})).unwrap()).await.unwrap()
        )
    );
    assert_eq!(
        Models.dispatch(&wire, Op::Delete { model: label(), pk: pk.clone() }).await.unwrap(),
        Answer::Deleted(typed.delete::<product::Model>(typed_pk).await.unwrap())
    );
    assert_eq!(
        Models.dispatch(&wire, Op::DeleteWhere { model: label(), query: query.clone() }).await.unwrap(),
        Answer::Deleted(typed.delete_where(typed_query).await.unwrap())
    );
    let by_key = |s: &MemoryStore| {
        let mut rows = s.rows_json("shop.Product").unwrap();
        rows.sort_by_key(|r| r["id"].as_i64());
        rows
    };
    assert_eq!(by_key(&wire), by_key(&typed));
    // an @expression member's values
    let shops: Vec<Value> = expressions.iter().map(|e| e["pk"].clone()).collect();
    let typed_shops: Vec<i64> = shops.iter().map(|p| serde_json::from_value(p.clone()).unwrap()).collect();
    assert_eq!(
        Models
            .dispatch(
                &wire,
                Op::ExpressionValues { model: "shop.Shop".into(), name: "product_count".into(), pks: shops }
            )
            .await
            .unwrap(),
        Answer::Values(
            typed
                .expression_values::<shop::Model>("product_count", typed_shops)
                .await
                .unwrap()
                .into_iter()
                .map(|(pk, v)| (json!(pk), v))
                .collect()
        )
    );
    println!("dispatch: every operation equals the typed call");
}

#[tokio::test]
async fn what_the_dispatcher_refuses() {
    // the handshake's hash is the description's; the migrations' is ensure_schema's
    assert_eq!(django_models::remote::MIGRATIONS, django_models::SCHEMA_VERSION.hash);
    assert_eq!(SCHEMA.len(), 64);
    assert_ne!(SCHEMA, django_models::SCHEMA_VERSION.hash);
    assert_eq!(Models.schema(), SCHEMA);
    assert_eq!(models().len(), django_models::registry().len());
    assert_eq!(Models.model("shop.Product"), Some(&<product::Model as BridgeModel>::META));
    assert_eq!(Models.model("shop.Nope"), None);

    // an empty store holding no model completely: a call that reached it would be `NotCached`
    let empty = MemoryStore::new(django_models::registry());
    let err = Models.dispatch(&empty, Op::Get { model: "shop.Nope".into(), pk: json!(1) }).await.unwrap_err();
    assert_eq!(err, StoreError::Refused("unknown model shop.Nope".into()));
    // a New without a required field: a query error naming the field
    let err = Models.dispatch(&empty, Op::Insert { model: "shop.Product".into(), new: json!({}) }).await.unwrap_err();
    let StoreError::Query(QueryError::BadJson { model, what }) = &err else { panic!("{err:?}") };
    assert_eq!(model, "shop.Product");
    assert!(what.contains("missing field `"), "{what}");

    // the secret field of the user model: refused before the store is called, in a query
    let user = || "auth.User".to_owned();
    for query in [
        json!({"filter": {"lookup": {"field": "password", "op": "exact", "value": "S3CR3T"}}}),
        json!({"order": [{"field": {"name": "password", "desc": false}}]}),
    ] {
        let query: RawQuery = serde_json::from_value(query).unwrap();
        for op in [Op::List { model: user(), query: query.clone() }, Op::Count { model: user(), query }] {
            let err = Models.dispatch(&empty, op).await.unwrap_err();
            assert!(matches!(err, StoreError::Query(QueryError::Secret { .. })), "{err:?}");
            assert!(!err.to_string().contains("S3CR3T"), "{err}");
        }
    }
    // and in a write
    let err = Models
        .dispatch(&empty, Op::Update { model: user(), pk: json!(1), changes: json!({"password": "S3CR3T"}) })
        .await
        .unwrap_err();
    assert!(matches!(err, StoreError::Refused(_)), "{err:?}");
    // a row answered has none
    let held = MemoryStore::new(django_models::registry());
    held.load_json("auth.User", [json!({
        "id": 1, "password": "pbkdf2_sha256$S3CR3T", "last_login": null, "is_superuser": false, "username": "ada",
        "first_name": "Ada", "last_name": "Lovelace", "email": "ada@example.com", "is_staff": false,
        "is_active": true, "date_joined": "2026-01-02T03:04:05+00:00",
    })])
    .unwrap();
    let got = Models.dispatch(&held, Op::Get { model: user(), pk: json!(1) }).await.unwrap();
    let Answer::Row(Some(row)) = got else { panic!("{got:?}") };
    assert_eq!(row["username"], "ada");
    assert!(row.get("password").is_none() && !row.to_string().contains("S3CR3T"), "{row}");
}
