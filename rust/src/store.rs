//! Where the rows of the models are: the [`Store`] a [`crate::QuerySet`] runs on. The same model
//! code runs on any store: SQL through SeaORM in the service, rows held in memory
//! ([`crate::MemoryStore`]), a remote service. A store implements the semantics documented in
//! [`crate::query`'s contract](crate::Query).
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

/// Why a store did not answer.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// Django's `Model.DoesNotExist`.
    #[error("{model} matching query does not exist.")]
    DoesNotExist { model: String },
    /// Django's `MultipleObjectsReturned`; `get` asks for two rows, so it knows "two or more".
    #[error("get() returned more than one {model} -- it returned at least {at_least}!")]
    MultipleObjectsReturned { model: String, at_least: u64 },
    /// The store's own failure (the database, the network).
    #[error("{0}")]
    Backend(String),
    /// A unique constraint (the primary key included) refused the write: a row with the same
    /// value is there already. A conflict, not a failure: the write may be retried as an update.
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
    /// An `@expression` member's value that the store does not hold for a row (the in-memory
    /// store has only the values loaded into it).
    #[error("{model}.{member} of the row {pk} is not cached")]
    NotCached {
        model: String,
        member: String,
        pk: String,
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

    /// Changes fields of the row `pk`; the row as stored. `DoesNotExist` when there is none.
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

    /// Deletes the row `pk` as Django's `Model.delete()` does (its `on_delete` rules); the number
    /// of rows deleted in all, 0 when there is no row `pk`.
    fn delete<M: BridgeModel>(
        &self,
        pk: M::Pk,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend;

    /// The values of the `@expression` member `name` for the rows `pks` (those that exist), as JSON.
    fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> impl Future<Output = Result<Vec<(M::Pk, Value)>, StoreError>> + MaybeSend;

    /// `queryset.update(changes)`: changes every row of the query (not sliced); how many rows
    /// matched. The default goes row by row through [`Store::list`] and [`Store::update`] (not
    /// one statement, nor one transaction); a SQL store writes one `UPDATE`.
    fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend {
        async move {
            let rows = self.list(query).await?;
            for row in &rows {
                self.update::<M>(row.pk(), changes.clone()).await?;
            }
            Ok(rows.len() as u64)
        }
    }

    /// `queryset.delete()`: deletes every row of the query (not sliced) as `Model.delete()` does
    /// each, following `on_delete`; how many rows were deleted in all. The default goes row by row
    /// through [`Store::list`] and [`Store::delete`]; a SQL store collects the rows and deletes
    /// them in one transaction.
    fn delete_where<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> impl Future<Output = Result<u64, StoreError>> + MaybeSend {
        async move {
            let rows = self.list(query).await?;
            let mut deleted = 0;
            for row in rows {
                deleted += self.delete::<M>(row.pk()).await?;
            }
            Ok(deleted)
        }
    }
}
