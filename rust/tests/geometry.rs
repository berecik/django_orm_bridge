//! A PostGIS geometry column round-trips through a SeaORM entity.
//!
//! Needs the PostGIS container from `docker-compose.yml` (`docker compose up -d db`)
//! or another database named by `BRIDGE_DATABASE_URL`.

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

use geo_spike::{ActiveModel, Entity};

fn database_url() -> String {
    std::env::var("BRIDGE_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5444/bridge".to_owned())
}

#[tokio::test]
async fn point_round_trips_through_seaorm() -> Result<(), Box<dyn std::error::Error>> {
    let db = Database::connect(database_url()).await?;
    db.execute_unprepared(
        "create extension if not exists postgis;
         drop table if exists geo_spike;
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
