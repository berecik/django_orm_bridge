# Stores

Where the rows are: the `Store` trait a queryset runs on, the contract a store implements, and the
three stores, `MemoryStore` (plain Rust, WebAssembly), `SeaOrmStore` (PostgreSQL, feature `seaorm`)
and `RemoteStore` (a service's rows, feature `remote`).

A store reads one database, the connection it was given; Django's `using()`, `db_manager()` and
database routers are not carried, so a project that routes models to several databases gives each
store the right connection ([differences-from-django.md](differences-from-django.md)).

## Choosing a store

| | `MemoryStore` | `SeaOrmStore` | `RemoteStore` |
|---|---|---|---|
| Build | plain (no feature), builds for `wasm32-unknown-unknown` | the feature `seaorm` | the feature `remote` (plain, `wasm32` too), with a transport (`remote-tokio`, `remote-web`) |
| Rows | held in memory as the [JSON form](json-form.md), loaded by you (`load_parity_rows`, `load_json`, `load`) | a PostgreSQL database Django migrated | in a service, which answers through `serve` under a `Policy` ([remote.md](remote.md)) |
| Writes | no defaults, no `auto_now`, no foreign-key check | Django's defaults, `auto_now(_add)`, the database's constraints | the service's store's, checked by its policy on the stored rows |
| `@expression` members | the values you load (`load_expression_values`) | their SQL | the service's, those the policy names |
| Transactions | none; `atomic` (a journal of the unit's writes, undone on failure) | `store.begin()`, `commit()`, `rollback()`; `atomic` | none (`atomic` refuses); each write is one atomic unit on the service |
| Use it for | the browser, offline clients, caches, tests | the service | a front (browser, mobile, another process) |

The same queryset code runs on all three: [`examples/library/app`](../examples/library/README.md)
runs one function on each and prints the same answers.

## The `Store` trait

`django_orm_bridge::Store` is the trait every store implements: `get`, `list`, `count`, `insert`,
`update`, `save`, `delete`, `expression_values` and the bulk `update_where(query, changes)`, each
generic over the model, and `delete_where(query)`, whose default body goes row by row through
`list` and `delete` (both stores here override it with one collector, the SQL store in one
transaction). `update_where` has no default: `update` sets `auto_now`, `QuerySet.update` does not,
so one cannot stand in for the other. Each write is a Django operation: `insert` is `objects.create` (a SQL store applies
the defaults, `auto_now_add` and `auto_now`); `save` is `save()` (`auto_now` set); `update(pk,
changes)` is `save(update_fields=...)` (`auto_now` set; no changes, nothing written);
`update_where` is `QuerySet.update` (no `auto_now`, no defaults; no changes: 0, nothing touched);
`delete`/`delete_where` are `delete()` and return `Deleted { total, by_model }`, Django's `(total,
{label: n})`. A secret field ([types-and-settings.md](types-and-settings.md#secret-fields)) is `Option<T>` in
Rust, `None` meaning "not read": every store writes a secret the caller sets (`Some`), keeps the
stored one for `None` (`save` of a row read from JSON), and refuses to insert a new row with `None`
(`StoreError::Refused`). A store of your own follows the same rule (the end-to-end proof
`python/tests/e2e/secrets.rs` runs one function against both stores here). `update_where` and `delete_where` refuse a sliced query with Django's messages.
`MemoryStore` has no clock and no defaults: it applies none of them (a cache in front of a server
gets those values from the server's answer). `atomic(unit)` runs an `AtomicUnit` as one unit of
work: its writes are kept when it succeeds and undone when it fails (`SeaOrmStore`: a transaction,
a savepoint inside one; `MemoryStore`: a journal of the unit's writes, undone when it fails,
panics or is dropped; units run one at a time, and every write waits while a unit is open, so an
undo overwrites nothing). A unit nested in a unit (on the store the outer unit is given) is a
savepoint on both stores: its failure undoes its own writes and the outer unit goes on.
`MemoryStore` has no isolation: a read during a unit sees the unit's writes, which are undone if
the unit fails. Inside a unit, write through the store the unit is given: a write on the store
itself would wait for the unit to end, so it is refused (`StoreError::Refused`). A write that
panics inside a unit is undone with the unit and the store works on. `Query::select_for_update()`
locks the rows a `list` reads until the end of the transaction (`SeaOrmStore`: `FOR UPDATE`;
`MemoryStore` needs no lock: units run one at a time). The default refuses, so a store of
0.4 builds unchanged; `serve` needs it for every write. They return
futures that are `Send` except on `wasm32` (`MaybeSend`), so code generic over `S: Store` can be
spawned on a multi-threaded Tokio runtime and still builds for the browser; an implementation
writes them as `async fn`. A store implements the query contract of `django_orm_bridge::query`
(summarised in [queries.md](queries.md#what-a-store-implements); in full in the documentation of the
module [`django_orm_bridge::query`](https://docs.rs/django_orm_bridge/latest/django_orm_bridge/query/index.html),
and of the writes in [`django_orm_bridge::store`](https://docs.rs/django_orm_bridge/latest/django_orm_bridge/store/index.html))
and calls `query.check()` first.

A store of your own implements the eight required methods as `async fn`s with these semantics
(and `atomic`, to be served through `serve`); the end-to-end test proves the two stores here against Django's own answers
(`python/tests/e2e/queries.py`), which is the standard a new store should meet.

## `MemoryStore`

`MemoryStore` (plain, WASM-clean, `Send + Sync`) holds the rows in memory as the models' JSON form
and evaluates every query in plain Rust: lookups, `and`/`or`/`not`, relation steps through the
registry's metadata (forward, reverse, many-to-many through the through table's rows), ordering
with NULLs as PostgreSQL places them, slices, and distances on a sphere of radius 6371008.8 m
(between points; other geometries are refused). Rows are indexed by primary key (compared by kind:
`"9.5"` and `"9.50"` are one key), a relation step is a hash set of related keys built once per
query, and a cascading delete walks a work list: loading 20 000 rows takes about 10 ms and a
relation step over 20 000 × 20 000 rows about 7 ms in a release build, and a chain of 100 000
cascades needs no deep stack. Text orders by code point. `MemoryStore::new(
models::registry())` takes the generated crate's metadata by label; `load`, `load_json` and
`load_parity_rows` (the output of `parity --rows`) fill it, `load_expression_values` holds the
values of `@expression` members, which a filter or an order by a member reads (a row without
one: `NotCached`). A load is checked against the model's metadata: a row that misses a field,
has a field the model does not, or holds a value not of the field's kind (or null where the field
is not nullable) refuses the whole load (`Refused`, naming the model, the row's index and the
field), and a refused load changes nothing.

**What a store that holds part of the rows answers.** Until the store is told it holds every row
of a model (`mark_complete::<M>()`, `mark_complete_label(label)`, or `mark_all_complete()` after
loading a whole `parity --rows`), it answers only what the rows it holds decide: `get` of a key it
holds gives the row; `get` of a key it does not hold, every query on the model (`list`, `count`,
so `get(q)`, `first`, `last`, `exists`), and a relation step or a cascade into the model answer
`StoreError::NotCached { model, what }`, never a result computed from part of the rows. So a
forward relation (`book.author(&store)`) gives `DoesNotExist` only when the target model is
complete. `rows_json(label)` gives the rows a model holds. It applies no defaults: a field `New` leaves out is NULL when the field is
nullable, an integer key is the largest one plus 1, anything else missing is refused (the SQL
store applies Django's defaults). `delete` follows `on_delete`: CASCADE, PROTECT (refused even when
the same delete would remove the protecting row), RESTRICT (refused unless that row goes too),
SET_NULL, SET_DEFAULT (with a constant default), DO_NOTHING; the database-level forms likewise.
The end-to-end test runs a list of Django querysets on the example apps against it and against the
SQL store, and compares what Django answered: the pks and their order, `count`, `exists`,
`first`, `last`, `get` and its errors, `values_list` and the number of rows a `delete` removes
(`tests/e2e/queries.py`).

## `SeaOrmStore`

It is built on **SeaORM 1.1.x** (SQLx 0.8, PostgreSQL). Its signatures name SeaORM's types
(`DatabaseConnection`, `DatabaseTransaction`, `DbErr`), and the support crate's public API names
chrono, rust_decimal, uuid, serde_json and ipnetwork types, so a new major version of any of them
is a breaking release of this crate; SeaORM 2 support is planned as such a release.

`SeaOrmStore` (feature `seaorm`) is the store of a PostgreSQL database Django migrated, through
SeaORM: `SeaOrmStore::new(db)` wraps a `DatabaseConnection` (`connection()` lends it back for
SeaORM code, `into_inner()` returns it), or a `DatabaseTransaction` for writes that must be
atomic:

```rust
let store = SeaOrmStore::new(Database::connect(url).await?);
let tx = store.begin().await?;                         // SeaOrmStore<DatabaseTransaction>
let shop = shop::Model::objects(&tx).create(new_shop).await?;
product::Model::objects(&tx).create(product::New { shop_id: shop.id, ..new_product }).await?;
tx.commit().await?;                                    // or rollback(), or drop it: nothing is written
```

A query becomes one `SELECT` on the model's entity, every value a bound parameter, names taken from
the generated metadata only. A relation step is an `EXISTS (…)` subquery (never a join, so a row
comes once; no `DISTINCT` is written), the case-insensitive lookups `UPPER(col) LIKE UPPER($1)
ESCAPE '\'`, a negated field lookup `NOT (… AND col IS NOT NULL)` as Django writes `exclude`, the
geographic ones `ST_DWithin` on a geography column and `ST_DistanceSphere` on a geometry one, an
`@expression` member its generated SQL; `store.select_sql(query)` gives the statement. Writes go
through the generated functions, so Django's defaults, `auto_now(_add)` and a `FileField`'s empty
name hold on `create` and `save`; a queryset's `update` is one `UPDATE` (without `auto_now`, as
Django), `delete` the generated `delete_cascade_many` (one collector, `PROTECT` refused with
`StoreError::Refused`). Each write runs in a transaction of its own (a savepoint inside one). The
store never creates or alters a table. A unique violation is `StoreError::Conflict`, a dangling
key `StoreError::ForeignKey` (Django's keys are deferred: in a transaction, at its commit). Every
generated model implements `SeaOrmModel` (its entity, `New`/`Changes` as active models, its
write-time values, its members' SQL, its delete), which `BridgeModel::SEA_ORM` makes reachable from
code that knows only `M: BridgeModel`.

## What `StoreError::Backend` carries

`Backend` is the store's own failure, as text for a log. **For the store's own statements it never
carries a SQL parameter, a row value or a secret** (a value a log would leak): each store writes it
so. `db_error`, which turns any SeaORM error into a `StoreError`, is public; on a statement of your
own it promises less, since PostgreSQL quotes a parameter in some errors outside SQLSTATE class 22
(`to_tsquery($1)`: `42601 syntax error in tsquery: "<param>"`, `$1::regclass`: `42P01 relation
"<param>" does not exist`). A refusal (`Refused`) of a value that does not fit its field may name
the value, except a value compared with a secret field ([queries.md](queries.md#a-secret-field-in-a-query)),
which no error names.

- **`SeaOrmStore`**: `database error <SQLSTATE>: <the database's message>` (PostgreSQL's primary
  message names tables, columns and constraints, not values; its detail, which quotes the row, is
  never read) and ` (constraint <name>)` when there is one. A data error (SQLSTATE class 22,
  `invalid input syntax for type integer: "..."`) quotes the value it refused, so only its code
  goes in. A column that did not decode gives its position, a JSON value that did not read
  nothing of the value. Connection and pool failures keep SeaORM's text (no values in it). SQL text
  is never part of it. A unique violation is `Conflict` and a foreign key `ForeignKey`, each with
  the database's primary message.
- **`MemoryStore`**: a poisoned lock, or a JSON value of its rows that does not read as the model:
  `<label>: invalid type: string, expected i64` (the kind of value found, never the value; a
  type's own message, which may echo its input, is replaced). A refused load (`Refused`) names the
  row's index and field, and writes `<secret>` for a secret field's value.
- **The typed helpers** (`values_list`, `Expression::values`) name the model and the field or
  member, never the value.

## Known limits

For later versions: `MemoryStore` checks no foreign key on a write (the SQL
store gets the database's error); stores read and write whole rows only (a remote store that hides
a column has no partial form yet), and keys `MemoryStore` assigns offline (the largest plus one)
will collide with keys the server assigns.

## Planned additions

Additive, so not breaking: an atomic batch of write operations sent by a client (`RemoteStore`
has no `atomic`; `Store::atomic` runs a unit on the store it is given), idempotency keys and row
versions on writes (for retries and offline `save`; a `RemoteStore` write that timed out may have
been applied), and subscriptions as a separate trait (`WatchStore: Store`), keyed by the canonical
query (`subscribe` and `unsubscribe` are reserved in protocol 1).
