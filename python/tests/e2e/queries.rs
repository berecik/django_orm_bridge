//! The in-memory store against Django: the rows Django wrote (`parity --rows`) loaded into a
//! `MemoryStore`, every query of `tests/e2e/queries.py` gives the pks Django gave, in Django's order.
//! Plain: no database on the Rust side.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes the rows as
//! `BRIDGE_ROWS_FILE`, the queries and Django's answers as `BRIDGE_QUERIES_FILE` and the values of
//! the `@expression` members as `BRIDGE_EXPRESSIONS_FILE`.

use django_models::shapes::{defaults, place, reading};
use django_models::shop::{category, product, shop};
use django_orm_bridge::{BridgeModel, MemoryStore, Query, Store};
use serde_json::Value;

fn read(variable: &str) -> Option<Vec<Value>> {
    let path = std::env::var(variable).ok()?;
    Some(serde_json::from_str(&std::fs::read_to_string(path).expect("the file")).expect("JSON"))
}

async fn run<M: BridgeModel>(store: &MemoryStore, query: &Value) -> Result<Vec<Value>, String> {
    let query: Query<M> = serde_json::from_value(query.clone()).map_err(|e| e.to_string())?;
    let rows = store.list(query).await.map_err(|e| e.to_string())?;
    Ok(rows.iter().map(|r| serde_json::to_value(r.pk()).expect("a key")).collect())
}

#[tokio::test]
async fn the_memory_store_answers_as_django() {
    let (Some(rows), Some(queries), Some(expressions)) =
        (read("BRIDGE_ROWS_FILE"), read("BRIDGE_QUERIES_FILE"), read("BRIDGE_EXPRESSIONS_FILE"))
    else {
        println!("queries: skipped (BRIDGE_ROWS_FILE, BRIDGE_QUERIES_FILE or BRIDGE_EXPRESSIONS_FILE is not set)");
        return;
    };
    let store = MemoryStore::new(django_models::registry());
    store.load_parity_rows(&rows).expect("the rows load");
    for member in ["product_count", "cheap_count"] {
        let values = expressions.iter().map(|e| (e["pk"].clone(), e[member].clone()));
        store.load_expression_json("shop.Shop", member, values).expect("the values load");
    }
    let mut failures = Vec::new();
    for case in &queries {
        let (name, model, query) = (&case["name"], case["model"].as_str().expect("a label"), &case["query"]);
        let found = match model {
            "shop.Product" => run::<product::Model>(&store, query).await,
            "shop.Shop" => run::<shop::Model>(&store, query).await,
            "shop.Category" => run::<category::Model>(&store, query).await,
            "shapes.Reading" => run::<reading::Model>(&store, query).await,
            "shapes.Place" => run::<place::Model>(&store, query).await,
            "shapes.Defaults" => run::<defaults::Model>(&store, query).await,
            other => Err(format!("no model {other} in this test")),
        };
        let expected: Vec<Value> = case["pks"].as_array().expect("pks").clone();
        let same = match &found {
            Ok(found) if case["ordered"].as_bool() == Some(true) => *found == expected,
            Ok(found) => {
                let sorted = |v: &Vec<Value>| {
                    let mut v: Vec<String> = v.iter().map(Value::to_string).collect();
                    v.sort();
                    v
                };
                sorted(found) == sorted(&expected)
            }
            Err(_) => false,
        };
        if !same {
            failures.push(format!("{name} ({model}): Django {expected:?}, the store {found:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert!(queries.len() > 30);
    println!("queries: {} queries answered as Django", queries.len());
}
