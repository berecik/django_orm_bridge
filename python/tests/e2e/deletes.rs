//! The generated `delete_cascade` on each `on_delete` shape of the `rules` example app. Every test
//! mirrors one of `tests/test_delete_rules.py`, where Django's own collector runs the same delete on
//! the same rows: the refusals, totals and surviving rows below are the ones Django gives.
//!
//! Copied into a generated crate's `tests/` by `tests/test_generate_writes.py`, which passes a
//! database migrated by Django as `DATABASE_URL`. Each test makes and checks its own rows only.
//!
//! It needs the crate's `seaorm` feature.

#![cfg(feature = "seaorm")]

use django_models::rules::{album, artist, city, country, holder, keeper, node, passport, person, pet, region, song, x};
use django_orm_bridge::BridgeError;
use sea_orm::entity::prelude::*;
use sea_orm::{ActiveValue::Set, Database, DatabaseConnection};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn connect() -> Result<DatabaseConnection, DbErr> {
    Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL names the migrated database")).await
}

async fn new_node(db: &DatabaseConnection, name: &str, parent: Option<i64>) -> Result<node::Model, DbErr> {
    node::ActiveModel { name: Set(name.into()), parent_id: Set(parent), ..Default::default() }.insert(db).await
}

async fn new_holder(db: &DatabaseConnection, name: &str) -> Result<i64, DbErr> {
    Ok(holder::ActiveModel { name: Set(name.into()), ..Default::default() }.insert(db).await?.id)
}

async fn new_x(db: &DatabaseConnection, a: i64, b: i64) -> Result<i64, DbErr> {
    Ok(x::ActiveModel { a_id: Set(a), b_id: Set(b), ..Default::default() }.insert(db).await?.id)
}

#[tokio::test]
async fn a_cascade_cycle_deletes_each_row_once() -> TestResult {
    let db = connect().await?;
    let a = new_node(&db, "a", None).await?;
    let b = new_node(&db, "b", Some(a.id)).await?;
    let mut cycle: node::ActiveModel = a.clone().into();
    cycle.parent_id = Set(Some(b.id));
    cycle.update(&db).await?;
    let c = new_node(&db, "c", Some(a.id)).await?;
    let d = new_node(&db, "d", None).await?;

    assert_eq!(node::delete_cascade(&db, a.id).await?.total, 3);
    let left: Vec<i64> = node::Entity::find()
        .filter(node::Column::Id.is_in([a.id, b.id, c.id, d.id]))
        .all(&db)
        .await?
        .into_iter()
        .map(|n| n.id)
        .collect();
    assert_eq!(left, vec![d.id]);
    Ok(())
}

async fn artist_album_song(db: &DatabaseConnection) -> Result<(i64, i64, i64), DbErr> {
    let artist = artist::ActiveModel { name: Set("artist".into()), ..Default::default() }.insert(db).await?.id;
    let album = album::ActiveModel { artist_id: Set(artist), ..Default::default() }.insert(db).await?.id;
    let song =
        song::ActiveModel { artist_id: Set(artist), album_id: Set(album), ..Default::default() }.insert(db).await?.id;
    Ok((artist, album, song))
}

#[tokio::test]
async fn restrict_allows_rows_the_same_delete_removes() -> TestResult {
    let db = connect().await?;
    let (artist, album, song) = artist_album_song(&db).await?;
    assert_eq!(artist::delete_cascade(&db, artist).await?.total, 3);
    assert!(album::Entity::find_by_id(album).one(&db).await?.is_none());
    assert!(song::Entity::find_by_id(song).one(&db).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn restrict_refuses_rows_that_stay() -> TestResult {
    let db = connect().await?;
    let (artist, album, song) = artist_album_song(&db).await?;
    assert!(matches!(
        album::delete_cascade(&db, album).await,
        Err(BridgeError::Protected { model: "rules.Album", by: "rules.Song.album" })
    ));
    assert!(artist::Entity::find_by_id(artist).one(&db).await?.is_some());
    assert!(album::Entity::find_by_id(album).one(&db).await?.is_some());
    assert!(song::Entity::find_by_id(song).one(&db).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn set_default() -> TestResult {
    let db = connect().await?;
    keeper::ActiveModel { slug: Set("nobody".into()) }.insert(&db).await?;
    keeper::ActiveModel { slug: Set("kim".into()) }.insert(&db).await?;
    let pet = pet::ActiveModel { keeper_id: Set("kim".into()), ..Default::default() }.insert(&db).await?;
    assert_eq!(keeper::delete_cascade(&db, "kim".into()).await?.total, 1);
    assert_eq!(pet::Entity::find_by_id(pet.id).one(&db).await?.unwrap().keeper_id, "nobody");
    assert!(keeper::Entity::find_by_id("kim").one(&db).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn one_to_one_cascade() -> TestResult {
    let db = connect().await?;
    let person = person::ActiveModel { name: Set("p".into()), ..Default::default() }.insert(&db).await?.id;
    let passport = passport::ActiveModel { person_id: Set(person), ..Default::default() }.insert(&db).await?.id;
    assert_eq!(person::delete_cascade(&db, person).await?.total, 2);
    assert!(passport::Entity::find_by_id(passport).one(&db).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn three_levels() -> TestResult {
    let db = connect().await?;
    let new_country = |name: &'static str| country::ActiveModel { name: Set(name.into()), ..Default::default() };
    let country = new_country("c").insert(&db).await?.id;
    let other = new_country("o").insert(&db).await?.id;
    let mut regions = vec![];
    for parent in [country, country, other] {
        regions.push(region::ActiveModel { country_id: Set(parent), ..Default::default() }.insert(&db).await?.id);
    }
    let (first, second, kept) = (regions[0], regions[1], regions[2]);
    let mut cities = vec![];
    for parent in [first, first, second, kept] {
        cities.push(city::ActiveModel { region_id: Set(parent), ..Default::default() }.insert(&db).await?.id);
    }

    assert_eq!(country::delete_cascade(&db, country).await?.total, 6); // country + 2 regions + 3 cities
    let left_regions = region::Entity::find().filter(region::Column::Id.is_in(regions.clone())).all(&db).await?;
    assert_eq!(left_regions.into_iter().map(|r| r.id).collect::<Vec<_>>(), vec![kept]);
    let left_cities = city::Entity::find().filter(city::Column::Id.is_in(cities.clone())).all(&db).await?;
    assert_eq!(left_cities.into_iter().map(|c| c.region_id).collect::<Vec<_>>(), vec![kept]);
    assert!(country::Entity::find_by_id(other).one(&db).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn protect_is_not_excused_by_a_cascade_of_the_same_row() -> TestResult {
    let db = connect().await?;
    let holder = new_holder(&db, "h").await?;
    let x = new_x(&db, holder, holder).await?;
    assert!(matches!(
        holder::delete_cascade(&db, holder).await,
        Err(BridgeError::Protected { model: "rules.Holder", by: "rules.X.b" })
    ));
    assert!(holder::Entity::find_by_id(holder).one(&db).await?.is_some());
    assert!(x::Entity::find_by_id(x).one(&db).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn cascade_through_a_while_b_points_elsewhere() -> TestResult {
    let db = connect().await?;
    let holder = new_holder(&db, "h").await?;
    let other = new_holder(&db, "o").await?;
    let x = new_x(&db, holder, other).await?;
    assert_eq!(holder::delete_cascade(&db, holder).await?.total, 2);
    assert!(x::Entity::find_by_id(x).one(&db).await?.is_none());
    assert!(holder::Entity::find_by_id(other).one(&db).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn a_missing_row_deletes_nothing() -> TestResult {
    let db = connect().await?;
    assert_eq!(holder::delete_cascade(&db, 999_999_999).await?.total, 0);
    Ok(())
}
