//! Rows read through SeaORM equal the rows Django wrote (`manage.py orm_bridge parity --rows`), as
//! values: the structs compare equal, and their JSON is Django's text but for the offset of a
//! datetime, which comes back from `timestamptz` at UTC (the same instant).
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes a database
//! migrated and filled by Django as `DATABASE_URL` and its rows as `BRIDGE_ROWS_FILE`.
//!
//! It needs the crate's `seaorm` feature.

#![cfg(feature = "seaorm")]

use django_models::shapes::{defaults, place, reading, token};
use django_models::shop::{product, shop};
use django_orm_bridge::types::DateTime;
use sea_orm::entity::prelude::*;
use sea_orm::{Database, DatabaseConnection};
use serde_json::Value;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Compares every row Django wrote for `label` (the rows file may hold a row more than once, in
/// other time zones) with the row SeaORM reads; the number of rows compared and the number of
/// datetimes whose text differs in the offset only.
async fn compare<E>(db: &DatabaseConnection, label: &str, django: &[Value]) -> Result<(usize, usize), Box<dyn std::error::Error>>
where
    E: EntityTrait,
    E::Model: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let models: Vec<E::Model> = E::find().all(db).await?;
    let read: Vec<(Value, &E::Model)> =
        models.iter().map(|m| Ok((serde_json::to_value(m)?, m))).collect::<Result<_, serde_json::Error>>()?;
    let (mut rows, mut offsets) = (std::collections::BTreeSet::new(), 0);
    for row in django.iter().filter(|e| e["model"] == label).map(|e| &e["row"]) {
        let (found, seaorm_model) =
            read.iter().find(|(r, _)| r["id"] == row["id"]).ok_or_else(|| format!("{label} {}: not read", row["id"]))?;
        // equal as values: the model SeaORM read against the one Django's JSON gives
        let django_model: E::Model = serde_json::from_value(row.clone())?;
        assert_eq!(&django_model, *seaorm_model, "{label} {}", row["id"]);
        // equal as text, but for a datetime's offset
        for (key, value) in row.as_object().expect("a row is an object") {
            let other = &found[key];
            if value == other {
                continue;
            }
            let instants = (value.as_str().map(DateTime::parse_from_rfc3339), other.as_str().map(DateTime::parse_from_rfc3339));
            match instants {
                (Some(Ok(a)), Some(Ok(b))) if a == b => offsets += 1,
                _ => panic!("{label} {} {key}: Django {value}, SeaORM {other}", row["id"]),
            }
        }
        rows.insert(row["id"].to_string());
    }
    Ok((rows.len(), offsets))
}

#[tokio::test]
async fn rows_read_through_seaorm_equal_django_rows_as_values() -> TestResult {
    let Ok(path) = std::env::var("BRIDGE_ROWS_FILE") else {
        println!("values: skipped (BRIDGE_ROWS_FILE is not set)");
        return Ok(());
    };
    let django: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let db = Database::connect(std::env::var("DATABASE_URL")?).await?;
    let mut total = (0, 0);
    for (rows, offsets) in [
        compare::<shop::Entity>(&db, "shop.Shop", &django).await?,
        compare::<product::Entity>(&db, "shop.Product", &django).await?,
        compare::<defaults::Entity>(&db, "shapes.Defaults", &django).await?,
        compare::<place::Entity>(&db, "shapes.Place", &django).await?,
        compare::<reading::Entity>(&db, "shapes.Reading", &django).await?,
        compare::<token::Entity>(&db, "shapes.Token", &django).await?,
    ] {
        assert!(rows > 0, "a model without rows");
        total = (total.0 + rows, total.1 + offsets);
    }
    println!("values: compared {} rows, {} datetimes differ only in their offset", total.0, total.1);
    Ok(())
}
