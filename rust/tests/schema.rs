//! `ensure_schema` compares the migrations a crate was generated from with `django_migrations`.
//!
//! Needs the PostGIS container from `docker-compose.yml` (`docker compose up -d db`)
//! or another database named by `BRIDGE_DATABASE_URL`. Every case works in a schema of its own,
//! which is the search path of its connection, so the cases never meet.

#![cfg(feature = "seaorm")]

use django_orm_bridge::{BridgeError, SchemaVersion, ensure_schema};
use sea_orm::{ConnectOptions, ConnectionTrait, Database, DatabaseConnection};

const V: SchemaVersion = SchemaVersion {
    hash: "h",
    migrations: &[("shop", &["0001_initial", "0002_more"])],
    replaced: &[],
};

const SQUASHED: SchemaVersion = SchemaVersion {
    hash: "s",
    migrations: &[("app", &["0001_squashed_0003"])],
    replaced: &[(
        "app",
        "0001_squashed_0003",
        &["0001_initial", "0002_a", "0003_b"],
    )],
};

const NOTHING: SchemaVersion = SchemaVersion {
    hash: "n",
    migrations: &[],
    replaced: &[],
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

#[tokio::test]
async fn missing_and_unexpected_are_both_reported() {
    let db = connect(
        "both",
        Some(&[("shop", "0001_initial"), ("shop", "0003_new")]),
    )
    .await;
    let err = ensure_schema(&db, &V).await.unwrap_err();
    assert_eq!(
        err.to_string(),
        "database schema differs from the generated models: \
         missing [shop.0002_more], unexpected [shop.0003_new]"
    );
}

#[tokio::test]
async fn only_the_squash_applied_is_accepted() {
    let db = connect("squash_only", Some(&[("app", "0001_squashed_0003")])).await;
    assert!(ensure_schema(&db, &SQUASHED).await.is_ok());
}

#[tokio::test]
async fn the_squash_and_what_it_replaces_are_accepted() {
    let rows = [
        ("app", "0001_squashed_0003"),
        ("app", "0001_initial"),
        ("app", "0002_a"),
        ("app", "0003_b"),
    ];
    let db = connect("squash_all", Some(&rows)).await;
    assert!(ensure_schema(&db, &SQUASHED).await.is_ok());
}

#[tokio::test]
async fn the_replaced_migrations_alone_are_accepted() {
    let rows = [
        ("app", "0001_initial"),
        ("app", "0002_a"),
        ("app", "0003_b"),
    ];
    let db = connect("squash_replaced", Some(&rows)).await;
    assert!(ensure_schema(&db, &SQUASHED).await.is_ok());
}

#[tokio::test]
async fn part_of_what_a_squash_replaces_is_missing_the_squash() {
    let db = connect(
        "squash_partial",
        Some(&[("app", "0001_initial"), ("app", "0002_a")]),
    )
    .await;
    match ensure_schema(&db, &SQUASHED).await {
        Err(BridgeError::Schema {
            missing,
            unexpected,
        }) => {
            assert_eq!(missing, ["app.0001_squashed_0003"]);
            assert!(unexpected.is_empty());
        }
        other => panic!("expected Schema, got {other:?}"),
    }
}

#[tokio::test]
async fn an_unknown_migration_next_to_a_squash_is_unexpected() {
    let db = connect(
        "squash_unknown",
        Some(&[("app", "0001_squashed_0003"), ("app", "0009_x")]),
    )
    .await;
    match ensure_schema(&db, &SQUASHED).await {
        Err(BridgeError::Schema {
            missing,
            unexpected,
        }) => {
            assert!(missing.is_empty());
            assert_eq!(unexpected, ["app.0009_x"]);
        }
        other => panic!("expected Schema, got {other:?}"),
    }
}

#[tokio::test]
async fn no_expected_apps_is_a_valid_query() {
    let db = connect("no_apps", Some(&EXACT)).await;
    assert!(ensure_schema(&db, &NOTHING).await.is_ok());
    let db = connect("no_apps_no_table", None).await;
    assert!(matches!(
        ensure_schema(&db, &NOTHING).await,
        Err(BridgeError::NoMigrationsTable)
    ));
}

#[tokio::test]
async fn another_database_error_is_the_database_variant() {
    let db = connect("no_column", None).await;
    db.execute_unprepared("create table django_migrations (app varchar(255) not null)")
        .await
        .unwrap();
    assert!(matches!(
        ensure_schema(&db, &V).await,
        Err(BridgeError::Db(_))
    ));
}

/// B replaces the squash A and 0003; A replaces 0001 and 0002.
const NESTED: SchemaVersion = SchemaVersion {
    hash: "nested",
    migrations: &[("nested", &["B"])],
    replaced: &[
        ("nested", "A", &["0001", "0002"]),
        ("nested", "B", &["A", "0003"]),
    ],
};

#[tokio::test]
async fn a_nested_squash_applied_after_the_inner_one_is_accepted() {
    let rows = [
        ("nested", "0001"),
        ("nested", "0002"),
        ("nested", "A"),
        ("nested", "B"),
    ];
    let db = connect("nested_all", Some(&rows)).await;
    assert!(ensure_schema(&db, &NESTED).await.is_ok());
}

#[tokio::test]
async fn only_the_outer_squash_is_accepted() {
    let db = connect("nested_outer", Some(&[("nested", "B")])).await;
    assert!(ensure_schema(&db, &NESTED).await.is_ok());
}

#[tokio::test]
async fn the_migrations_under_both_squashes_are_accepted() {
    let rows = [("nested", "0001"), ("nested", "0002"), ("nested", "0003")];
    let db = connect("nested_inner", Some(&rows)).await;
    assert!(ensure_schema(&db, &NESTED).await.is_ok());
}

#[tokio::test]
async fn the_first_of_the_nested_migrations_alone_is_missing_the_outer_squash() {
    let db = connect("nested_first", Some(&[("nested", "0001")])).await;
    match ensure_schema(&db, &NESTED).await {
        Err(BridgeError::Schema {
            missing,
            unexpected,
        }) => {
            assert_eq!(missing, ["nested.B"]);
            assert!(unexpected.is_empty());
        }
        other => panic!("expected Schema, got {other:?}"),
    }
}
