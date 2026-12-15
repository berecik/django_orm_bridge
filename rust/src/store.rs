//! Where the rows of the models are: the [`Store`] a [`crate::QuerySet`] runs on. The same model
//! code runs on any store: SQL through SeaORM in the service, rows held in memory
//! ([`crate::MemoryStore`]), a remote service. A store implements the semantics documented in
//! [`crate::query`'s contract](crate::Query).
//!
//! # What each write means (Django's operation it is)
//!
//! - [`Store::insert`] is `Model.objects.create(**new)`: a SQL store applies Django's defaults,
//!   `auto_now_add` and `auto_now`; [`crate::MemoryStore`] applies none of them (it has no
//!   clock and no defaults: a field `New` leaves out is NULL when nullable, an integer key the
//!   largest plus one, anything else refused). A cache in front of a server gets those values
//!   from the server's answer.
//! - [`Store::save`] is `instance.save()`: every field written, `auto_now` set, inserted when the
//!   key is new.
//! - [`Store::update`] is `instance.save(update_fields=[...])` of the fields `changes` changes:
//!   `auto_now` set (by a SQL store; the in-memory store has no clock and sets nothing); no
//!   changes, nothing written.
//! - [`Store::update_where`] is `queryset.update(**changes)`: no `auto_now`, no defaults; no
//!   changes, 0 and nothing touched; a sliced query refused, with Django's message.
//! - [`Store::delete`] and [`Store::delete_where`] are `instance.delete()` and
//!   `queryset.delete()`: one collector over every row, `on_delete` followed, [`Deleted`] as
//!   Django's `(total, {label: n})`; a sliced query refused.
//! - The primary key of a row cannot be changed through `update`/`update_where`: refused (insert a
//!   new row and delete the old one).
//!
//! # A store that holds part of the rows
//!
//! A cache may hold only some rows of a model. It answers only what those rows decide, and
//! [`StoreError::NotCached`] naming the model for everything else, never a result computed from
//! incomplete data: [`Store::get`] of a key it holds gives the row; `get` of a key it does not
//! hold, and every query on the model ([`Store::list`], [`Store::count`], so `get(q)`, `first`,
//! `exists`), answer `NotCached` until the store holds every row of the model; a relation step or
//! a cascade likewise for the models it reaches; a member value it does not hold likewise. Only a
//! store that holds every row answers `get` with `None` (and a forward relation with
//! `DoesNotExist`). [`crate::MemoryStore`] holds every row of a model once told so
//! (`mark_complete`, `mark_all_complete`).
//!
//! The methods return futures that are `Send` (except on `wasm32`, which has no threads), so code
//! generic over `S: Store` can be spawned on a multi-threaded runtime: they are written
//! `fn … -> impl Future<Output = …> + MaybeSend` rather than `async fn`, whose futures a generic
//! caller cannot prove `Send`. An implementation writes them as plain `async fn`s.

use std::future::Future;

use crate::model::BridgeModel;
use crate::query::{Query, QueryError, Value};

/// `Send` where there are threads; nothing on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSend: Send {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Send + ?Sized> MaybeSend for T {}
/// `Send` where there are threads; nothing on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSend {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSend for T {}

/// `Sync` where there are threads; nothing on `wasm32`.
#[cfg(not(target_arch = "wasm32"))]
pub trait MaybeSync: Sync {}
#[cfg(not(target_arch = "wasm32"))]
impl<T: Sync + ?Sized> MaybeSync for T {}
/// `Sync` where there are threads; nothing on `wasm32`.
#[cfg(target_arch = "wasm32")]
pub trait MaybeSync {}
#[cfg(target_arch = "wasm32")]
impl<T: ?Sized> MaybeSync for T {}

/// What a delete removed, as Django's `delete()` returns it: the total and the count per model
/// label (labels in order, models with no row deleted left out).
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[non_exhaustive]
pub struct Deleted {
    /// How many rows were deleted, cascades included.
    pub total: u64,
    /// The count per model label, sorted by label; models with none left out.
    pub by_model: Vec<(String, u64)>,
}

impl Deleted {
    /// From counts per label, in any order and with repeats.
    pub fn from_counts(counts: impl IntoIterator<Item = (String, u64)>) -> Deleted {
        let mut by: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
        for (label, n) in counts {
            *by.entry(label).or_default() += n;
        }
        let by_model: Vec<(String, u64)> = by.into_iter().filter(|(_, n)| *n > 0).collect();
        Deleted {
            total: by_model.iter().map(|(_, n)| n).sum(),
            by_model,
        }
    }
}

/// Django's messages for a write on a sliced queryset.
pub(crate) const UPDATE_SLICED: &str = "Cannot update a query once a slice has been taken.";
pub(crate) const DELETE_SLICED: &str = "Cannot use 'limit' or 'offset' with delete().";

/// Refuses a sliced query for a bulk write.
pub(crate) fn unsliced<M>(query: &Query<M>, message: &'static str) -> Result<(), StoreError> {
    if query.raw().is_sliced() {
        return Err(QueryError::Sliced(message).into());
    }
    Ok(())
}

/// The message of a key change.
pub(crate) fn key_change(model: &str) -> StoreError {
    StoreError::Refused(format!(
        "{model}: the primary key of a row cannot be changed; insert a new row and delete the old one"
    ))
}

/// Why a store did not answer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// Django's `Model.DoesNotExist`.
    #[error("{model} matching query does not exist.")]
    /// The model's label.
    DoesNotExist {
        /// The model's label.
        model: String,
    },
    /// Django's `MultipleObjectsReturned`; `get` asks for two rows, so it knows "two or more".
    #[error("get() returned more than one {model} -- it returned at least {at_least}!")]
    /// The model's label.
    MultipleObjectsReturned {
        /// The model's label.
        model: String,
        /// How many rows were found, at least (the store asks for two).
        at_least: u64,
    },
    /// The store's own failure (the database, the network).
    #[error("{0}")]
    Backend(String),
    /// A unique constraint (the primary key included) refused the write: a row with the same
    /// value is there already. A conflict, not a failure: the write may be retried as an update.
    /// `SeaOrmStore` gives it too for a deadlock or a serialization failure (SQLSTATE 40P01,
    /// 40001): the transaction was rolled back and the same request may succeed again.
    #[error("{0}")]
    Conflict(String),
    /// A foreign key refused the write: it points to no row (or a row still pointed to was
    /// removed by the database). With Django's deferred foreign keys this comes when the
    /// transaction commits.
    #[error("{0}")]
    ForeignKey(String),
    /// The store will not do it: a protected row, a write it cannot apply, a query it cannot run.
    #[error("{0}")]
    Refused(String),
    /// What the store does not hold: an `@expression` member's value for a row (the in-memory
    /// store has only the values loaded into it), or every row of a model that a relation step or
    /// a cascade needs (a store holding part of the rows).
    #[error("{model}: {what} is not cached")]
    /// The model's label.
    NotCached {
        /// The model's label.
        model: String,
        /// What is missing: a member's value, every row, a row.
        what: String,
    },
    /// The store cannot be reached (a remote store offline). Reserved for the remote and offline
    /// stores; retry later.
    #[error("unavailable: {0}")]
    Unavailable(String),
    /// A write based on an outdated row: the row changed since it was read. Reserved for the
    /// remote and offline stores.
    #[error("{model} {pk}: the row changed since it was read")]
    /// The model's label.
    Stale {
        /// The model's label.
        model: String,
        /// The row's key, as text.
        pk: String,
    },
    /// A write a server made whose row this caller may not read (`RemoteStore`): the write is
    /// done, the row is not given. Not a reason to retry: the write would be made again.
    #[error("{model}: the write was made; the row written is not one this caller may read")]
    NotShown {
        /// The model's label.
        model: String,
    },
    /// The query does not fit the model.
    #[error(transparent)]
    Query(#[from] QueryError),
}

/// Rows of the models, read and written as Django's ORM reads and writes them.
pub trait Store: MaybeSend + MaybeSync {
    /// The row whose key is `pk`, if there is one.
    fn get<M: BridgeModel>(
        &self,
        pk: M::Pk,
    ) -> impl Future<Output = Result<Option<M>, StoreError>> + MaybeSend;

    /// The rows of the query, in its order. The store calls [`Query::check`] first.
    fn list<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<Vec<M>, StoreError>> + MaybeSend;

    /// How many rows the query has (its slice applied).
    fn count<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend;

    /// Inserts a row; the row as stored (its key assigned).
    fn insert<M: BridgeModel>(
        &self,
        new: M::New,
    ) -> impl Future<Output = Result<M, StoreError>> + MaybeSend;

    /// Changes fields of the row `pk` (Django's `save(update_fields=...)`: `auto_now` set by a SQL
    /// store); the row as stored. `DoesNotExist` when there is none; a key change refused.
    fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> impl Future<Output = Result<M, StoreError>> + MaybeSend;

    /// Writes the whole row, inserting it when its key is not there yet (Django's `save()`).
    fn save<M: BridgeModel>(
        &self,
        row: M,
    ) -> impl Future<Output = Result<M, StoreError>> + MaybeSend;

    /// Deletes the row `pk` as Django's `Model.delete()` does (its `on_delete` rules); what was
    /// deleted in all, nothing when there is no row `pk`.
    fn delete<M: BridgeModel>(
        &self,
        pk: M::Pk,
    ) -> impl Future<Output = Result<Deleted, StoreError>> + MaybeSend;

    /// The values of the `@expression` member `name` for the rows `pks` (those that exist), as JSON.
    fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> impl Future<Output = Result<Vec<(M::Pk, Value)>, StoreError>> + MaybeSend;

    /// `queryset.update(changes)`: changes every row of the query; how many rows matched, 0 when
    /// `changes` changes nothing (nothing touched). As Django's `QuerySet.update()`: no
    /// `auto_now`, no defaults, and a sliced query refused with Django's message. Required: there
    /// is no default, because [`Store::update`] (Django's `save(update_fields=...)`) sets
    /// `auto_now` and so cannot stand in for it. A SQL store writes one `UPDATE`.
    fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend;

    /// `queryset.delete()`: deletes every row of the query (a sliced one refused) as
    /// `Model.delete()` does each, following `on_delete`; what was deleted, in all and per model
    /// ([`Deleted`]). The default goes row by row through [`Store::list`] and [`Store::delete`],
    /// so a `RESTRICT` between two rows of the query is not lifted as in Django's one collector;
    /// both stores of this crate override it with one collector (the SQL store in one
    /// transaction).
    fn delete_where<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<Deleted, StoreError>> + MaybeSend {
        async move {
            unsliced(&query, DELETE_SLICED)?;
            let rows = self.list(query).await?;
            let mut counts = Vec::new();
            for row in rows {
                counts.extend(self.delete::<M>(row.pk()).await?.by_model);
            }
            Ok(Deleted::from_counts(counts))
        }
    }

    /// Runs `unit` as one atomic unit of work: its writes are kept when it succeeds and undone
    /// when it fails (or its future is dropped), so a write checked after it is made (a server's
    /// policy) can be refused without leaving anything behind. `SeaOrmStore` (feature `seaorm`)
    /// runs it in a transaction; [`crate::MemoryStore`] journals its writes and undoes them,
    /// leaving a write made meanwhile outside the unit alone. A unit nested in a unit (called on
    /// the store the outer unit is given) is a savepoint on both: its failure undoes its own writes
    /// and the outer unit goes on. The default refuses: a store of 0.4 builds unchanged, and a
    /// server that needs the unit says so.
    fn atomic<U: AtomicUnit>(
        &self,
        unit: U,
    ) -> impl Future<Output = Result<U::Output, StoreError>> + MaybeSend {
        async move {
            drop(unit);
            Err(StoreError::Refused(
                "this store has no atomic unit of work (Store::atomic)".to_owned(),
            ))
        }
    }
}

/// A unit of work for [`Store::atomic`]: it runs on the store it is given (inside the unit: a
/// transaction's store for a SQL store), typed calls only, and its `Err` undoes its writes. Being
/// a trait rather than a closure keeps its future nameable as `MaybeSend`.
pub trait AtomicUnit: MaybeSend {
    /// What the unit gives.
    type Output: MaybeSend;

    /// The work, on `store`.
    fn run<S: Store>(
        self,
        store: &S,
    ) -> impl Future<Output = Result<Self::Output, StoreError>> + MaybeSend;
}

/// A JSON value that does not read as the model (or a member) says: as a
/// [`StoreError::Backend`] naming `context` and the kind of value found, never the value itself
/// (serde writes `invalid type: string "<the value>"`; a type's own message may echo its input).
pub(crate) fn json_error(context: &str, error: &serde_json::Error) -> StoreError {
    StoreError::Backend(format!("{context}: {}", json_text(error)))
}

/// What a serde error says, without the value it found: the kind of value, or the field missing,
/// unknown or repeated.
pub(crate) fn json_text(error: &serde_json::Error) -> String {
    let text = error.to_string();
    let text = match text.rfind(" at line ") {
        Some(at) => &text[..at],
        None => &text,
    };
    if let Some(rest) = text
        .strip_prefix("invalid type: ")
        .map(|r| ("invalid type", r))
        .or_else(|| {
            text.strip_prefix("invalid value: ")
                .map(|r| ("invalid value", r))
        })
    {
        let (head, rest) = rest;
        let (found, expected) = rest
            .rsplit_once(", expected ")
            .unwrap_or((rest, "another value"));
        let kind = found.split(['"', '`']).next().unwrap_or(found).trim();
        format!("{head}: {kind}, expected {expected}")
    } else if text.starts_with("missing field ")
        || text.starts_with("unknown field ")
        || text.starts_with("duplicate field ")
    {
        text.to_owned()
    } else {
        "a value does not read as its type (the value is left out)".to_owned()
    }
}

/// Whether `changes` changes nothing (its JSON form is empty); a change of the key is refused by
/// the store that writes it.
pub(crate) fn no_changes<C: serde::Serialize>(changes: &C) -> Result<bool, StoreError> {
    // a change of a secret field is a change
    match crate::secret::with_secrets(|| serde_json::to_value(changes)) {
        Ok(Value::Object(map)) => Ok(map.is_empty()),
        Ok(_) => Ok(false),
        Err(e) => Err(json_error("Changes", &e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: Value, read: impl Fn(Value) -> Result<(), serde_json::Error>) -> String {
        json_error("library.Book", &read(value).unwrap_err()).to_string()
    }

    #[test]
    fn a_json_error_names_the_kind_never_the_value() {
        let as_int = |v| serde_json::from_value::<i64>(v).map(drop);
        let found = text(serde_json::json!("s3cr3t"), as_int);
        assert_eq!(found, "library.Book: invalid type: string, expected i64");
        let found = text(serde_json::json!(-5), |v| {
            serde_json::from_value::<u8>(v).map(drop)
        });
        assert!(
            found.starts_with("library.Book: invalid value: integer, expected")
                && !found.contains("-5"),
            "{found}"
        );
        #[derive(Debug, serde::Deserialize)]
        #[allow(dead_code)]
        struct Row {
            title: String,
        }
        let read_row = |v| serde_json::from_value::<Row>(v).map(drop);
        assert_eq!(
            text(serde_json::json!({}), read_row),
            "library.Book: missing field `title`"
        );
        // a message of a type's own (which may echo its input) is not passed on
        let as_date = |v| serde_json::from_value::<crate::types::Uuid>(v).map(drop);
        let found = text(serde_json::json!("s3cr3t-uuid"), as_date);
        assert!(!found.contains("s3cr3t"), "{found}");
    }
}
