//! The migrations the models were generated from, as plain data; with the `seaorm` feature,
//! `ensure_schema` refuses a database whose applied migrations are not those.

#[cfg(feature = "seaorm")]
use std::collections::BTreeSet;

#[cfg(feature = "seaorm")]
use sea_orm::{ConnectionTrait, DbErr, RuntimeErr, Statement, Value, sqlx};

#[cfg(feature = "seaorm")]
use crate::BridgeError;

/// PostgreSQL's SQLSTATE for a table that does not exist.
#[cfg(feature = "seaorm")]
const UNDEFINED_TABLE: &str = "42P01";

/// The migrations Django had applied when the crate was generated.
#[derive(Debug, Clone, Copy)]
pub struct SchemaVersion {
    /// A digest of the migration list, for telling two generated crates apart.
    pub hash: &'static str,
    /// For every app, its migration names in the order Django applies them. A squashed
    /// migration stands for the migrations it replaces, which are not listed.
    pub migrations: &'static [(&'static str, &'static [&'static str])],
    /// For every squashed migration of `migrations`, and every squash those replace: its app,
    /// its name and the names it replaces (`other_app.name` for one of another app). Django records a squash and
    /// the migrations it replaces alike, whichever way the database got there.
    pub replaced: &'static [(&'static str, &'static str, &'static [&'static str])],
}

#[cfg(feature = "seaorm")]
impl SchemaVersion {
    /// The labels (`app.name`) of what `app.squash` replaces.
    fn replaced_by(&self, label: &str) -> Vec<String> {
        self.replaced
            .iter()
            .filter(|(app, squash, _)| format!("{app}.{squash}") == label)
            .flat_map(|(app, _, names)| {
                names.iter().map(move |name| {
                    if name.contains('.') {
                        (*name).to_owned()
                    } else {
                        format!("{app}.{name}")
                    }
                })
            })
            .collect()
    }

    /// Whether `label` counts as applied: it is, or it is a squash and everything it replaces
    /// counts as applied by the same rule (a squash may replace a squash).
    fn satisfied(&self, label: &str, applied: &BTreeSet<String>) -> bool {
        if applied.contains(label) {
            return true;
        }
        let covers = self.replaced_by(label);
        !covers.is_empty() && covers.iter().all(|r| self.satisfied(r, applied))
    }

    /// Everything `label` replaces, directly or through the squashes it replaces.
    fn covered(&self, label: &str, into: &mut BTreeSet<String>) {
        for replaced in self.replaced_by(label) {
            if into.insert(replaced.clone()) {
                self.covered(&replaced, into);
            }
        }
    }
}

/// Checks that `django_migrations` holds the migrations of `expected` for its apps, and no other
/// migration of those apps.
///
/// A squashed migration is satisfied when it is applied or when everything it replaces is, by the
/// same rule for a squash it replaces; what it replaces, directly or not, is never unexpected.
/// Rows of other apps are ignored. `hash` identifies the generated list and is not compared with
/// the database.
///
/// The table is looked up through the connection's search path. Call this on a connection, not
/// inside an open transaction: a missing table aborts the transaction.
#[cfg(feature = "seaorm")]
pub async fn ensure_schema<C: ConnectionTrait>(
    db: &C,
    expected: &SchemaVersion,
) -> Result<(), BridgeError> {
    let apps: Vec<Value> = expected
        .migrations
        .iter()
        .map(|(app, _)| Value::from(*app))
        .collect();
    let placeholders: Vec<String> = (1..=apps.len()).map(|i| format!("${i}")).collect();
    let filter = if apps.is_empty() {
        "false".to_owned()
    } else {
        format!("app in ({})", placeholders.join(", "))
    };
    let rows = db
        .query_all(Statement::from_sql_and_values(
            db.get_database_backend(),
            format!("select app, name from django_migrations where {filter}"),
            apps,
        ))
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
    let mut replaced = BTreeSet::new();
    let mut missing = Vec::new();
    for label in &wanted {
        if !expected.satisfied(label, &applied) {
            missing.push(label.clone());
        }
        expected.covered(label, &mut replaced);
    }
    let unexpected: Vec<String> = applied
        .iter()
        .filter(|label| !wanted.contains(*label) && !replaced.contains(*label))
        .cloned()
        .collect();
    if missing.is_empty() && unexpected.is_empty() {
        Ok(())
    } else {
        Err(BridgeError::Schema {
            missing,
            unexpected,
        })
    }
}

#[cfg(feature = "seaorm")]
fn is_undefined_table(err: &DbErr) -> bool {
    match err {
        DbErr::Query(RuntimeErr::SqlxError(sqlx::Error::Database(e)))
        | DbErr::Exec(RuntimeErr::SqlxError(sqlx::Error::Database(e))) => {
            e.code().as_deref() == Some(UNDEFINED_TABLE)
        }
        _ => false,
    }
}
