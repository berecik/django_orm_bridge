/// Errors raised by the bridge's runtime support.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BridgeError {
    /// Bytes read from the database are not a valid EWKB geometry.
    #[error("invalid EWKB geometry: {0}")]
    InvalidEwkb(#[from] geozero::error::GeozeroError),
    /// Text given to `Geometry::from_wkt` is not a valid WKT geometry.
    #[error("invalid WKT geometry: {0}")]
    InvalidWkt(geozero::error::GeozeroError),
    /// A delete was refused, as Django refuses it: rows of `by` (`app.Model.field`, whose
    /// `on_delete` is `PROTECT` or `RESTRICT`) still point to the `model` rows being deleted.
    #[error("cannot delete {model}: {by} still points to it")]
    Protected {
        /// The label of the model whose rows the delete would remove.
        model: &'static str,
        /// The relation that refuses it, `app.Model.field`.
        by: &'static str,
    },
    /// The applied migrations are not those the models were generated from. Entries are `app.name`.
    #[error(
        "database schema differs from the generated models: missing [{}], unexpected [{}]",
        .missing.join(", "),
        .unexpected.join(", ")
    )]
    Schema {
        /// Migrations the crate expects that the database has not applied, `app.name`.
        missing: Vec<String>,
        /// Migrations the database has applied that the crate does not know, `app.name`.
        unexpected: Vec<String>,
    },
    /// The database has no `django_migrations` table: Django never migrated it.
    #[error("the database has no django_migrations table")]
    NoMigrationsTable,
    /// The database failed.
    #[cfg(feature = "seaorm")]
    #[error(transparent)]
    Db(#[from] sea_orm::DbErr),
}
