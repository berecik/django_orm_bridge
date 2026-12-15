//! The in-memory store against Django: the rows Django wrote (`parity --rows`, in the example's
//! time zone, so datetimes keep their offsets) loaded into a `MemoryStore`; every case of
//! `tests/e2e/queries.py` gives what Django gave. Plain: no database on the Rust side.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes the rows as
//! `BRIDGE_QUERY_ROWS_FILE`, the queries and Django's answers as `BRIDGE_QUERIES_FILE` and the
//! values of the `@expression` members as `BRIDGE_EXPRESSIONS_FILE`.

mod proof;

use django_orm_bridge::MemoryStore;
use proof::{ask, failure, read, same};
use serde_json::Value;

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

#[tokio::test]
async fn the_memory_store_answers_as_django() {
    let (Some(rows), Some(queries), Some(expressions)) =
        (read("BRIDGE_QUERY_ROWS_FILE"), read("BRIDGE_QUERIES_FILE"), read("BRIDGE_EXPRESSIONS_FILE"))
    else {
        println!("queries: skipped (BRIDGE_QUERY_ROWS_FILE, BRIDGE_QUERIES_FILE or BRIDGE_EXPRESSIONS_FILE is not set)");
        return;
    };
    let shared = store(&rows, &expressions);
    let mut failures = Vec::new();
    for case in &queries {
        // a delete changes the rows: on a store of its own
        let found = if case["call"] == "delete" {
            ask(&store(&rows, &expressions), case).await
        } else {
            ask(&shared, case).await
        };
        if !same(case, &found) {
            failures.push(failure(case, &found));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(queries.len() > 170);
    println!("queries: {} queries answered as Django", queries.len());
}
