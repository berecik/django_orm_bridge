use std::future::Future;
use std::pin::Pin;

use sea_orm::sea_query::{
    Alias, ArrayType, Expr, ExprTrait, Func, NullOrdering, Order as SqlOrder, Query as SqlQuery,
    SelectStatement, SimpleExpr, Value as SeaValue,
};
use sea_orm::{
    ActiveModelBehavior, ActiveModelTrait, ConnectionTrait, DatabaseConnection,
    DatabaseTransaction, DbErr, EntityTrait, FromQueryResult, IntoActiveModel, QueryFilter,
    QueryResult, QueryTrait, SqlErr, Statement, TransactionTrait,
};

use crate::BridgeError;
use crate::model::{BridgeModel, ExpressionMeta, FieldKind, FieldMeta, RelationKind, RelationMeta};
use crate::query::{Cond, Op, Order, Query, Value, date_of, datetime_of, time_of};
use crate::store::{
    DELETE_SLICED, Deleted, Store, StoreError, UPDATE_SLICED, key_change, no_changes, unsliced,
};

/// What [`SeaOrmStore`] needs of a generated model with the `seaorm` feature: its entity and
/// active model, the conversions of `New` and `Changes`, Django's write-time values, the SQL of
/// its `@expression` members and its delete. The generator writes `impl SeaOrmModel for Model` in
/// every model's file; [`BridgeModel::SEA_ORM`] makes it reachable from code that knows only
/// `M: BridgeModel`.
pub trait SeaOrmModel: BridgeModel + FromQueryResult + IntoActiveModel<Self::ActiveModel> {
    /// The SeaORM entity of the model.
    type Entity: EntityTrait<Model = Self>;
    /// The SeaORM active model of the model.
    type ActiveModel: ActiveModelTrait<Entity = Self::Entity> + ActiveModelBehavior + Send + Sync;

    /// The row to insert: the fields `New` gives `Set`, the others `NotSet`.
    fn active_new(new: Self::New) -> Self::ActiveModel;

    /// The fields `Changes` changes `Set`, every other one `NotSet`.
    fn active_changes(changes: Self::Changes) -> Self::ActiveModel;

    /// Django's write-time values: the generated `apply_write_defaults` (defaults on insert,
    /// `auto_now_add` on insert, `auto_now` always).
    fn write_defaults(model: &mut Self::ActiveModel, insert: bool);

    /// The SQL of the `@expression` member `name` (the generated `<name>_expr()`).
    fn expression(name: &str) -> Option<SimpleExpr>;

    /// Deletes the rows `pks` as Django's `Model.delete()` does, following `on_delete` (the
    /// generated `delete_cascade_many`); what was deleted, in all and per model.
    fn delete_cascade(
        db: &DatabaseTransaction,
        pks: Vec<Self::Pk>,
    ) -> impl Future<Output = Result<Deleted, BridgeError>> + Send;
}

type Fut<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A write of the SeaORM side, in a transaction.
type Write<A, T> = for<'a> fn(&'a DatabaseTransaction, A) -> Fut<'a, T>;
type Update<M, T> = for<'a> fn(
    &'a DatabaseTransaction,
    <M as BridgeModel>::Changes,
    SimpleExpr,
) -> Fut<'a, Result<T, DbErr>>;

/// The SeaORM side of a model, reachable from `M: BridgeModel` ([`BridgeModel::SEA_ORM`]): the
/// functions of its [`SeaOrmModel`] impl, built by [`SeaOrmOps::of`].
pub struct SeaOrmOps<M: BridgeModel> {
    select: fn() -> SelectStatement,
    from_row: fn(&QueryResult) -> Result<M, DbErr>,
    expression: fn(&str) -> Option<SimpleExpr>,
    insert: Write<M::New, Result<M, DbErr>>,
    save: Write<M, Result<M, DbErr>>,
    update_rows: Update<M, Option<Vec<M>>>,
    update_count: Update<M, Option<u64>>,
    delete: Write<Vec<M::Pk>, Result<Deleted, BridgeError>>,
}

impl<M: BridgeModel> Clone for SeaOrmOps<M> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<M: BridgeModel> Copy for SeaOrmOps<M> {}

impl<M: SeaOrmModel> SeaOrmOps<M> {
    /// The functions of `M`'s [`SeaOrmModel`] impl.
    pub const fn of() -> SeaOrmOps<M> {
        SeaOrmOps {
            select: select_of::<M>,
            from_row: from_row_of::<M>,
            expression: M::expression,
            insert: insert_of::<M>,
            save: save_of::<M>,
            update_rows: update_rows_of::<M>,
            update_count: update_count_of::<M>,
            delete: delete_of::<M>,
        }
    }
}

fn select_of<M: SeaOrmModel>() -> SelectStatement {
    M::Entity::find().into_query()
}

fn from_row_of<M: SeaOrmModel>(row: &QueryResult) -> Result<M, DbErr> {
    M::from_query_result(row, "")
}

fn insert_of<M: SeaOrmModel>(db: &DatabaseTransaction, new: M::New) -> Fut<'_, Result<M, DbErr>> {
    Box::pin(async move {
        let mut active = M::active_new(new);
        M::write_defaults(&mut active, true);
        active.insert(db).await
    })
}

/// Django's `save()`: an `UPDATE` of every field but a secret not read (`None`: its stored value
/// stays, [`crate::secret`]), an `INSERT` of every field when it matched no row (a new row with
/// a secret not read is refused before, by `SeaOrmStore::save`).
fn save_of<M: SeaOrmModel>(db: &DatabaseTransaction, row: M) -> Fut<'_, Result<M, DbErr>> {
    Box::pin(async move {
        // a secret not read keeps its stored value: its column is not written
        let withheld: Vec<&str> = crate::secret::withheld(&row)
            .map_err(|e| DbErr::Custom(e.to_string()))?
            .iter()
            .filter_map(|name| M::FIELDS.iter().find(|f| f.name == *name).map(|f| f.column))
            .collect();
        let mut active = row.into_active_model().reset_all();
        let inserted = active.clone();
        if !withheld.is_empty() {
            use sea_orm::{IdenStatic, Iterable};
            for column in <<M::Entity as EntityTrait>::Column as Iterable>::iter() {
                if withheld.contains(&column.as_str()) {
                    active.not_set(column);
                }
            }
        }
        M::write_defaults(&mut active, false);
        match active.update(db).await {
            Err(DbErr::RecordNotUpdated) => {
                let mut active = inserted;
                M::write_defaults(&mut active, true);
                active.insert(db).await
            }
            done => done,
        }
    })
}

/// The `UPDATE` of `changes` on the rows meeting `cond`; with `auto_now` (Django's
/// `save(update_fields=...)`) or without (its `QuerySet.update()`); None when `changes` changes
/// nothing.
fn changes_update<M: SeaOrmModel>(
    changes: M::Changes,
    cond: SimpleExpr,
    auto_now: bool,
) -> Option<sea_orm::UpdateMany<M::Entity>> {
    let mut active = M::active_changes(changes);
    if !active.is_changed() {
        return None;
    }
    if auto_now {
        M::write_defaults(&mut active, false);
    }
    Some(M::Entity::update_many().set(active).filter(cond))
}

fn update_rows_of<M: SeaOrmModel>(
    db: &DatabaseTransaction,
    changes: M::Changes,
    cond: SimpleExpr,
) -> Fut<'_, Result<Option<Vec<M>>, DbErr>> {
    Box::pin(async move {
        match changes_update::<M>(changes, cond, true) {
            Some(update) => update.exec_with_returning(db).await.map(Some),
            None => Ok(None),
        }
    })
}

fn update_count_of<M: SeaOrmModel>(
    db: &DatabaseTransaction,
    changes: M::Changes,
    cond: SimpleExpr,
) -> Fut<'_, Result<Option<u64>, DbErr>> {
    Box::pin(async move {
        match changes_update::<M>(changes, cond, false) {
            Some(update) => Ok(Some(update.exec(db).await?.rows_affected)),
            None => Ok(None),
        }
    })
}

fn delete_of<M: SeaOrmModel>(
    db: &DatabaseTransaction,
    pks: Vec<M::Pk>,
) -> Fut<'_, Result<Deleted, BridgeError>> {
    Box::pin(M::delete_cascade(db, pks))
}

/// A [`Store`] on a database Django migrated, through SeaORM: a [`DatabaseConnection`] or, for
/// writes that must be atomic, a [`DatabaseTransaction`] (see the module documentation).
///
/// It wraps the connection: a bare connection is no store, so `model.delete(&db)` on a SeaORM
/// connection does not compile (the model's inherent `delete` takes a store), rather than
/// silently deleting with the store's semantics; SeaORM's own is `ModelTrait::delete(model, &db)`.
///
/// ```compile_fail
/// fn store<S: django_orm_bridge::Store>(_: &S) {}
/// fn bare(db: &sea_orm::DatabaseConnection) {
///     store(db);
/// }
/// ```
///
/// ```
/// fn store<S: django_orm_bridge::Store>(_: &S) {}
/// fn wrapped(db: sea_orm::DatabaseConnection) {
///     store(&django_orm_bridge::SeaOrmStore::new(db));
/// }
/// ```
///
/// [`SeaOrmStore`]: the [`Store`] of a PostgreSQL database that Django migrated, through SeaORM.
/// A query becomes one `SELECT` on the model's entity, its condition and ordering written as
/// SQL with every value a bound parameter; field, relation and member names are looked up in the
/// generated metadata only (a name it does not have is an error from [`Query::check`] /
/// [`crate::RawQuery::validate`], never SQL). Writes go through the generated write functions,
/// so Django's defaults and `auto_now` hold, and deletes through the generated `delete_cascade`,
/// so `on_delete` holds. The store never creates or alters a table: Django owns the schema.
///
/// # The SQL of the query contract
///
/// - A lookup is `"table"."column" <op> $n`; a value is bound in the type of the field's kind
///   (a decimal as text cast to `numeric`, digits kept; an address cast to `inet`; a datetime as a
///   `timestamptz`, so it compares as an instant; a JSON value as `jsonb`, whose `=` compares
///   numbers numerically).
/// - Negation of a field lookup is two-valued, as Django compiles `exclude`: under an odd number
///   of `Not`s a lookup on a nullable column is `(<lookup> AND "column" IS NOT NULL)`, so `NOT`
///   keeps the rows whose value is NULL. A lookup on an `@expression` member stays three-valued
///   (SQL's own logic), as Django leaves annotations.
/// - An `in` list is ONE array parameter, its values as text cast to the kind's type
///   (`col = ANY(CAST($1 AS bigint[]))`), so a list of any length fits PostgreSQL's 65 535
///   parameters; the generated deletes bind their keys the same way. `and`/`or`/`not` are written
///   flat (`($1) OR ($2) ...`), so building and rendering recurse only as deep as the conditions
///   nest.
/// - `in []` is `FALSE`; `contains`/`startswith`/`endswith` are `LIKE $n ESCAPE '\'` with `\`,
///   `%` and `_` escaped; the case-insensitive lookups are Django's on PostgreSQL:
///   `UPPER(column) LIKE UPPER($n) ESCAPE '\'` and `UPPER(column) = UPPER($n)`, by the database's
///   locale.
/// - A relation step is `EXISTS (SELECT 1 FROM "target" AS "orm_bridge_vN" WHERE <key matches> AND
///   <cond>)`, joined to the through table inside the subquery for a many-to-many relation: never a
///   join in the outer query, so every row comes once and `distinct()` changes nothing (the store
///   writes no `DISTINCT`, which PostgreSQL would refuse with an order by an expression).
///   `via(rel, All)` is the bare `EXISTS`.
/// - On a `geography` column `dwithin`/`distance_lte` are `ST_DWithin(column,
///   CAST(ST_GeomFromText($n, $m) AS geography), $k)` and a distance order `ST_Distance` (the
///   spheroid); on a geometry column in SRID 4326 `ST_DistanceSphere(column, ST_GeomFromText(..))
///   <= $k` and `ST_DistanceSphere` (the sphere), as Django's distance lookups there.
/// - An `@expression` member is its generated SQL (`<name>_expr()`), correlated to the model's
///   table, which the query selects from without an alias.
/// - Ordering is explicit about NULLs: `ASC NULLS LAST`, `DESC NULLS FIRST`; the keys are the
///   query's, else `Meta.ordering`, then the primary key. `count` orders nothing unless sliced.
///
/// # Transactions
///
/// `SeaOrmStore<C>` runs on any SeaORM connection: a [`DatabaseConnection`] (the default), or a
/// [`DatabaseTransaction`] for several writes that must be atomic:
///
/// ```ignore
/// let tx = store.begin().await?;                        // SeaOrmStore<DatabaseTransaction>
/// let shop = shop::Model::objects(&tx).create(new_shop).await?;
/// product::Model::objects(&tx).create(new_product(shop.id)).await?;
/// tx.commit().await?;                                   // or drop it: nothing is written
/// ```
///
/// Reads take no savepoint: a read that fails inside a caller's transaction (a database error)
/// aborts that transaction, as in Django. Each write runs in a transaction of its own (a
/// savepoint inside a transaction), so a write that fails half way (a delete refused by `PROTECT`) leaves nothing behind. Django declares its
/// foreign keys `DEFERRABLE INITIALLY DEFERRED`: a key that points to no row is refused when the
/// outermost transaction commits ([`StoreError::ForeignKey`]).
#[derive(Clone, Debug)]
pub struct SeaOrmStore<C = DatabaseConnection> {
    db: C,
}

impl<C> SeaOrmStore<C> {
    /// The store of the connection or transaction `db`.
    pub fn new(db: C) -> SeaOrmStore<C> {
        SeaOrmStore { db }
    }

    /// The connection, for code that also uses SeaORM directly.
    pub fn connection(&self) -> &C {
        &self.db
    }

    /// The connection back.
    pub fn into_inner(self) -> C {
        self.db
    }
}

impl<C: TransactionTrait> SeaOrmStore<C> {
    /// A store on a new transaction of this connection (a savepoint inside a transaction): its
    /// writes are kept by [`SeaOrmStore::commit`], dropped by [`SeaOrmStore::rollback`] or when
    /// the store is dropped.
    pub async fn begin(&self) -> Result<SeaOrmStore<DatabaseTransaction>, StoreError> {
        Ok(SeaOrmStore::new(self.db.begin().await.map_err(db_error)?))
    }
}

impl SeaOrmStore<DatabaseTransaction> {
    /// Commits the transaction: its writes become visible.
    pub async fn commit(self) -> Result<(), StoreError> {
        self.db.commit().await.map_err(db_error)
    }

    /// Rolls the transaction back: none of its writes stay.
    pub async fn rollback(self) -> Result<(), StoreError> {
        self.db.rollback().await.map_err(db_error)
    }
}

/// A database error as a store error: a unique violation is a [`StoreError::Conflict`], a
/// foreign key violation a [`StoreError::ForeignKey`], anything else [`StoreError::Backend`].
pub fn db_error(error: DbErr) -> StoreError {
    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(message)) => StoreError::Conflict(message),
        Some(SqlErr::ForeignKeyConstraintViolation(message)) => StoreError::ForeignKey(message),
        // a deadlock (40P01) or a serialization failure (40001): nothing was written, and the
        // same request may succeed again
        _ if retryable(&error) => StoreError::Conflict(database_message(&error)),
        _ => StoreError::Backend(database_message(&error)),
    }
}

/// Whether the database refused the transaction as one to retry: SQLSTATE 40P01 (a deadlock) or
/// 40001 (a serialization failure).
fn retryable(error: &DbErr) -> bool {
    use sea_orm::{RuntimeErr, sqlx};
    match error {
        DbErr::Conn(RuntimeErr::SqlxError(sqlx::Error::Database(db)))
        | DbErr::Exec(RuntimeErr::SqlxError(sqlx::Error::Database(db)))
        | DbErr::Query(RuntimeErr::SqlxError(sqlx::Error::Database(db))) => {
            matches!(db.code().as_deref(), Some("40P01" | "40001"))
        }
        _ => false,
    }
}

/// The text of a database failure, without the values the database quoted: a data error
/// (SQLSTATE class 22, `invalid input syntax for type integer: "..."`) and a column that did not
/// decode carry their code or position only; any other error keeps the database's message (which
/// names tables, columns and constraints) with its SQLSTATE. SQL text and parameters are never in
/// a `DbErr`'s message.
fn database_message(error: &DbErr) -> String {
    use sea_orm::{RuntimeErr, sqlx};
    let sqlx_error = match error {
        DbErr::Conn(RuntimeErr::SqlxError(e))
        | DbErr::Exec(RuntimeErr::SqlxError(e))
        | DbErr::Query(RuntimeErr::SqlxError(e)) => Some(e),
        DbErr::Json(_) => return "a JSON value did not read (the value is left out)".to_owned(),
        _ => None,
    };
    match sqlx_error {
        Some(sqlx::Error::Database(db)) => {
            let code = db.code().map(|c| c.into_owned()).unwrap_or_default();
            let mut text = if code.starts_with("22") {
                format!(
                    "database error {code}: a data error (the database's message, which quotes the value, is left out)"
                )
            } else {
                format!("database error {code}: {}", db.message())
            };
            if let Some(constraint) = db.constraint() {
                text.push_str(&format!(" (constraint {constraint})"));
            }
            text
        }
        Some(sqlx::Error::ColumnDecode { index, .. }) => {
            format!("the column {index} did not decode (its value is left out)")
        }
        Some(sqlx::Error::Decode(_)) => "a value did not decode (it is left out)".to_owned(),
        _ => error.to_string(),
    }
}

fn bridge_error(error: BridgeError) -> StoreError {
    match error {
        BridgeError::Db(error) => db_error(error),
        refused @ BridgeError::Protected { .. } => StoreError::Refused(refused.to_string()),
        other => StoreError::Backend(other.to_string()),
    }
}

/// A change of the primary key (other than to its own value) refused.
fn refuse_key_change<M: BridgeModel>(
    changes: &M::Changes,
    pk: Option<&M::Pk>,
) -> Result<(), StoreError> {
    let changes = serde_json::to_value(changes).map_err(|e| bad(e.to_string()))?;
    let Some(new) = changes.get(M::PK) else {
        return Ok(());
    };
    match pk {
        Some(pk) if serde_json::to_value(pk).ok().as_ref() == Some(new) => Ok(()),
        _ => Err(key_change(M::LABEL)),
    }
}

fn ops<M: BridgeModel>() -> Result<SeaOrmOps<M>, StoreError> {
    M::SEA_ORM.ok_or_else(|| {
        StoreError::Refused(format!(
            "{}: the model has no SeaORM entity in this build (build its crate with the feature seaorm)",
            M::LABEL
        ))
    })
}

fn bad(text: String) -> StoreError {
    StoreError::Refused(text)
}

fn column(table: &str, column: &str) -> SimpleExpr {
    Expr::col((Alias::new(table), Alias::new(column))).into()
}

/// A value of a field's kind as a bound parameter, cast where the database's type is not one a
/// parameter carries.
fn bind(kind: FieldKind, value: &Value) -> Result<SimpleExpr, StoreError> {
    use FieldKind as K;
    let unreadable = || bad(format!("{value} is not a value of kind {kind}"));
    let text = || value.as_str().map(str::to_owned).ok_or_else(unreadable);
    Ok(match kind {
        K::Int { .. } => Expr::val(value.as_i64().ok_or_else(unreadable)?).into(),
        K::Float => Expr::val(value.as_f64().ok_or_else(unreadable)?).into(),
        K::Bool => Expr::val(value.as_bool().ok_or_else(unreadable)?).into(),
        K::Text | K::File => Expr::val(text()?).into(),
        K::Decimal { .. } => Expr::val(text()?).cast_as(Alias::new("numeric")),
        K::Ip => Expr::val(text()?).cast_as(Alias::new("inet")),
        K::Uuid => Expr::val(
            text()?
                .parse::<crate::types::Uuid>()
                .map_err(|_| unreadable())?,
        )
        .into(),
        K::DateTime => Expr::val(datetime_of(value).ok_or_else(unreadable)?).into(),
        K::Date => Expr::val(date_of(value).ok_or_else(unreadable)?).into(),
        K::Time => Expr::val(time_of(value).ok_or_else(unreadable)?).into(),
        K::Json => Expr::val(value.clone()).into(),
        K::Bytes => {
            let bytes: Vec<u8> = serde_json::from_value(value.clone()).map_err(|_| unreadable())?;
            Expr::val(bytes).into()
        }
        K::Geometry { .. } => {
            return Err(bad(format!(
                "a geometry is not compared by value ({value})"
            )));
        }
        K::Other => match value {
            Value::String(text) => Expr::val(text.clone()).into(),
            Value::Bool(b) => Expr::val(*b).into(),
            Value::Number(n) if n.is_i64() => Expr::val(n.as_i64().unwrap_or_default()).into(),
            Value::Number(n) => Expr::val(n.as_f64().ok_or_else(unreadable)?).into(),
            other => Expr::val(other.clone()).into(),
        },
    })
}

/// The values of an `in` list as ONE parameter, an array of their texts cast to the kind's
/// database type (`CAST($1 AS bigint[])`): PostgreSQL takes at most 65 535 parameters in a
/// statement. None for a kind without one array type (a project type, `Other`), whose values are
/// bound one by one.
fn any_array(kind: FieldKind, items: &[Value]) -> Result<Option<SimpleExpr>, StoreError> {
    use FieldKind as K;
    let sql_type = match kind {
        K::Int { .. } => "bigint",
        K::Float => "double precision",
        K::Bool => "boolean",
        K::Text | K::File => "text",
        K::Decimal { .. } => "numeric",
        K::DateTime => "timestamptz",
        K::Date => "date",
        K::Time => "time",
        K::Uuid => "uuid",
        K::Ip => "inet",
        K::Json => "jsonb",
        K::Bytes => "bytea",
        K::Geometry { .. } | K::Other => return Ok(None),
    };
    let texts: Result<Vec<SeaValue>, StoreError> = items
        .iter()
        .map(|v| {
            let text = match (kind, v) {
                (K::Json, v) => v.to_string(),
                (K::Bytes, v) => {
                    let bytes: Vec<u8> =
                        serde_json::from_value(v.clone()).map_err(|e| bad(e.to_string()))?;
                    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
                    format!("\\x{hex}")
                }
                (_, Value::String(t)) => t.clone(),
                (_, Value::Number(n)) => n.to_string(),
                (_, Value::Bool(b)) => b.to_string(),
                (_, other) => return Err(bad(format!("{other} is not a value of kind {kind}"))),
            };
            Ok(SeaValue::from(text))
        })
        .collect();
    Ok(Some(
        Expr::val(SeaValue::Array(ArrayType::String, Some(Box::new(texts?))))
            .cast_as(Alias::new(format!("{sql_type}[]"))),
    ))
}

/// `contains` and its kin: the text with `\`, `%` and `_` escaped, between the wildcards.
fn like_pattern(text: &str, before: bool, after: bool) -> String {
    let mut pattern = String::with_capacity(text.len() + 2);
    if before {
        pattern.push('%');
    }
    for c in text.chars() {
        if matches!(c, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    if after {
        pattern.push('%');
    }
    pattern
}

/// `ST_GeomFromText($n, 4326)` of a point given as a geometry's JSON.
fn geometry_of(point: &Value) -> Result<SimpleExpr, StoreError> {
    let point: crate::Geometry =
        serde_json::from_value(point.clone()).map_err(|e| bad(format!("a point: {e}")))?;
    Ok(Func::cust(Alias::new("ST_GeomFromText"))
        .arg(Expr::val(point.to_wkt()))
        .arg(Expr::val(point.srid()))
        .into())
}

/// The distance in metres from the column `target` to a point: on the spheroid for a geography
/// column (PostGIS geography), on the sphere for a geometry column in SRID 4326
/// (`ST_DistanceSphere`, as Django's distance lookups there).
fn distance(target: SimpleExpr, kind: FieldKind, point: &Value) -> Result<SimpleExpr, StoreError> {
    let point = geometry_of(point)?;
    Ok(match kind {
        FieldKind::Geometry {
            geography: true, ..
        } => Func::cust(Alias::new("ST_Distance"))
            .arg(target)
            .arg(point.cast_as(Alias::new("geography")))
            .into(),
        _ => Func::cust(Alias::new("ST_DistanceSphere"))
            .arg(target)
            .arg(point)
            .into(),
    })
}

/// `UPPER(a) LIKE UPPER($n) ESCAPE '\'`, Django's case-insensitive lookup on PostgreSQL.
fn like(target: SimpleExpr, pattern: String, upper: bool) -> SimpleExpr {
    let pattern: SimpleExpr = Expr::val(pattern).into();
    if upper {
        Expr::cust_with_exprs("UPPER($1) LIKE UPPER($2) ESCAPE '\\'", [target, pattern])
    } else {
        Expr::cust_with_exprs("$1 LIKE $2 ESCAPE '\\'", [target, pattern])
    }
}

/// The lookup `op` of `target` (a column or a member's SQL) of kind `kind` against `value`.
fn lookup(
    target: SimpleExpr,
    kind: FieldKind,
    op: Op,
    value: &Value,
) -> Result<SimpleExpr, StoreError> {
    let as_text = |e: SimpleExpr| match kind {
        FieldKind::Other => e.cast_as(Alias::new("text")),
        _ => e,
    };
    let text = || {
        value
            .as_str()
            .ok_or_else(|| bad(format!("{op}: {value} is not text")))
    };
    Ok(match op {
        Op::Exact => target.eq(bind(kind, value)?),
        Op::Iexact => Expr::cust_with_exprs(
            "UPPER($1) = UPPER($2)",
            [as_text(target), Expr::val(text()?.to_owned()).into()],
        ),
        Op::Contains => like(as_text(target), like_pattern(text()?, true, true), false),
        Op::Icontains => like(as_text(target), like_pattern(text()?, true, true), true),
        Op::Startswith => like(as_text(target), like_pattern(text()?, false, true), false),
        Op::Istartswith => like(as_text(target), like_pattern(text()?, false, true), true),
        Op::Endswith => like(as_text(target), like_pattern(text()?, true, false), false),
        Op::Iendswith => like(as_text(target), like_pattern(text()?, true, false), true),
        Op::Gt => target.gt(bind(kind, value)?),
        Op::Gte => target.gte(bind(kind, value)?),
        Op::Lt => target.lt(bind(kind, value)?),
        Op::Lte => target.lte(bind(kind, value)?),
        Op::In => {
            let items = value
                .as_array()
                .ok_or_else(|| bad(format!("in: {value} is not a list")))?;
            if items.is_empty() {
                return Ok(Expr::cust("FALSE"));
            }
            if let Some(array) = any_array(kind, items)? {
                return Ok(Expr::cust_with_exprs("$1 = ANY($2)", [target, array]));
            }
            let values: Result<Vec<SimpleExpr>, StoreError> =
                items.iter().map(|v| bind(kind, v)).collect();
            target.is_in(values?)
        }
        Op::Isnull => {
            if value.as_bool() == Some(true) {
                target.is_null()
            } else {
                target.is_not_null()
            }
        }
        Op::Range => match value.as_array().map(Vec::as_slice) {
            Some([low, high]) => target.between(bind(kind, low)?, bind(kind, high)?),
            _ => return Err(bad(format!("range: {value} is not a pair"))),
        },
        Op::Dwithin | Op::DistanceLte => {
            let metres = value["metres"]
                .as_f64()
                .ok_or_else(|| bad(format!("{op}: {value} has no distance")))?;
            match kind {
                FieldKind::Geometry {
                    geography: true, ..
                } => Func::cust(Alias::new("ST_DWithin"))
                    .arg(target)
                    .arg(geometry_of(&value["point"])?.cast_as(Alias::new("geography")))
                    .arg(Expr::val(metres))
                    .into(),
                _ => distance(target, kind, &value["point"])?.lte(Expr::val(metres)),
            }
        }
    })
}

/// How a condition of one model is written: its table (or the alias of a relation step) and its
/// metadata.
struct Scope<'a> {
    label: &'a str,
    table: String,
    fields: &'static [FieldMeta],
    relations: &'static [RelationMeta],
    members: &'static [ExpressionMeta],
    expression: fn(&str) -> Option<SimpleExpr>,
}

fn no_expression(_: &str) -> Option<SimpleExpr> {
    None
}

impl Scope<'_> {
    fn of<M: BridgeModel>(ops: &SeaOrmOps<M>) -> Scope<'static> {
        Scope {
            label: M::LABEL,
            table: M::TABLE.to_owned(),
            fields: M::FIELDS,
            relations: M::RELATIONS,
            members: M::EXPRESSIONS,
            expression: ops.expression,
        }
    }

    fn field(&self, name: &str) -> Result<&'static FieldMeta, StoreError> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| bad(format!("{} has no field {name}", self.label)))
    }

    /// The SQL of a member and its kind.
    fn member(&self, name: &str) -> Result<(SimpleExpr, FieldKind), StoreError> {
        let meta = self
            .members
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| bad(format!("{} has no expression member {name}", self.label)))?;
        let sql = (self.expression)(name)
            .ok_or_else(|| bad(format!("{}.{name}: no SQL for the member", self.label)))?;
        Ok((Expr::cust_with_exprs("($1)", [sql]), meta.kind))
    }
}

/// Writes conditions, numbering the aliases of relation steps.
#[derive(Default)]
struct Writer {
    aliases: usize,
}

impl Writer {
    fn alias(&mut self, prefix: &str) -> String {
        self.aliases += 1;
        format!("orm_bridge_{prefix}{}", self.aliases)
    }

    /// `cond` in `scope`; `negated`: under an odd number of `Not`s, where a field lookup on a NULL
    /// must count as false before the negation (Django's `exclude`). Members stay three-valued.
    ///
    /// Groups are written flat, as one custom expression of their parts (`($1) OR ($2) OR ...`), so
    /// building and rendering recurse only as deep as the conditions nest ([`crate::MAX_DEPTH`]),
    /// not once per part.
    fn cond(
        &mut self,
        scope: &Scope,
        cond: &Cond,
        negated: bool,
    ) -> Result<SimpleExpr, StoreError> {
        Ok(match cond {
            Cond::Lookup { field, op, value } => {
                let meta = scope.field(field)?;
                let col = column(&scope.table, meta.column);
                let found = lookup(col.clone(), meta.kind, *op, value)?;
                if negated && meta.nullable && *op != Op::Isnull {
                    Expr::cust_with_exprs("($1 AND $2 IS NOT NULL)", [found, col])
                } else {
                    found
                }
            }
            Cond::Member { name, op, value } => {
                let (sql, kind) = scope.member(name)?;
                lookup(sql, kind, *op, value)?
            }
            Cond::Via { relation, cond } => {
                let meta = scope
                    .relations
                    .iter()
                    .find(|r| r.name == relation)
                    .ok_or_else(|| bad(format!("{} has no relation {relation}", scope.label)))?;
                Expr::exists(self.via(scope, meta, cond)?)
            }
            Cond::All => Expr::cust("TRUE"),
            Cond::And(parts) => self.group(scope, parts, negated, "AND")?,
            Cond::Or(parts) => self.group(scope, parts, negated, "OR")?,
            Cond::Not(inner) => {
                Expr::cust_with_exprs("(NOT ($1))", [self.cond(scope, inner, !negated)?])
            }
            // a lookup on a secret field: its error names the field, never the value
            Cond::Secret(inner) => self.cond(scope, inner, negated).map_err(|_| {
                bad(format!(
                    "{}.{}: the value of a condition on a secret field does not fit it",
                    scope.label,
                    crate::query::secret_field_of(inner)
                ))
            })?,
        })
    }

    fn group(
        &mut self,
        scope: &Scope,
        parts: &[Cond],
        negated: bool,
        op: &str,
    ) -> Result<SimpleExpr, StoreError> {
        let exprs: Result<Vec<SimpleExpr>, StoreError> =
            parts.iter().map(|p| self.cond(scope, p, negated)).collect();
        let exprs = exprs?;
        let sql = (1..=exprs.len())
            .map(|i| format!("(${i})"))
            .collect::<Vec<_>>()
            .join(&format!(" {op} "));
        Ok(Expr::cust_with_exprs(format!("({sql})"), exprs))
    }

    /// `SELECT 1 FROM <target> WHERE <key matches the row of scope> AND <cond>`: one relation step.
    fn via(
        &mut self,
        scope: &Scope,
        rel: &RelationMeta,
        cond: &Cond,
    ) -> Result<SelectStatement, StoreError> {
        if rel.target_table.is_empty() {
            return Err(bad(format!(
                "{}.{}: the relation does not name its target's table",
                scope.label, rel.name
            )));
        }
        let alias = self.alias("v");
        let target = Scope {
            label: rel.target,
            table: alias.clone(),
            fields: rel.target_fields,
            // a step inside the step (a server's narrowing composed into a request): a nested
            // EXISTS, evaluated in the same statement
            relations: rel.target_relations.map_or(&[][..], |r| r.get()),
            members: &[],
            expression: no_expression,
        };
        let here = column(&scope.table, rel.column);
        let mut select = SqlQuery::select();
        select
            .expr(Expr::cust("1"))
            .from_as(Alias::new(rel.target_table), Alias::new(&alias));
        match (rel.kind, rel.through) {
            (RelationKind::ManyToMany, Some(through)) => {
                let link = self.alias("t");
                select
                    .join_as(
                        sea_orm::JoinType::InnerJoin,
                        Alias::new(through.table),
                        Alias::new(&link),
                        column(&link, through.target_column).eq(column(&alias, rel.target_column)),
                    )
                    .and_where(column(&link, through.source_column).eq(here));
            }
            (RelationKind::ManyToMany, None) => {
                return Err(bad(format!(
                    "{}.{}: a many-to-many relation without its through table",
                    scope.label, rel.name
                )));
            }
            _ => {
                select.and_where(column(&alias, rel.target_column).eq(here));
            }
        }
        if *cond != Cond::All {
            select.and_where(self.cond(&target, cond, false)?);
        }
        Ok(select)
    }
}

/// The `SELECT` of a query on `M`, ordered (the query's keys, else `Meta.ordering`, then the
/// primary key) unless `ordered` is false; None for an empty query.
fn select_statement<M: BridgeModel>(
    ops: &SeaOrmOps<M>,
    query: Query<M>,
    ordered: bool,
) -> Result<Option<SelectStatement>, StoreError> {
    let query = query.local_canonical()?;
    let raw = query.raw();
    if raw.empty {
        return Ok(None);
    }
    let scope = Scope::of(ops);
    let mut select = (ops.select)();
    if let Some(cond) = &raw.filter {
        select.and_where(Writer::default().cond(&scope, cond, false)?);
    }
    if ordered {
        let mut order = query.effective_order()?;
        if !order
            .iter()
            .any(|k| matches!(k, Order::Field { name, .. } if name == M::PK))
        {
            order.push(Order::Field {
                name: M::PK.to_owned(),
                desc: false,
            });
        }
        for key in &order {
            let (expr, desc) = match key {
                Order::Field { name, desc } => {
                    (column(&scope.table, scope.field(name)?.column), *desc)
                }
                Order::Member { name, desc } => (scope.member(name)?.0, *desc),
                Order::Distance { field, point, desc } => {
                    let meta = scope.field(field)?;
                    let point = serde_json::to_value(point).map_err(|e| bad(e.to_string()))?;
                    (
                        distance(column(&scope.table, meta.column), meta.kind, &point)?,
                        *desc,
                    )
                }
            };
            let (direction, nulls) = if desc {
                (SqlOrder::Desc, NullOrdering::First)
            } else {
                (SqlOrder::Asc, NullOrdering::Last)
            };
            select.order_by_expr_with_nulls(expr, direction, nulls);
        }
    }
    if raw.offset > 0 {
        select.offset(raw.offset);
    }
    if let Some(limit) = raw.limit {
        select.limit(limit);
    }
    Ok(Some(select))
}

/// The condition "the primary key is one of `pks`".
fn pk_in<M: BridgeModel>(pks: &[M::Pk]) -> Result<SimpleExpr, StoreError> {
    let meta = M::field_meta(M::PK).ok_or_else(|| bad(format!("{}: no key field", M::LABEL)))?;
    let values: Result<Vec<Value>, StoreError> = pks
        .iter()
        .map(|pk| serde_json::to_value(pk).map_err(|e| bad(e.to_string())))
        .collect();
    lookup(
        column(M::TABLE, meta.column),
        meta.kind,
        Op::In,
        &Value::Array(values?),
    )
}

impl<C> SeaOrmStore<C>
where
    C: ConnectionTrait + TransactionTrait + Send + Sync,
{
    /// The SQL statement `list` runs for `query` (its values bound), for logs and tests; None for
    /// an empty query, which runs nothing.
    pub fn select_sql<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> Result<Option<Statement>, StoreError> {
        let ops = ops::<M>()?;
        let backend = self.db.get_database_backend();
        Ok(select_statement(&ops, query, true)?.map(|s| backend.build(&s)))
    }

    async fn rows<M: BridgeModel>(
        &self,
        ops: &SeaOrmOps<M>,
        select: &SelectStatement,
    ) -> Result<Vec<M>, StoreError> {
        let backend = self.db.get_database_backend();
        let rows = self
            .db
            .query_all(backend.build(select))
            .await
            .map_err(db_error)?;
        rows.iter()
            .map(|row| (ops.from_row)(row).map_err(db_error))
            .collect()
    }

    /// Runs `write` in a transaction of its own (a savepoint inside a transaction): committed
    /// when it succeeds, rolled back when it fails.
    async fn in_transaction<'s, T>(
        &'s self,
        write: impl for<'t> FnOnce(&'t DatabaseTransaction) -> Fut<'t, Result<T, StoreError>>
        + Send
        + 's,
    ) -> Result<T, StoreError> {
        let txn = self.db.begin().await.map_err(db_error)?;
        match write(&txn).await {
            Ok(done) => {
                txn.commit().await.map_err(db_error)?;
                Ok(done)
            }
            Err(error) => {
                // the error is the one to report; a failed rollback ends the transaction anyway
                let _ = txn.rollback().await;
                Err(error)
            }
        }
    }
}

impl<C> Store for SeaOrmStore<C>
where
    C: ConnectionTrait + TransactionTrait + Send + Sync,
{
    async fn atomic<U: crate::store::AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        let tx = self.begin().await?;
        match unit.run(&tx).await {
            Ok(done) => {
                tx.commit().await?;
                Ok(done)
            }
            Err(error) => {
                // the unit's error is the one to report; a failed rollback ends the transaction anyway
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        let ops = ops::<M>()?;
        let mut select = (ops.select)();
        select.and_where(pk_in::<M>(&[pk])?);
        Ok(self.rows(&ops, &select).await?.into_iter().next())
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        let ops = ops::<M>()?;
        let for_update = query.raw().for_update;
        match select_statement(&ops, query, true)? {
            Some(mut select) => {
                if for_update {
                    select.lock(sea_orm::sea_query::LockType::Update);
                }
                self.rows(&ops, &select).await
            }
            None => Ok(Vec::new()),
        }
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        let ops = ops::<M>()?;
        let ordered = query.raw().is_sliced();
        let Some(mut inner) = select_statement(&ops, query, ordered)? else {
            return Ok(0);
        };
        inner.clear_selects().expr(Expr::cust("1"));
        let count = SqlQuery::select()
            .expr_as(Expr::cust("COUNT(*)"), Alias::new("n"))
            .from_subquery(inner, Alias::new("orm_bridge_rows"))
            .to_owned();
        let backend = self.db.get_database_backend();
        let row = self
            .db
            .query_one(backend.build(&count))
            .await
            .map_err(db_error)?
            .ok_or_else(|| StoreError::Backend("COUNT(*) returned no row".into()))?;
        let n: i64 = row.try_get("", "n").map_err(db_error)?;
        Ok(n.max(0) as u64)
    }

    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let ops = ops::<M>()?;
        self.in_transaction(move |txn| {
            Box::pin(async move { (ops.insert)(txn, new).await.map_err(db_error) })
        })
        .await
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let ops = ops::<M>()?;
        refuse_key_change::<M>(&changes, Some(&pk))?;
        let cond = pk_in::<M>(std::slice::from_ref(&pk))?;
        let changed = self
            .in_transaction(move |txn| {
                Box::pin(async move {
                    (ops.update_rows)(txn, changes, cond)
                        .await
                        .map_err(db_error)
                })
            })
            .await?;
        let found = match changed {
            Some(rows) => rows.into_iter().next(),
            None => self.get::<M>(pk).await?,
        };
        found.ok_or_else(|| StoreError::DoesNotExist {
            model: M::LABEL.to_owned(),
        })
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        let ops = ops::<M>()?;
        let withheld = crate::secret::withheld(&row).map_err(|e| bad(e.to_string()))?;
        if let Some(name) = withheld.first()
            && self.get::<M>(row.pk()).await?.is_none()
        {
            return Err(crate::secret::not_read(M::LABEL, name));
        }
        self.in_transaction(move |txn| {
            Box::pin(async move { (ops.save)(txn, row).await.map_err(db_error) })
        })
        .await
    }

    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        let ops = ops::<M>()?;
        self.in_transaction(move |txn| {
            Box::pin(async move { (ops.delete)(txn, vec![pk]).await.map_err(bridge_error) })
        })
        .await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        let ops = ops::<M>()?;
        let (sql, _) = Scope::of(&ops).member(name)?;
        let mut select = (ops.select)();
        select
            .expr_as(
                Expr::cust_with_exprs("to_jsonb($1)", [sql]),
                Alias::new("orm_bridge_value"),
            )
            .and_where(pk_in::<M>(&pks)?);
        let backend = self.db.get_database_backend();
        let rows = self
            .db
            .query_all(backend.build(&select))
            .await
            .map_err(db_error)?;
        rows.iter()
            .map(|row| {
                let model = (ops.from_row)(row).map_err(db_error)?;
                let value: Option<Value> = row.try_get("", "orm_bridge_value").map_err(db_error)?;
                Ok((model.pk(), value.unwrap_or(Value::Null)))
            })
            .collect()
    }

    /// One `UPDATE … WHERE <the query's condition>`; no `auto_now`, as Django's
    /// `QuerySet.update()`; 0 without a statement when `changes` changes nothing; a slice or a key
    /// change refused.
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        let ops = ops::<M>()?;
        unsliced(&query, UPDATE_SLICED)?;
        if no_changes(&changes)? {
            return Ok(0);
        }
        refuse_key_change::<M>(&changes, None)?;
        let query = query.local_canonical()?;
        if query.raw().empty {
            return Ok(0);
        }
        let cond = match &query.raw().filter {
            Some(cond) => Writer::default().cond(&Scope::of(&ops), cond, false)?,
            None => Expr::cust("TRUE"),
        };
        let changed = self
            .in_transaction(move |txn| {
                Box::pin(async move {
                    (ops.update_count)(txn, changes, cond)
                        .await
                        .map_err(db_error)
                })
            })
            .await?;
        match changed {
            Some(n) => Ok(n),
            None => self.count(query).await,
        }
    }

    /// The rows of the query collected and deleted as Django's `QuerySet.delete()`: one collector,
    /// in one transaction.
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        let ops = ops::<M>()?;
        unsliced(&query, DELETE_SLICED)?;
        let Some(select) = select_statement(&ops, query, false)? else {
            return Ok(Deleted::default());
        };
        let backend = self.db.get_database_backend();
        let statement = backend.build(&select);
        self.in_transaction(move |txn| {
            Box::pin(async move {
                let rows = txn.query_all(statement).await.map_err(db_error)?;
                let pks: Result<Vec<M::Pk>, StoreError> = rows
                    .iter()
                    .map(|row| (ops.from_row)(row).map(|m| m.pk()).map_err(db_error))
                    .collect();
                let pks = pks?;
                if pks.is_empty() {
                    return Ok(Deleted::default());
                }
                (ops.delete)(txn, pks).await.map_err(bridge_error)
            })
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_step_inside_a_step_is_a_nested_exists() {
        const INT: FieldKind = FieldKind::Int { bits: 64 };
        static LIST: &[FieldMeta] = &[
            FieldMeta::new("id", "id", INT, false),
            FieldMeta::new("family_id", "family_id", INT, false),
        ];
        static TODO: &[FieldMeta] = &[
            FieldMeta::new("id", "id", INT, false),
            FieldMeta::new("list_id", "list_id", INT, false),
        ];
        static TODO_RELATIONS: &[RelationMeta] =
            &[
                RelationMeta::new("list", RelationKind::ForeignKey, "t.List", LIST)
                    .on("list_id", "list_id", "id", "id")
                    .target_table("list"),
            ];
        static LIST_RELATIONS: &[RelationMeta] = &[
            RelationMeta::new("todos", RelationKind::Reverse, "t.Todo", TODO)
                .on("id", "id", "list_id", "list_id")
                .target_table("todo")
                .target_relations(|| TODO_RELATIONS),
            RelationMeta::new("untold", RelationKind::Reverse, "t.Todo", TODO)
                .on("id", "id", "list_id", "list_id")
                .target_table("todo"),
        ];
        let scope = Scope {
            label: "t.List",
            table: "list".to_owned(),
            fields: LIST,
            relations: LIST_RELATIONS,
            members: &[],
            expression: no_expression,
        };
        let nested = |relation: &str| Cond::Via {
            relation: relation.to_owned(),
            cond: Box::new(Cond::Via {
                relation: "list".to_owned(),
                cond: Box::new(Cond::Lookup {
                    field: "family_id".to_owned(),
                    op: Op::Exact,
                    value: serde_json::json!(1),
                }),
            }),
        };
        let expr = Writer::default()
            .cond(&scope, &nested("todos"), false)
            .unwrap();
        let sql = SqlQuery::select()
            .expr(expr)
            .to_owned()
            .to_string(sea_orm::sea_query::PostgresQueryBuilder);
        assert_eq!(
            sql,
            r#"SELECT EXISTS(SELECT 1 FROM "todo" AS "orm_bridge_v1" WHERE "orm_bridge_v1"."list_id" = "list"."id" AND EXISTS(SELECT 1 FROM "list" AS "orm_bridge_v2" WHERE "orm_bridge_v2"."id" = "orm_bridge_v1"."list_id" AND "orm_bridge_v2"."family_id" = 1))"#
        );
        // a relation that does not give its target's relations: refused, not guessed
        assert!(
            Writer::default()
                .cond(&scope, &nested("untold"), false)
                .is_err()
        );
    }

    #[test]
    fn like_patterns_take_wildcards_literally() {
        assert_eq!(like_pattern("50%_\\x", true, true), "%50\\%\\_\\\\x%");
        assert_eq!(like_pattern("a", false, true), "a%");
        assert_eq!(like_pattern("a", true, false), "%a");
    }

    #[test]
    fn values_are_bound_in_their_kind() {
        let sql = |e: SimpleExpr| {
            SqlQuery::select()
                .expr(e)
                .to_owned()
                .to_string(sea_orm::sea_query::PostgresQueryBuilder)
        };
        let decimal = bind(FieldKind::Decimal { scale: 2 }, &serde_json::json!("0.001")).unwrap();
        assert_eq!(sql(decimal), "SELECT CAST('0.001' AS numeric)");
        let ip = bind(FieldKind::Ip, &serde_json::json!("10.0.0.1")).unwrap();
        assert_eq!(sql(ip), "SELECT CAST('10.0.0.1' AS inet)");
        let moment = bind(
            FieldKind::DateTime,
            &serde_json::json!("2020-01-01T01:00:00+01:00"),
        )
        .unwrap();
        assert_eq!(sql(moment), "SELECT '2020-01-01 01:00:00.000000 +01:00'");
        assert!(bind(FieldKind::Int { bits: 32 }, &serde_json::json!("x")).is_err());
    }
}
