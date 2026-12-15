//! What `StoreError::Backend` carries from the database: never a SQL parameter or a row value. A
//! data error (SQLSTATE class 22) quotes the input it refused, so only its code goes in; other
//! errors keep the database's message, which names tables and constraints, not values.
//!
//! Needs the PostGIS container from `docker-compose.yml` or another database named by
//! `BRIDGE_DATABASE_URL`.

#![cfg(feature = "seaorm")]

use django_orm_bridge::{StoreError, db_error};
use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement};

fn database_url() -> String {
    std::env::var("BRIDGE_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5444/bridge".to_owned())
}

#[tokio::test]
async fn a_parameter_the_database_refused_is_not_in_the_error() {
    let db = Database::connect(database_url()).await.unwrap();
    let statement = Statement::from_sql_and_values(
        DatabaseBackend::Postgres,
        "select $1::text::int as n",
        ["s3cr3t-parameter".into()],
    );
    let error = db_error(db.query_one(statement).await.unwrap_err());
    let StoreError::Backend(text) = &error else {
        panic!("a data error is a backend error: {error:?}");
    };
    assert!(!text.contains("s3cr3t"), "{text}");
    assert!(text.contains("22P02"), "{text}");
}

#[tokio::test]
async fn other_errors_keep_the_databases_message() {
    let db = Database::connect(database_url()).await.unwrap();
    let error = db_error(
        db.execute_unprepared("select * from no_such_table_here")
            .await
            .unwrap_err(),
    );
    assert!(
        matches!(&error, StoreError::Backend(text) if text.contains("no_such_table_here") && text.contains("42P01")),
        "{error:?}"
    );
}
