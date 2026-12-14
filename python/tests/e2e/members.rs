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
use django_models::shop::{product, shop};
use django_orm_bridge::Geometry;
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
