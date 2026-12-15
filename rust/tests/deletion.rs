//! `Deletion::finish` deletes children before their parents, as a generated `collect` records
//! them: the deletes of the rows that point to a row are recorded before the delete of that row.
//!
//! Needs the PostGIS container from `docker-compose.yml` (`docker compose up -d db`) or another
//! database named by `BRIDGE_DATABASE_URL`. The test makes its own pair of tables, whose foreign
//! key is immediate (Django's are deferred to the commit and would hide a wrong order).

#![cfg(feature = "seaorm")]

use django_orm_bridge::__private::Deletion;
use sea_orm::{ConnectionTrait, Database, DbErr, TransactionTrait};

fn database_url() -> String {
    std::env::var("BRIDGE_DATABASE_URL")
        .unwrap_or_else(|_| "postgres://postgres:postgres@127.0.0.1:5444/bridge".to_owned())
}

async fn count(db: &impl ConnectionTrait, table: &str) -> Result<i64, DbErr> {
    let row = db
        .query_one(sea_orm::Statement::from_string(
            db.get_database_backend(),
            format!("select count(*) as n from deletion_test.{table}"),
        ))
        .await?
        .expect("count returns a row");
    row.try_get("", "n")
}

#[tokio::test]
async fn children_are_deleted_before_their_parents() -> Result<(), Box<dyn std::error::Error>> {
    let db = Database::connect(database_url()).await?;
    db.execute_unprepared(
        "drop schema if exists deletion_test cascade;
         create schema deletion_test;
         create table deletion_test.parent (id int primary key);
         create table deletion_test.child (
             id int primary key,
             parent_id int not null references deletion_test.parent (id) not deferrable
         );
         insert into deletion_test.parent values (1);
         insert into deletion_test.child values (10, 1);",
    )
    .await?;

    // what the generated collect of the parent records: its children's delete, then its own
    let txn = db.begin().await?;
    let mut state = Deletion::default();
    assert!(state.visit("t.Parent", "1".into()));
    assert!(state.visit("t.Child", "10".into()));
    state.delete(|db| {
        Box::pin(async move {
            db.execute_unprepared("delete from deletion_test.child where id = 10")
                .await
                .map(|done| done.rows_affected())
        })
    });
    state.delete(|db| {
        Box::pin(async move {
            db.execute_unprepared("delete from deletion_test.parent where id = 1")
                .await
                .map(|done| done.rows_affected())
        })
    });
    assert_eq!(state.finish(&txn).await?, 2);
    txn.commit().await?;

    assert_eq!(
        (count(&db, "parent").await?, count(&db, "child").await?),
        (0, 0)
    );
    db.execute_unprepared("drop schema deletion_test cascade")
        .await?;
    Ok(())
}
