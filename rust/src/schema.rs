//! Refuses a database whose applied migrations are not those the models were generated from.

use std::collections::BTreeSet;

use sea_orm::{ConnectionTrait, DbErr, RuntimeErr, Statement, sqlx};

use crate::BridgeError;

/// PostgreSQL's SQLSTATE for a table that does not exist.
const UNDEFINED_TABLE: &str = "42P01";

/// The migrations Django had applied when the crate was generated.
#[derive(Debug, Clone, Copy)]
pub struct SchemaVersion {
    /// A digest of the migration list, for telling two generated crates apart.
    pub hash: &'static str,
    /// For every app, its migration names in the order Django applies them.
    pub migrations: &'static [(&'static str, &'static [&'static str])],
}

/// Checks that `django_migrations` holds exactly the migrations of `expected` for its apps.
///
/// Rows of other apps are ignored. The table is looked up through the connection's search path.
pub async fn ensure_schema<C: ConnectionTrait>(
    db: &C,
    expected: &SchemaVersion,
) -> Result<(), BridgeError> {
    let apps: Vec<String> = expected
        .migrations
        .iter()
        .map(|(app, _)| format!("'{}'", app.replace('\'', "''")))
        .collect();
    // `in ()` is not SQL; with no app to look at, the list holds one that no migration has
    let apps = if apps.is_empty() { "''".to_owned() } else { apps.join(", ") };
    let sql = format!("select app, name from django_migrations where app in ({apps})");
    let rows = db
        .query_all(Statement::from_string(db.get_database_backend(), sql))
        .await
        .map_err(|err| {
            if is_undefined_table(&err) {
                BridgeError::NoMigrationsTable
            } else {
                err.into()
            }
        })?;
    let mut applied = BTreeSet::new();
    for row in rows {
        let app: String = row.try_get("", "app")?;
        let name: String = row.try_get("", "name")?;
        applied.insert(format!("{app}.{name}"));
    }
    let wanted: BTreeSet<String> = expected
        .migrations
        .iter()
        .flat_map(|(app, names)| names.iter().map(move |name| format!("{app}.{name}")))
        .collect();
    let missing: Vec<String> = wanted.difference(&applied).cloned().collect();
    let unexpected: Vec<String> = applied.difference(&wanted).cloned().collect();
    if missing.is_empty() && unexpected.is_empty() {
        Ok(())
    } else {
        Err(BridgeError::Schema {
            missing,
            unexpected,
        })
    }
}

fn is_undefined_table(err: &DbErr) -> bool {
    match err {
        DbErr::Query(RuntimeErr::SqlxError(sqlx::Error::Database(e)))
        | DbErr::Exec(RuntimeErr::SqlxError(sqlx::Error::Database(e))) => {
            e.code().as_deref() == Some(UNDEFINED_TABLE)
        }
        _ => false,
    }
}
