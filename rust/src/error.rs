use sea_orm::DbErr;

/// Errors raised by the bridge's runtime support.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// Bytes read from the database are not a valid EWKB geometry.
    #[error("invalid EWKB geometry: {0}")]
    InvalidEwkb(#[from] geozero::error::GeozeroError),
    /// A delete was refused, as Django refuses it: rows of `by` (`app.Model.field`, whose
    /// `on_delete` is `PROTECT` or `RESTRICT`) still point to the `model` rows being deleted.
    #[error("cannot delete {model}: {by} still points to it")]
    Protected {
        model: &'static str,
        by: &'static str,
    },
    /// The database failed.
    #[error(transparent)]
    Db(#[from] DbErr),
}
