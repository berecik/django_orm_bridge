use std::fmt;

use crate::model::{BridgeModel, Expression, Field};
use crate::query::{Order, OrderBy, Q, Query, QueryError};
use crate::store::{Deleted, Store, StoreError};

/// A lazy query on the rows of `M` in the store `S`.
///
/// Django's `QuerySet` over a [`Store`]: `Model::objects(&store).filter(…).order_by(…)`. The lazy
/// methods build a [`Query`] and chain as Django's do; what Django refuses (filtering a sliced
/// queryset, say) is kept in the queryset and returned by the call that evaluates it. The
/// evaluating methods are `async` and ask the store.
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

    /// `all()`: the same queryset.
    pub fn all(self) -> Self {
        self
    }

    /// `filter(q)`: also meeting `q`.
    pub fn filter<D>(self, q: Q<M, D>) -> Self {
        self.then(|query| query.filter(q))
    }

    /// `exclude(q)`: also not meeting `q`.
    pub fn exclude<D>(self, q: Q<M, D>) -> Self {
        self.then(|query| query.exclude(q))
    }

    /// `order_by(keys)`: replaces the ordering.
    pub fn order_by(self, keys: impl IntoIterator<Item = OrderBy<M>>) -> Self {
        let keys: Vec<OrderBy<M>> = keys.into_iter().collect();
        self.then(|query| query.order_by(keys))
    }

    /// `reverse()`: flips whatever ordering applies.
    pub fn reverse(self) -> Self {
        self.then(Query::reverse)
    }

    /// `distinct()`.
    pub fn distinct(self) -> Self {
        self.then(Query::distinct)
    }

    /// `[start:stop]`.
    pub fn slice(self, start: u64, stop: Option<u64>) -> Self {
        self.then(|query| Ok(query.slice(start, stop)))
    }

    /// `none()`: an empty queryset.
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

    /// `count()`. Across a multi-valued relation it counts each row once: Django's
    /// `distinct().count()`.
    pub async fn count(self) -> Result<u64, StoreError> {
        let (store, query) = self.unordered().ready()?;
        store.count(query).await
    }

    /// `exists()`.
    pub async fn exists(self) -> Result<bool, StoreError> {
        Ok(!self
            .unordered()
            .slice(0, Some(1))
            .to_vec()
            .await?
            .is_empty())
    }

    /// Without its ordering when it is not sliced, as Django's `get()`, `count()` and `exists()`
    /// ask: a `Meta.ordering` that is not carried does not stop them.
    fn unordered(self) -> Self {
        match &self.query {
            Ok(q) if !q.raw().is_sliced() && !q.raw().empty => {
                self.then(|q| Ok(Query::from_raw(q.into_raw().order_by(Vec::new())?)))
            }
            _ => self,
        }
    }

    /// `get(q)`: the one row of the queryset that meets `q`. `DoesNotExist` when there is none,
    /// `MultipleObjectsReturned` when there are more (the store is asked for two rows at most).
    pub async fn get<D>(self, q: Q<M, D>) -> Result<M, StoreError> {
        self.filter(q).one().await
    }

    /// `get()` without conditions: the queryset's only row.
    pub async fn one(self) -> Result<M, StoreError> {
        let mut rows = self.unordered().slice(0, Some(2)).to_vec().await?;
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
                // the rows are this process's: a secret field's values too
                let mut json = crate::secret::with_secrets(|| serde_json::to_value(row))
                    .map_err(|e| crate::store::json_error(M::LABEL, &e))?;
                serde_json::from_value(json[field.name].take()).map_err(|e| {
                    crate::store::json_error(&format!("{}.{}", M::LABEL, field.name), &e)
                })
            })
            .collect()
    }

    /// The values of the `@expression` member `member` on the queryset's rows, in its order, typed
    /// as the handle says (`shop::expressions::PRODUCT_COUNT` gives `Vec<(Pk, i64)>`): the rows
    /// first, then the store's [`Store::expression_values`].
    pub async fn expression_values<T: serde::de::DeserializeOwned>(
        self,
        member: Expression<M, T>,
    ) -> Result<Vec<(M::Pk, T)>, StoreError> {
        let store = self.store;
        let pks = self.to_vec().await?.iter().map(BridgeModel::pk).collect();
        member.values(store, pks).await
    }

    /// `create(**new)`: inserts a row.
    pub async fn create(self, new: M::New) -> Result<M, StoreError> {
        self.store.insert::<M>(new).await
    }

    /// `update(**changes)`: changes every row of the queryset; how many rows matched. Refused on
    /// a sliced queryset, as Django refuses it. One statement in a SQL store
    /// ([`Store::update_where`]).
    pub async fn update(self, changes: M::Changes) -> Result<u64, StoreError> {
        let (store, query) = self.ready()?;
        store.update_where(query, changes).await
    }

    /// `delete()`: deletes every row of the queryset, as `Model.delete()` does each; what was
    /// deleted, in all and per model (cascades included), as Django's `(total, {label: n})`. Refused on a sliced queryset, as Django refuses
    /// it. In one transaction in a SQL store ([`Store::delete_where`]).
    pub async fn delete(self) -> Result<Deleted, StoreError> {
        let (store, query) = self.ready()?;
        store.delete_where(query).await
    }
}

impl<M: BridgeModel, T: serde::de::DeserializeOwned> Expression<M, T> {
    /// The member's values for the rows `pks` (those that exist), in the order of `pks`, typed:
    /// [`Store::expression_values`], whose JSON values are read as `T`. A value that does not read
    /// as `T` (a NULL for a member not annotated `| None`) is a [`StoreError::Backend`] naming the
    /// member, never the value.
    pub async fn values<S: Store>(
        &self,
        store: &S,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, T)>, StoreError> {
        let key = |pk: &M::Pk| serde_json::to_value(pk).map(|v| v.to_string());
        let order: Result<Vec<String>, _> = pks.iter().map(key).collect();
        let order = order
            .map_err(|_| StoreError::Backend(format!("{}: a key has no JSON form", M::LABEL)))?;
        let mut found = std::collections::HashMap::new();
        for (pk, value) in store.expression_values::<M>(self.name, pks).await? {
            let typed: T = serde_json::from_value(value).map_err(|_| {
                StoreError::Backend(format!(
                    "{}.{}: a value does not read as the member's Rust type",
                    M::LABEL,
                    self.name
                ))
            })?;
            let k = key(&pk).map_err(|_| {
                StoreError::Backend(format!("{}: a key has no JSON form", M::LABEL))
            })?;
            found.insert(k, (pk, typed));
        }
        Ok(order.iter().filter_map(|k| found.remove(k)).collect())
    }
}
