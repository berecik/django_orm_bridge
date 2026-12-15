//! What generated code needs to write and delete rows as Django does: the values of Django's
//! callable defaults and `auto_now` fields, and the bookkeeping of a delete that follows `on_delete`
//! the way Django's `Collector` does: collect first, write after.

use std::collections::HashSet;
use std::future::Future;
use std::pin::Pin;

use sea_orm::prelude::{Date, DateTimeWithTimeZone, Time, Uuid};
use sea_orm::sea_query::{ArrayType, Expr, SimpleExpr, Value};
use sea_orm::{ColumnTrait, DatabaseTransaction, DbErr};

use crate::BridgeError;

/// `django.utils.timezone.now()` with `USE_TZ = True`: the current moment, in UTC.
pub fn now() -> DateTimeWithTimeZone {
    chrono::Utc::now().fixed_offset()
}

/// What a `DateField(auto_now…)` stores: Django takes `datetime.date.today()`, the date in the
/// process's time zone, which Django sets to `TIME_ZONE`; this takes it in this process's (`TZ`).
pub fn today() -> Date {
    chrono::Local::now().date_naive()
}

/// What a `TimeField(auto_now…)` stores: the time of day in the process's time zone, as `today`.
pub fn time_now() -> Time {
    chrono::Local::now().time()
}

/// `uuid.uuid4()`.
pub fn uuid4() -> Uuid {
    Uuid::new_v4()
}

/// The future of a generated `collect`, which calls the `collect` of other models.
pub type CollectFuture<'a> = Pin<Box<dyn Future<Output = Result<(), BridgeError>> + Send + 'a>>;

/// The future of one write a delete performs: the number of rows it deleted.
pub type WriteFuture<'a> = Pin<Box<dyn Future<Output = Result<u64, DbErr>> + Send + 'a>>;

type Write = Box<dyn for<'a> FnOnce(&'a DatabaseTransaction) -> WriteFuture<'a> + Send>;

/// One delete across models, as Django's `Collector`: generated `collect` functions read which
/// rows the delete reaches and record the writes; nothing is written until `finish`.
///
/// It holds the rows already visited, so a cycle of `CASCADE` relations ends; the rows that
/// `RESTRICT` the delete, allowed only when the same delete removes them too (as Django allows
/// them); the `SET_NULL` / `SET_DEFAULT` updates; and the deletes, in the order collected.
#[derive(Default)]
pub struct Deletion {
    seen: HashSet<(&'static str, String)>,
    restricted: Vec<Restricted>,
    updates: Vec<Write>,
    deletes: Vec<(&'static str, Write)>,
}

struct Restricted {
    model: &'static str,
    by: &'static str,
    from: &'static str,
    key: String,
}

impl Deletion {
    /// Whether the row of `model` (an `app.Model` label) with primary key `key` is new to this
    /// delete; it is marked visited.
    pub fn visit(&mut self, model: &'static str, key: String) -> bool {
        self.seen.insert((model, key))
    }

    /// Rows of `from` whose relation `by` restricts deleting rows of `model`.
    pub fn restrict(
        &mut self,
        model: &'static str,
        by: &'static str,
        from: &'static str,
        keys: impl IntoIterator<Item = String>,
    ) {
        self.restricted
            .extend(keys.into_iter().map(|key| Restricted {
                model,
                by,
                from,
                key,
            }));
    }

    /// An update to run before the deletes (`SET_NULL`, `SET_DEFAULT`).
    pub fn update<F>(&mut self, write: F)
    where
        F: for<'a> FnOnce(&'a DatabaseTransaction) -> WriteFuture<'a> + Send + 'static,
    {
        self.updates.push(Box::new(write));
    }

    /// A delete of collected rows; the deletes run in the order recorded. A generated `collect`
    /// records the deletes of the rows that point to a row before the delete of that row, so
    /// children go before their parents, as an immediate foreign key needs.
    pub fn delete<F>(&mut self, write: F)
    where
        F: for<'a> FnOnce(&'a DatabaseTransaction) -> WriteFuture<'a> + Send + 'static,
    {
        self.deletes.push(("", Box::new(write)));
    }

    /// The same, of rows of the model `model` (an `app.Model` label), counted for it in
    /// [`Deletion::finish_counted`].
    pub fn delete_of<F>(&mut self, model: &'static str, write: F)
    where
        F: for<'a> FnOnce(&'a DatabaseTransaction) -> WriteFuture<'a> + Send + 'static,
    {
        self.deletes.push((model, Box::new(write)));
    }

    /// Refused when a restricting row is not deleted as well; otherwise the updates, then the
    /// deletes. The number of rows deleted.
    pub async fn finish(self, db: &DatabaseTransaction) -> Result<u64, BridgeError> {
        Ok(self.finish_counted(db).await?.total)
    }

    /// [`Deletion::finish`], with the rows deleted per model, as Django's `delete()` returns them.
    pub async fn finish_counted(
        self,
        db: &DatabaseTransaction,
    ) -> Result<crate::Deleted, BridgeError> {
        if let Some(r) = self
            .restricted
            .iter()
            .find(|r| !self.seen.contains(&(r.from, r.key.clone())))
        {
            return Err(BridgeError::Protected {
                model: r.model,
                by: r.by,
            });
        }
        for update in self.updates {
            update(db).await?;
        }
        let mut counts = Vec::new();
        for (model, delete) in self.deletes {
            counts.push((model.to_owned(), delete(db).await?));
        }
        Ok(crate::Deleted::from_counts(counts))
    }
}

/// `column = ANY(CAST($1 AS <sql_type>[]))`: one array parameter whatever the number of values
/// (PostgreSQL takes at most 65 535 parameters in a statement), each value bound as its text.
/// `sql_type` is the column's database type, from generated code.
pub fn any_of<C, T>(column: C, values: impl IntoIterator<Item = T>, sql_type: &str) -> SimpleExpr
where
    C: ColumnTrait,
    T: ToString,
{
    let texts: Vec<Value> = values
        .into_iter()
        .map(|v| Value::from(v.to_string()))
        .collect();
    Expr::cust_with_exprs(
        format!("$1 = ANY(CAST($2 AS {sql_type}[]))"),
        [
            Expr::col((column.entity_name(), column)).into(),
            Expr::val(Value::Array(ArrayType::String, Some(Box::new(texts)))).into(),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_is_visited_once() {
        let mut deletion = Deletion::default();
        assert!(deletion.visit("shop.Category", "a".into()));
        assert!(!deletion.visit("shop.Category", "a".into()));
        assert!(deletion.visit("shop.Shop", "a".into()));
    }

    #[test]
    fn now_is_utc_and_uuid4_is_random() {
        let (a, b) = (now(), now());
        assert!(a <= b);
        assert_eq!(a.offset().local_minus_utc(), 0);
        assert_ne!(uuid4(), uuid4());
        assert_eq!(uuid4().get_version_num(), 4);
    }
}
