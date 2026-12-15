//! The members carried from the Django models: `@expression` members used in queries, and a
//! generated `@shared` member overridden in the custom file.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes a database
//! migrated by Django for the example project as `DATABASE_URL`, and writes into the custom file
//! of `shop.Product` the override `fn tier(&self) -> String { "mine".into() }`. Each test makes and
//! reads back its own rows only.
//!
//! It needs the crate's `seaorm` feature.

#![cfg(feature = "seaorm")]

use django_models::shop::product::ProductShared;
use django_models::shop::shop::ShopShared;
use django_models::shop::{product, shop};
use django_orm_bridge::{BridgeModel, Geometry, SeaOrmStore};
use sea_orm::entity::prelude::*;
use sea_orm::sea_query::ExprTrait;
use sea_orm::{ActiveValue::Set, Database, DatabaseConnection, QueryOrder, QuerySelect};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn connect() -> Result<DatabaseConnection, DbErr> {
    Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL names the migrated database")).await
}

async fn new_shop(db: &DatabaseConnection) -> Result<i64, DbErr> {
    let location = Set(Geometry::point(1.0, 2.0, 4326));
    Ok(shop::ActiveModel { location, ..Default::default() }.insert(db).await?.id)
}

async fn new_product(db: &DatabaseConnection, shop_id: i64, title: &str, price: i32) -> Result<product::Model, DbErr> {
    product::ActiveModel { shop_id: Set(shop_id), title: Set(title.into()), price_cents: Set(price), ..Default::default() }
        .insert(db)
        .await
}

#[tokio::test]
async fn expression_selects_filters_and_sorts() -> TestResult {
    let db = connect().await?;
    // shop a with 2 products, shop b with none
    let b = new_shop(&db).await?;
    let a = new_shop(&db).await?;
    new_product(&db, a, "one", 100).await?;
    new_product(&db, a, "two", 200).await?;

    let rows: Vec<(i64, i64)> = shop::Entity::find()
        .select_only()
        .column(shop::Column::Id)
        .expr(shop::product_count_expr())
        .filter(shop::Column::Id.is_in([a, b]))
        .filter(shop::product_count_expr().gte(0))
        .order_by_desc(shop::product_count_expr())
        .into_tuple()
        .all(&db)
        .await?;
    assert_eq!(rows, vec![(a, 2), (b, 0)]);

    let with_products: Vec<i64> = shop::Entity::find()
        .select_only()
        .column(shop::Column::Id)
        .filter(shop::Column::Id.is_in([a, b]))
        .filter(shop::product_count_expr().gt(0))
        .into_tuple()
        .all(&db)
        .await?;
    assert_eq!(with_products, vec![a]);
    Ok(())
}

#[tokio::test]
async fn an_expression_with_a_filter_and_a_quote() -> TestResult {
    let db = connect().await?;
    // Count("products", filter=Q(products__price_cents__lt=500, products__title__startswith="it's"))
    let s = new_shop(&db).await?;
    new_product(&db, s, "it's cheap", 100).await?;
    new_product(&db, s, "it's dear", 900).await?;
    new_product(&db, s, "its cheap", 100).await?;
    let count: Option<i64> = shop::Entity::find_by_id(s)
        .select_only()
        .expr(shop::cheap_count_expr())
        .into_tuple()
        .one(&db)
        .await?;
    assert_eq!(count, Some(1));
    Ok(())
}

/// `BRIDGE_EXPRESSIONS_FILE`: what Django computed for the `@expression` members of every
/// `shop.Shop` row that `tests/e2e/rows.py` wrote, `[{"pk", "product_count", "cheap_count"}]`.
#[tokio::test]
async fn the_sql_constants_compute_what_django_computes() -> TestResult {
    let Ok(path) = std::env::var("BRIDGE_EXPRESSIONS_FILE") else {
        println!("expressions: skipped (BRIDGE_EXPRESSIONS_FILE is not set)");
        return Ok(());
    };
    let django: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    let pks: Vec<i64> = django.iter().map(|row| row["pk"].as_i64().expect("a pk")).collect();
    assert!(!pks.is_empty(), "no shop.Shop rows to compare");
    let db = connect().await?;
    for (name, sql, expr) in [
        ("product_count", shop::PRODUCT_COUNT_SQL, shop::product_count_expr()),
        ("cheap_count", shop::CHEAP_COUNT_SQL, shop::cheap_count_expr()),
    ] {
        let expected: Vec<(i64, i64)> = django
            .iter()
            .map(|row| (row["pk"].as_i64().unwrap(), row[name].as_i64().expect("a count")))
            .collect();
        // SQLx with the constant: the outer query names the table as it is, not aliased
        let mut by_sqlx: Vec<(i64, i64)> =
            sea_orm::sqlx::query_as(&format!("SELECT id, {sql} FROM shop_shop WHERE id = ANY($1)"))
                .bind(&pks)
                .fetch_all(db.get_postgres_connection_pool())
                .await?;
        by_sqlx.sort();
        assert_eq!(by_sqlx, expected, "{name} through SQLx");
        // SeaORM with the expression
        let by_seaorm: Vec<(i64, i64)> = shop::Entity::find()
            .select_only()
            .column(shop::Column::Id)
            .expr_as(expr, name)
            .filter(shop::Column::Id.is_in(pks.clone()))
            .order_by_asc(shop::Column::Id)
            .into_tuple()
            .all(&db)
            .await?;
        assert_eq!(by_seaorm, expected, "{name} through SeaORM");
    }
    println!("expressions: compared {} rows", pks.len());
    Ok(())
}

#[tokio::test]
async fn custom_file_overrides_a_generated_member() -> TestResult {
    let db = connect().await?;
    let s = new_shop(&db).await?;
    let product = new_product(&db, s, "Tea", 250).await?;
    assert_eq!(product.tier(), "mine"); // the custom file's body
    assert_eq!(product::Generated(&product).tier(), "standard"); // the generated body is still there
    assert_eq!(product.label(), "Tea (2.5)"); // price_cents 250, the generated body
    Ok(())
}

/// A member that uses the database gives a future that is `Send` with `SeaOrmStore`: a
/// multi-threaded runtime spawns it (an async member, and one awaited then evaluated).
#[tokio::test(flavor = "multi_thread")]
async fn a_member_future_is_spawned_on_a_multi_threaded_runtime() -> TestResult {
    let db = connect().await?;
    let s = new_shop(&db).await?;
    new_product(&db, s, "Tea", 250).await?;
    let tray = new_product(&db, s, "Tray", 900).await?;
    let row = shop::Entity::find_by_id(s).one(&db).await?.expect("the shop");
    let store = SeaOrmStore::new(db);
    let spawned = tokio::spawn(async move {
        let total = row.product_total(&store).await?;
        let last = row.last_product(&store).await?;
        let leaves = row.leaf_categories(&store).await?.count().await?;
        Ok::<_, django_orm_bridge::StoreError>((total, last.map(|p| p.pk()), leaves))
    });
    assert_eq!(spawned.await??, (2, Some(tray.pk()), 0));
    Ok(())
}
