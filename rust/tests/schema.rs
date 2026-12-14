//! `ensure_schema` compares the migrations a crate was generated from with `django_migrations`.
//!
//! Needs the PostGIS container from `docker-compose.yml` (`docker compose up -d db`)
//! or another database named by `BRIDGE_DATABASE_URL`. Every case works in a schema of its own,
//! which is the search path of its connection, so the cases never meet.

use django_orm_bridge::{BridgeError, SchemaVersion, ensure_schema};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};

const V: SchemaVersion = SchemaVersion {
    hash: "h",
    migrations: &[("shop", &["0001_initial", "0002_more"])],
};

fn database_url() -> String {
    std::env::var("BRIDGE_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5444/bridge".to_owned())
}

/// A fresh schema `schema_test_<case>`, holding `django_migrations` with `rows` when given,
/// and a connection that uses it as its search path.
async fn connect(case: &str, rows: Option<&[(&str, &str)]>) -> DatabaseConnection {
    let schema = format!("schema_test_{case}");
    let admin = Database::connect(database_url()).await.unwrap();
    admin
        .execute_unprepared(&format!(
            "drop schema if exists {schema} cascade; create schema {schema};"
        ))
        .await
        .unwrap();
    if let Some(rows) = rows {
        admin
            .execute_unprepared(&format!(
                "create table {schema}.django_migrations (
                     id bigserial primary key,
                     app varchar(255) not null,
                     name varchar(255) not null,
                     applied timestamptz not null default now()
                 )"
            ))
            .await
            .unwrap();
        for (app, name) in rows {
            admin
                .execute_unprepared(&format!(
                    "insert into {schema}.django_migrations (app, name) values ('{app}', '{name}')"
                ))
                .await
                .unwrap();
        }
    }
    let mut options = ConnectOptions::new(database_url());
    options.set_schema_search_path(schema);
    Database::connect(options).await.unwrap()
}

const EXACT: [(&str, &str); 2] = [("shop", "0001_initial"), ("shop", "0002_more")];

#[tokio::test]
async fn exact_rows_are_accepted() {
    let db = connect("exact", Some(&EXACT)).await;
    assert!(ensure_schema(&db, &V).await.is_ok());
}

#[tokio::test]
async fn other_apps_are_ignored() {
    let mut rows = EXACT.to_vec();
    rows.push(("debug_toolbar", "0001_initial"));
    let db = connect("other_apps", Some(&rows)).await;
    assert!(ensure_schema(&db, &V).await.is_ok());
}

#[tokio::test]
async fn a_missing_migration_is_reported() {
    let db = connect("missing", Some(&EXACT[..1])).await;
    match ensure_schema(&db, &V).await {
        Err(BridgeError::Schema {
            missing,
            unexpected,
        }) => {
            assert_eq!(missing, ["shop.0002_more"]);
            assert!(unexpected.is_empty());
        }
        other => panic!("expected Schema, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unknown_migration_is_reported() {
    let mut rows = EXACT.to_vec();
    rows.push(("shop", "0003_new"));
    let db = connect("unexpected", Some(&rows)).await;
    let err = ensure_schema(&db, &V).await.unwrap_err();
    assert!(matches!(
        &err,
        BridgeError::Schema { missing, unexpected }
            if missing.is_empty() && unexpected == &["shop.0003_new"]
    ));
    assert_eq!(
        err.to_string(),
        "database schema differs from the generated models: missing [], unexpected [shop.0003_new]"
    );
}

#[tokio::test]
async fn a_missing_table_is_reported() {
    let db = connect("no_table", None).await;
    assert!(matches!(
        ensure_schema(&db, &V).await,
        Err(BridgeError::NoMigrationsTable)
    ));
}
