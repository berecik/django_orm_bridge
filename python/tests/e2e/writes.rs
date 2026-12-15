//! Rows written and deleted from Rust behave as Django's: write-time defaults, `auto_now` and
//! `auto_now_add`, bulk writes and `on_delete`.
//!
//! Copied into a generated crate's `tests/` by `tests/test_generate_writes.py`, which passes a
//! database migrated by Django for the example project as `DATABASE_URL`. Cargo runs the tests in
//! parallel: each one makes the rows it needs and reads back only those.
//!
//! It needs the crate's `seaorm` feature.

#![cfg(feature = "seaorm")]

use django_models::auth::user;
use django_models::shapes::{defaults, place};
use django_models::shop::{category, product, shop, shop_categories};
use django_orm_bridge::{BridgeError, Geometry};
use sea_orm::entity::prelude::*;
use sea_orm::{ActiveValue::Set, Database, DatabaseConnection, QueryOrder};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn connect() -> Result<DatabaseConnection, DbErr> {
    Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL names the migrated database")).await
}

async fn new_shop(db: &DatabaseConnection) -> Result<shop::Model, DbErr> {
    shop::ActiveModel { location: Set(Geometry::point(1.0, 2.0, 4326)), ..Default::default() }.insert(db).await
}

async fn new_product(db: &DatabaseConnection, shop_id: i64, title: &str) -> Result<product::Model, DbErr> {
    product::ActiveModel { shop_id: Set(shop_id), title: Set(title.into()), ..Default::default() }.insert(db).await
}

async fn new_category(db: &DatabaseConnection, slug: &str, parent: Option<&str>) -> Result<category::Model, DbErr> {
    category::ActiveModel { slug: Set(slug.into()), parent_id: Set(parent.map(Into::into)) }.insert(db).await
}

async fn link(db: &DatabaseConnection, shop_id: i64, slug: &str) -> Result<shop_categories::Model, DbErr> {
    shop_categories::ActiveModel { shop_id: Set(shop_id), category_id: Set(slug.into()), ..Default::default() }
        .insert(db)
        .await
}

async fn new_user(db: &DatabaseConnection, username: &str) -> Result<user::Model, DbErr> {
    user::ActiveModel {
        password: Set(Some("!".into())),   // a secret: None stands for "not read"
        username: Set(username.into()),
        first_name: Set(String::new()),
        last_name: Set(String::new()),
        email: Set(String::new()),
        ..Default::default()
    }
    .insert(db)
    .await
}

async fn shop_in_db(db: &DatabaseConnection, id: i64) -> Result<shop::Model, DbErr> {
    Ok(shop::Entity::find_by_id(id).one(db).await?.expect("the shop is in the database"))
}

#[tokio::test]
async fn defaults_and_timestamps_match_django() -> TestResult {
    let db = connect().await?;
    let s = new_shop(&db).await?;
    assert_eq!(s.name, "The \"Corner\" \\ Café");
    assert_eq!(s.meta, serde_json::json!({}));
    assert!(s.opened <= s.changed);
    let stored = shop_in_db(&db, s.id).await?;
    assert_eq!(stored.name, "The \"Corner\" \\ Café");
    assert_eq!(stored.meta, serde_json::json!({}));
    assert_eq!((stored.opened, stored.changed), (s.opened, s.changed));

    let before = s.changed;
    let opened = s.opened;
    let mut a: shop::ActiveModel = s.into();
    a.r#type = Set(Some("x".into()));
    assert!(a.update(&db).await?.changed > before);
    let stored = shop_in_db(&db, stored.id).await?;
    assert!(stored.changed > before);
    assert_eq!(stored.opened, opened); // auto_now_add is set on insert only
    assert_eq!(stored.r#type.as_deref(), Some("x"));
    Ok(())
}

#[tokio::test]
async fn a_callable_default_fills_a_new_user() -> TestResult {
    let db = connect().await?;
    let start = django_orm_bridge::__private::now();
    let u = new_user(&db, "callable-default").await?;
    let stored = user::Entity::find_by_id(u.id).one(&db).await?.expect("the user is in the database");
    // Postgres rounds to microseconds; the clock read before the insert has more digits
    assert!(stored.date_joined.timestamp_micros() >= start.timestamp_micros());
    assert!(stored.is_active && !stored.is_staff && !stored.is_superuser);
    Ok(())
}

#[tokio::test]
async fn values_the_caller_set_are_kept() -> TestResult {
    let db = connect().await?;
    let opened = DateTimeWithTimeZone::parse_from_rfc3339("2001-02-03T04:05:06+00:00")?;
    let s = shop::ActiveModel {
        name: Set("Mine".into()),
        meta: Set(serde_json::json!({"k": 1})),
        opened: Set(opened),
        changed: Set(opened),
        location: Set(Geometry::point(1.0, 2.0, 4326)),
        ..Default::default()
    }
    .insert(&db)
    .await?;
    let stored = shop_in_db(&db, s.id).await?;
    assert_eq!(stored.name, "Mine");
    assert_eq!(stored.meta, serde_json::json!({"k": 1}));
    assert!(stored.opened > opened); // auto_now_add: Django overwrites it on insert
    assert!(stored.changed > opened); // auto_now: Django overwrites it on every save
    Ok(())
}

#[tokio::test]
async fn constant_defaults_are_what_django_writes() -> TestResult {
    // `tests/e2e/rows.py` saved a `Defaults` and a `Place` through Django with every default left
    // alone: those are the first rows; a row inserted from Rust the same way must hold the same values
    let db = connect().await?;
    let django = defaults::Entity::find().order_by_asc(defaults::Column::Id).one(&db).await?.expect("rows.py");
    let rust = defaults::ActiveModel { ..Default::default() }.insert(&db).await?;
    assert_eq!(defaults::Model { id: django.id, ..rust.clone() }, django);
    assert_eq!(rust.price, Decimal::new(0, 2));
    assert_eq!(rust.spot, Geometry::point(1.5, -2.25, 4326));

    let django = place::Entity::find().order_by_asc(place::Column::Id).one(&db).await?.expect("rows.py");
    assert_eq!(django.title, "django defaults");
    let rust = place::ActiveModel { title: Set("rust defaults".into()), ..Default::default() }.insert(&db).await?;
    assert_eq!(rust.location, Geometry::point(0.0, 0.0, 4326)); // the real model's default
    assert_eq!(rust.location, django.location);
    // Django stores a FileField without a file as "", nullable or not
    assert_eq!((&rust.r#type, rust.image_file.as_deref()), (&None, Some("")));
    assert_eq!(rust.image_file, django.image_file);
    assert!(rust.created_date > django.created_date);
    Ok(())
}

#[tokio::test]
async fn bulk_insert_applies_defaults() -> TestResult {
    let db = connect().await?;
    let shop_id = new_shop(&db).await?.id;
    product::insert_many(
        &db,
        vec![product::ActiveModel { shop_id: Set(shop_id), title: Set("a".into()), ..Default::default() }],
    )
    .await?;
    let stored = product::Entity::find().filter(product::Column::ShopId.eq(shop_id)).one(&db).await?.unwrap();
    assert_eq!(stored.price_cents, 0);
    assert_eq!(stored.title, "a");
    product::insert_many(&db, vec![]).await?; // nothing to insert is no error
    Ok(())
}

#[tokio::test]
async fn bulk_update_sets_auto_now() -> TestResult {
    let db = connect().await?;
    let s = new_shop(&db).await?;
    shop::update_many()
        .col_expr(shop::Column::Type, Expr::value("bulk"))
        .filter(shop::Column::Id.eq(s.id))
        .exec(&db)
        .await?;
    let stored = shop_in_db(&db, s.id).await?;
    assert_eq!(stored.r#type.as_deref(), Some("bulk"));
    assert!(stored.changed > s.changed);
    assert_eq!(stored.opened, s.opened);
    Ok(())
}

#[tokio::test]
async fn delete_follows_on_delete() -> TestResult {
    let db = connect().await?;
    // shop with 2 products and 1 category link; a child category of a parent category
    let shop_id = new_shop(&db).await?.id;
    let other_shop = new_shop(&db).await?.id;
    new_product(&db, shop_id, "one").await?;
    new_product(&db, shop_id, "two").await?;
    let kept = new_product(&db, other_shop, "kept").await?;
    new_category(&db, "parent", None).await?;
    new_category(&db, "child", Some("parent")).await?;
    link(&db, shop_id, "child").await?;

    assert_eq!(shop::delete_cascade(&db, shop_id).await?.total, 4); // shop + 2 products + 1 link row
    assert!(shop::Entity::find_by_id(shop_id).one(&db).await?.is_none());
    assert_eq!(product::Entity::find().filter(product::Column::ShopId.eq(shop_id)).count(&db).await?, 0);
    assert_eq!(shop_categories::Entity::find().filter(shop_categories::Column::ShopId.eq(shop_id)).count(&db).await?, 0);
    assert!(product::Entity::find_by_id(kept.id).one(&db).await?.is_some());
    assert!(category::Entity::find_by_id("child").one(&db).await?.is_some());

    assert_eq!(category::delete_cascade(&db, "parent".into()).await?.total, 1); // SET_NULL deletes nothing else
    assert_eq!(category::Entity::find_by_id("child").one(&db).await?.unwrap().parent_id, None);
    assert!(category::Entity::find_by_id("parent").one(&db).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn deleting_a_category_removes_its_links() -> TestResult {
    let db = connect().await?;
    let shop_id = new_shop(&db).await?.id;
    new_category(&db, "linked", None).await?;
    new_category(&db, "kept-link", None).await?;
    link(&db, shop_id, "linked").await?;
    let kept = link(&db, shop_id, "kept-link").await?;

    assert_eq!(category::delete_cascade(&db, "linked".into()).await?.total, 2); // the category + its link row
    let links = shop_categories::Entity::find().filter(shop_categories::Column::ShopId.eq(shop_id)).all(&db).await?;
    assert_eq!(links, vec![kept]);
    assert!(shop::Entity::find_by_id(shop_id).one(&db).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn protect_refuses() -> TestResult {
    let db = connect().await?;
    // a shop whose owner is user u
    let u = new_user(&db, "protected-owner").await?.id;
    let mut s: shop::ActiveModel = new_shop(&db).await?.into();
    s.owner_id = Set(Some(u));
    let s = s.update(&db).await?;
    assert!(matches!(
        user::delete_cascade(&db, u).await,
        Err(BridgeError::Protected { model: "auth.User", by: "shop.Shop.owner" })
    ));
    assert!(user::Entity::find_by_id(u).one(&db).await?.is_some()); // the transaction rolled back
    assert_eq!(shop_in_db(&db, s.id).await?.owner_id, Some(u));

    let free = new_user(&db, "no-shop").await?.id;
    assert_eq!(user::delete_cascade(&db, free).await?.total, 1);
    assert!(user::Entity::find_by_id(free).one(&db).await?.is_none());
    Ok(())
}
