//! The proof shared by the stores: every case of `tests/e2e/queries.py` asked of a store as a
//! queryset (`list`, `count`, `exists`, `first`, `last`, `get`, `values_list`, `delete`), and the
//! answer compared with Django's. `tests/queries.rs` runs it on a `MemoryStore`,
//! `tests/queryset.rs` on a `SeaOrmStore`.

#![allow(dead_code)]

use django_models::shapes::{account, defaults, mod_, person, place, reading, token};
use django_models::shop::{category, product, shop};
use django_orm_bridge::{BridgeModel, Field, Query, QueryError, QuerySet, Store, StoreError};
use serde_json::{Value, json};

/// A JSON file named by an environment variable.
pub fn read(variable: &str) -> Option<Vec<Value>> {
    let path = std::env::var(variable).ok()?;
    Some(serde_json::from_str(&std::fs::read_to_string(path).expect("the file")).expect("JSON"))
}

fn key<M: BridgeModel>(row: &M) -> Value {
    serde_json::to_value(row.pk()).expect("a key")
}

async fn answer<M: BridgeModel, S: Store>(store: &S, query: &Value, call: &str) -> Result<Value, String> {
    let query: Query<M> = serde_json::from_value(query.clone()).map_err(|e| e.to_string())?;
    let set = QuerySet::from_query(store, query);
    let err = |e: StoreError| e.to_string();
    Ok(match call {
        "list" => Value::Array(set.to_vec().await.map_err(err)?.iter().map(key).collect()),
        "count" => json!(set.count().await.map_err(err)?),
        "exists" => json!(set.exists().await.map_err(err)?),
        "first" => set.first().await.map_err(err)?.as_ref().map_or(Value::Null, key),
        "last" => set.last().await.map_err(err)?.as_ref().map_or(Value::Null, key),
        "get" => match set.one().await {
            Ok(row) => key(&row),
            Err(StoreError::DoesNotExist { .. }) => json!({"error": "DoesNotExist"}),
            Err(StoreError::MultipleObjectsReturned { .. }) => json!({"error": "MultipleObjectsReturned"}),
            Err(e) => return Err(e.to_string()),
        },
        "delete" => match set.delete().await {
            Ok(deleted) => {
                let by_model: serde_json::Map<String, Value> =
                    deleted.by_model.into_iter().map(|(label, n)| (label, json!(n))).collect();
                json!({"total": deleted.total, "by_model": by_model})
            }
            Err(StoreError::Refused(_)) => json!({"error": "Refused"}),
            Err(StoreError::Query(QueryError::Sliced(_))) => json!({"error": "Sliced"}),
            Err(e) => return Err(e.to_string()),
        },
        "update_empty" => {
            let nothing: M::Changes = serde_json::from_value(json!({})).map_err(|e| e.to_string())?;
            match set.update(nothing).await {
                Ok(n) => json!(n),
                Err(StoreError::Query(QueryError::Sliced(_))) => json!({"error": "Sliced"}),
                Err(e) => return Err(e.to_string()),
            }
        }
        other => match other.strip_prefix("values_list:") {
            Some(field) => Value::Array(set.values_list(Field::<M, Value>::new(leak(field))).await.map_err(err)?),
            None => return Err(format!("no call {other}")),
        },
    })
}

fn leak(text: &str) -> &'static str {
    Box::leak(text.to_owned().into_boxed_str())
}

/// The store's answer to a case.
pub async fn ask<S: Store>(store: &S, case: &Value) -> Result<Value, String> {
    let (query, call) = (&case["query"], case["call"].as_str().unwrap_or("list"));
    match case["model"].as_str().expect("a label") {
        "shop.Product" => answer::<product::Model, S>(store, query, call).await,
        "shop.Shop" => answer::<shop::Model, S>(store, query, call).await,
        "shop.Category" => answer::<category::Model, S>(store, query, call).await,
        "shapes.Reading" => answer::<reading::Model, S>(store, query, call).await,
        "shapes.Place" => answer::<place::Model, S>(store, query, call).await,
        "shapes.Defaults" => answer::<defaults::Model, S>(store, query, call).await,
        "shapes.Mod" => answer::<mod_::Model, S>(store, query, call).await,
        "shapes.Person" => answer::<person::Model, S>(store, query, call).await,
        "shapes.Account" => answer::<account::Model, S>(store, query, call).await,
        "shapes.Token" => answer::<token::Model, S>(store, query, call).await,
        other => Err(format!("no model {other} in this test")),
    }
}

/// Whether the store answered as Django: a `list` of an unordered queryset as a set.
pub fn same(case: &Value, found: &Result<Value, String>) -> bool {
    let expected = &case["result"];
    match found {
        Ok(Value::Array(found)) if case["call"] == "list" && case["ordered"] != true => {
            let sorted = |v: &Vec<Value>| {
                let mut v: Vec<String> = v.iter().map(Value::to_string).collect();
                v.sort();
                v
            };
            Some(sorted(found)) == expected.as_array().map(sorted)
        }
        Ok(found) => found == expected,
        Err(_) => false,
    }
}

/// The failures of a store over all cases, one line each.
pub fn failure(case: &Value, found: &Result<Value, String>) -> String {
    format!(
        "{} ({}, {}): Django {}, the store {:?}",
        case["name"], case["model"], case["call"], case["result"], found
    )
}
