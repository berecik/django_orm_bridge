//! Django's `QuerySet` over a [`Store`]: `Model::objects(&store).filter(…).order_by(…)`. The lazy
//! methods build a [`Query`] and chain as Django's do; what Django refuses (filtering a sliced
//! queryset, say) is kept in the queryset and returned by the call that evaluates it. The
//! evaluating methods are `async` and ask the store.

use std::fmt;

use crate::model::{BridgeModel, Field};
use crate::query::{Order, OrderBy, Q, Query, QueryError};
use crate::store::{Store, StoreError};

/// A lazy query on the rows of `M` in the store `S`.
pub struct QuerySet<'s, M, S> {
    store: &'s S,
    query: Result<Query<M>, StoreError>,
}

impl<M, S> Clone for QuerySet<'_, M, S> {
    fn clone(&self) -> Self {
        QuerySet {
            store: self.store,
            query: self.query.clone(),
        }
    }
}

impl<M, S> fmt::Debug for QuerySet<'_, M, S> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("QuerySet").field(&self.query).finish()
    }
}

impl<'s, M: BridgeModel, S: Store> QuerySet<'s, M, S> {
    /// `Model.objects.all()` in `store`.
    pub fn new(store: &'s S) -> Self {
        QuerySet {
            store,
            query: Ok(Query::all()),
        }
    }

    /// The queryset of a query, built or read elsewhere.
    pub fn from_query(store: &'s S, query: Query<M>) -> Self {
        QuerySet {
            store,
            query: Ok(query),
        }
    }

    /// A queryset that fails with `error` when it is evaluated (a relation a store cannot follow).
    pub fn failed(store: &'s S, error: StoreError) -> Self {
        QuerySet {
            store,
            query: Err(error),
        }
    }

    /// The query, or the error a lazy method kept.
    pub fn query(&self) -> Result<&Query<M>, &StoreError> {
        self.query.as_ref()
    }

    fn then(self, step: impl FnOnce(Query<M>) -> Result<Query<M>, QueryError>) -> Self {
        QuerySet {
            store: self.store,
            query: self.query.and_then(|q| step(q).map_err(StoreError::from)),
        }
    }

    pub fn all(self) -> Self {
        self
    }

    pub fn filter<D>(self, q: Q<M, D>) -> Self {
        self.then(|query| query.filter(q))
    }

    pub fn exclude<D>(self, q: Q<M, D>) -> Self {
        self.then(|query| query.exclude(q))
    }

    pub fn order_by(self, keys: impl IntoIterator<Item = OrderBy<M>>) -> Self {
        let keys: Vec<OrderBy<M>> = keys.into_iter().collect();
        self.then(|query| query.order_by(keys))
    }

    pub fn reverse(self) -> Self {
        self.then(Query::reverse)
    }

    pub fn distinct(self) -> Self {
        self.then(Query::distinct)
    }

    /// `[start:stop]`.
    pub fn slice(self, start: u64, stop: Option<u64>) -> Self {
        self.then(|query| Ok(query.slice(start, stop)))
    }

    pub fn none(self) -> Self {
        self.then(|query| Ok(query.none()))
    }

    fn ready(self) -> Result<(&'s S, Query<M>), StoreError> {
        let store = self.store;
        self.query.map(|query| (store, query))
    }

    /// The rows (Django's `list(queryset)`).
    pub async fn to_vec(self) -> Result<Vec<M>, StoreError> {
        let (store, query) = self.ready()?;
        store.list(query).await
    }

    /// `count()`.
    pub async fn count(self) -> Result<u64, StoreError> {
        let (store, query) = self.ready()?;
        store.count(query).await
    }

    /// `exists()`.
    pub async fn exists(self) -> Result<bool, StoreError> {
        Ok(!self.slice(0, Some(1)).to_vec().await?.is_empty())
    }

    /// `get(q)`: the one row of the queryset that meets `q`. `DoesNotExist` when there is none,
    /// `MultipleObjectsReturned` when there are more (the store is asked for two rows at most).
    pub async fn get<D>(self, q: Q<M, D>) -> Result<M, StoreError> {
        self.filter(q).one().await
    }

    /// `get()` without conditions: the queryset's only row.
    pub async fn one(self) -> Result<M, StoreError> {
        let mut rows = self.slice(0, Some(2)).to_vec().await?;
        match rows.len() {
            0 => Err(StoreError::DoesNotExist {
                model: M::LABEL.to_owned(),
            }),
            1 => Ok(rows.remove(0)),
            n => Err(StoreError::MultipleObjectsReturned {
                model: M::LABEL.to_owned(),
                at_least: n as u64,
            }),
        }
    }

    fn by_pk(desc: bool) -> Vec<Order> {
        vec![Order::Field {
            name: M::PK.to_owned(),
            desc,
        }]
    }

    /// `first()`: in the queryset's order, or by key when it has none (as Django).
    pub async fn first(self) -> Result<Option<M>, StoreError> {
        let ordered = matches!(&self.query, Ok(q) if q.is_ordered());
        let first = if ordered {
            self
        } else {
            self.then(|q| Ok(Query::from_raw(q.into_raw().order_by(Self::by_pk(false))?)))
        };
        Ok(first.slice(0, Some(1)).to_vec().await?.into_iter().next())
    }

    /// `last()`: the queryset reversed when it is ordered, else by key descending (as Django).
    pub async fn last(self) -> Result<Option<M>, StoreError> {
        let ordered = matches!(&self.query, Ok(q) if q.is_ordered());
        let last = if ordered {
            self.reverse()
        } else {
            self.then(|q| Ok(Query::from_raw(q.into_raw().order_by(Self::by_pk(true))?)))
        };
        Ok(last.slice(0, Some(1)).to_vec().await?.into_iter().next())
    }

    /// `values_list(field, flat=True)`: the field's value of each row, in order.
    pub async fn values_list<T: serde::de::DeserializeOwned>(
        self,
        field: Field<M, T>,
    ) -> Result<Vec<T>, StoreError> {
        let rows = self.to_vec().await?;
        rows.iter()
            .map(|row| {
                let mut json =
                    serde_json::to_value(row).map_err(|e| StoreError::Backend(e.to_string()))?;
                serde_json::from_value(json[field.name].take())
                    .map_err(|e| StoreError::Backend(e.to_string()))
            })
            .collect()
    }

    /// `create(**new)`: inserts a row.
    pub async fn create(self, new: M::New) -> Result<M, StoreError> {
        self.store.insert::<M>(new).await
    }

    /// `update(**changes)`: changes every row of the queryset; how many. Row by row through the
    /// store (not one statement, nor one transaction).
    pub async fn update(self, changes: M::Changes) -> Result<u64, StoreError> {
        let store = self.store;
        let rows = self.to_vec().await?;
        for row in &rows {
            store.update::<M>(row.pk(), changes.clone()).await?;
        }
        Ok(rows.len() as u64)
    }

    /// `delete()`: deletes every row of the queryset, as `Model.delete()` does each; how many rows
    /// were deleted in all (cascades included).
    pub async fn delete(self) -> Result<u64, StoreError> {
        let store = self.store;
        let rows = self.to_vec().await?;
        let mut deleted = 0;
        for row in rows {
            deleted += store.delete::<M>(row.pk()).await?;
        }
        Ok(deleted)
    }
}
