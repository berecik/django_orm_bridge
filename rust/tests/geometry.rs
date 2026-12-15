//! PostGIS geometry and geography columns round-trip through SeaORM entities.
//!
//! Needs the PostGIS container from `docker-compose.yml` (`docker compose up -d db`)
//! or another database named by `BRIDGE_DATABASE_URL`.

#![cfg(feature = "seaorm")]

use django_orm_bridge::Geometry;
use sea_orm::entity::prelude::*;
use sea_orm::{ActiveValue::Set, ConnectionTrait, Database};

mod geo_spike {
    use django_orm_bridge::Geometry;
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "geo_spike")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(
            column_type = "custom(\"geometry\")",
            select_as = "bytea",
            save_as = "geometry"
        )]
        pub location: Geometry,
        #[sea_orm(
            column_type = "custom(\"geometry\")",
            select_as = "bytea",
            save_as = "geometry",
            nullable
        )]
        pub area: Option<Geometry>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

mod geography_spike {
    use django_orm_bridge::Geometry;
    use sea_orm::entity::prelude::*;

    #[derive(Clone, Debug, PartialEq, DeriveEntityModel)]
    #[sea_orm(table_name = "geography_spike")]
    pub struct Model {
        #[sea_orm(primary_key)]
        pub id: i64,
        #[sea_orm(
            column_type = "custom(\"geography\")",
            select_as = "bytea",
            save_as = "geography"
        )]
        pub location: Geometry,
        #[sea_orm(
            column_type = "custom(\"geography\")",
            select_as = "bytea",
            save_as = "geography",
            nullable
        )]
        pub area: Option<Geometry>,
    }

    #[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
    pub enum Relation {}

    impl ActiveModelBehavior for ActiveModel {}
}

use geo_spike::{ActiveModel, Entity};

/// `create extension if not exists postgis`, as the tests of this binary run it at once on a
/// database without PostGIS: the one that loses the race gets a unique violation (23505) on
/// `pg_extension` because the other has just created it, which is what it asked for.
async fn with_postgis(db: &sea_orm::DatabaseConnection) -> Result<(), sea_orm::DbErr> {
    match db
        .execute_unprepared("create extension if not exists postgis")
        .await
    {
        Err(sea_orm::DbErr::Exec(sea_orm::RuntimeErr::SqlxError(
            sea_orm::sqlx::Error::Database(e),
        ))) if e.code().as_deref() == Some("23505") => Ok(()),
        other => other.map(|_| ()),
    }
}

fn database_url() -> String {
    std::env::var("BRIDGE_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5444/bridge".to_owned())
}

#[tokio::test]
async fn point_round_trips_through_seaorm() -> Result<(), Box<dyn std::error::Error>> {
    let db = Database::connect(database_url()).await?;
    with_postgis(&db).await?;
    db.execute_unprepared(
        "drop table if exists geo_spike;
         create table geo_spike (
             id bigserial primary key,
             location geometry(Point, 4326) not null,
             area geometry null
         );",
    )
    .await?;
    let pool = db.get_postgres_connection_pool();

    let saved = ActiveModel {
        location: Set(Geometry::point(21.01, 52.23, 4326)),
        area: Set(None),
        ..Default::default()
    }
    .insert(&db)
    .await?;
    let read = Entity::find_by_id(saved.id).one(&db).await?.unwrap();
    assert_eq!(read.location.x(), Some(21.01));
    assert_eq!(read.location.y(), Some(52.23));
    assert_eq!(read.location.srid, Some(4326));
    assert_eq!(read.area, None);

    // PostGIS itself agrees on what was stored
    let (x,): (f64,) =
        sea_orm::sqlx::query_as("select ST_X(location) from geo_spike where id = $1")
            .bind(saved.id)
            .fetch_one(pool)
            .await?;
    assert_eq!(x, 21.01);
    Ok(())
}

#[tokio::test]
async fn geography_round_trips_through_seaorm() -> Result<(), Box<dyn std::error::Error>> {
    use geography_spike::{ActiveModel, Entity};

    let db = Database::connect(database_url()).await?;
    with_postgis(&db).await?;
    db.execute_unprepared(
        "drop table if exists geography_spike;
         create table geography_spike (
             id bigserial primary key,
             location geography(Point, 4326) not null,
             area geography(Polygon, 4326) null
         );",
    )
    .await?;
    let pool = db.get_postgres_connection_pool();

    let area = Geometry::from_wkt("POLYGON((21 52, 22 52, 22 53, 21 52))", 4326)?;
    let saved = ActiveModel {
        location: Set(Geometry::point(21.0122, 52.2297, 4326)),
        area: Set(Some(area.clone())),
        ..Default::default()
    }
    .insert(&db)
    .await?;
    let read = Entity::find_by_id(saved.id).one(&db).await?.unwrap();
    assert_eq!(read.location, Geometry::point(21.0122, 52.2297, 4326));
    assert_eq!(read.area, Some(area));

    // PostGIS itself agrees on what was stored
    let (x, y, kind): (f64, f64, String) = sea_orm::sqlx::query_as(
        "select ST_X(location::geometry), ST_Y(location::geometry), GeometryType(area) \
         from geography_spike where id = $1",
    )
    .bind(saved.id)
    .fetch_one(pool)
    .await?;
    assert_eq!((x, y, kind.as_str()), (21.0122, 52.2297, "POLYGON"));
    Ok(())
}

#[test]
fn wkt_builds_every_kind() -> Result<(), Box<dyn std::error::Error>> {
    for wkt in [
        "POINT(1 2)",
        "LINESTRING(2 2, 3 3)",
        "POLYGON((2 2, 3 2, 3 3, 2 2))",
        "MULTIPOINT((2 2), (3 3))",
        "MULTILINESTRING((2 2, 3 3))",
        "MULTIPOLYGON(((2 2, 3 2, 3 3, 2 2)))",
        "GEOMETRYCOLLECTION(POINT(2 2))",
    ] {
        let geometry = Geometry::from_wkt(wkt, 4326)?;
        assert_eq!(geometry.srid, Some(4326), "{wkt}");
        assert_eq!(
            Geometry::from_ewkb(&geometry.to_ewkb()?)?,
            geometry,
            "{wkt}"
        );
    }
    assert_eq!(
        Geometry::from_wkt("POINT(1 2)", 4326)?,
        Geometry::point(1.0, 2.0, 4326)
    );
    assert!(matches!(
        Geometry::from_wkt("POLYGON((", 4326),
        Err(django_orm_bridge::BridgeError::InvalidWkt(_))
    ));
    Ok(())
}
