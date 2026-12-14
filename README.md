# django_orm_bridge

Code for other ORMs, generated from Django models. Today there is one target, `rust`: a crate
with one serialisable struct per model, which builds without a database (and for
`wasm32-unknown-unknown`), and is a [SeaORM](https://www.sea-ql.org/SeaORM/) entity with the crate's
`seaorm` feature.

**The rule it enforces: Django is the only schema authority.** Tables, columns, keys and
migrations are defined by Django models and Django migrations, nowhere else. The Rust crate is
generated from the models, never written by hand where the generator owns it, and it refuses
(`ensure_schema`) a database whose applied migrations are not the ones it was generated from.
Model logic that Rust needs as well is marked on the Django model with a decorator and carried
over: `@shared` translates a Python member to Rust, `@expression` compiles a Django expression to
SQL.

## Supported versions

The policy: the newest feature release of Python, Django and Rust, and the two before it. The
floors today, each checked in CI (`python_floor`, `rust_floor`) as well as the newest releases:

| | Floor | Newest tested |
|---|---|---|
| Python | 3.13 (`requires-python`) | 3.15 |
| Django | 5.2 | 6.1 |
| Rust | 1.94 (`rust-version` of the support crate and of the generated `Cargo.toml`) | 1.96 |

## Install and use

The public repository is [github.com/berecik/django_orm_bridge](https://github.com/berecik/django_orm_bridge), under the
[MIT license](LICENSE). It mirrors the GitLab repository where the work and the pipeline run.

The Python package lives in `python/`, the Rust support crate in `rust/`.

```sh
uv add "django-orm-bridge @ git+https://github.com/berecik/django_orm_bridge.git@v0.1.0#subdirectory=python"
```

Add `"django_orm_bridge"` to `INSTALLED_APPS`. The management command `orm_bridge` has three
actions; each takes `--database` (default `default`), the connection used to compile
`@expression` members and, for `parity`, the rows read.

```sh
# the description of every exported model, as JSON: the only input of the generators
python manage.py orm_bridge export --output models.json
python manage.py orm_bridge export --output models.json --check   # exit 1 with a diff if it differs

# the crate of a target (`seaorm`, the target's former name, is still accepted)
python manage.py orm_bridge generate --target rust --out ../models_rs
python manage.py orm_bridge generate --target rust --out ../models_rs --check

# the Python values of the generated @shared members on every row, for the crate's parity test,
# and every row of every model in the JSON form of the models, for its serde test
python manage.py orm_bridge parity --out parity.json --rows rows.json
```

`generate` also takes `--crate-name` (the package name; by default the name in
`<out>/Cargo.toml`, or `django_models` for a new crate, so `--check` compares the generated tests,
which name the crate, with the name it was created with; a `Cargo.toml` that names no package
stops: `<out>/Cargo.toml names no package; pass --crate-name`) and `--bridge-crate` (the Cargo dependency on the support crate, default
`{ git = "https://github.com/berecik/django_orm_bridge.git", tag = "v0.1.0" }`;
pass a `path` or a `branch` to use another copy; it is written as given, and must be one line
holding a TOML inline table or a version string; one that enables the support crate's `seaorm`
feature itself gets a warning on stderr, as the crate's default build is then not database-free).
With `--check` it writes nothing and exits 1 listing `not generated: <file>`, `differs: <file>`,
`missing: <file>` and `stale: <file>` (a generated file a write would delete). Run it in CI next
to `makemigrations --check`.

The description is the same on every supported Python: a member's union annotation is written
`X | None` (`Optional[X]` included), so `export --check` does not depend on the Python version.

A file the generator would rewrite that exists without the generated header is never overwritten:
`generate` stops before writing anything with `<file> exists and is not a generated file; move it
away or delete it` (for example your own `tests/smoke.rs`).

A write reports what it keeps: `kept: src/custom/<app>/<model>.rs (its model is gone)` and
`kept: src/generated/<file> (not a generated file)`.

## The generated crate

```
Cargo.toml                    created once, yours
src/lib.rs                    generated: <app>::<model> re-exports, SCHEMA_VERSION
src/schema_version.rs         generated: the migrations the crate was made from
src/generated/<app>/<model>.rs  generated: Model, members; with seaorm relations, writes, deletes
src/custom/mod.rs             created once, yours: declare your own modules here
src/custom/<app>/<model>.rs   created once, yours: the custom file of each model
tests/serde.rs                generated: every row's JSON read as its model and written back
tests/smoke.rs                generated (seaorm): every model inserted, read, updated, deleted
tests/parity.rs               generated (seaorm): the @shared members against Python's values
```

**One struct per model.** `Model` always derives `serde::Serialize` and `serde::Deserialize`, and
derives SeaORM's `DeriveEntityModel` through `cfg_attr` with the feature:

```rust
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[cfg_attr(feature = "seaorm", derive(sea_orm::DeriveEntityModel))]
#[cfg_attr(feature = "seaorm", sea_orm(table_name = "shapes_place"))]
pub struct Model {
    #[cfg_attr(feature = "seaorm", sea_orm(primary_key))]
    pub id: i64,
    #[serde(rename = "type")]
    pub r#type: Option<String>,
    pub created_date: Option<django_orm_bridge::types::DateTime>,
    ...
}
```

The generated `Cargo.toml` has `[features] default = []` and
`seaorm = ["dep:sea-orm", "django_orm_bridge/seaorm"]`, with `sea-orm` optional: the default build
has no SeaORM, SQLx or Tokio, and builds for `wasm32-unknown-unknown`. Its one dev-dependency,
`tokio` (the runtime of the smoke and parity tests), is built by a plain `cargo test` as well:
Cargo has no optional dev-dependencies. A library build never builds it. Everything that names
SeaORM (the relations, `Related`, the write and delete functions, `<name>_expr()`) is behind
`#[cfg(feature = "seaorm")]`; the shared members (`<Model>Shared`, `Generated`) and
`SCHEMA_VERSION` are plain. The JSON form of a model: the Django field names (`type`, not
`r#type`; a relation's column as `shop_id`), dates and datetimes ISO 8601 with their offset,
decimals and UUIDs as strings, an IP address as Django holds it (`192.168.0.1`), a geometry as
`{"srid": 4326, "wkt": "POINT (19.9354 50.054)"}`, a file as its stored name, `null` for None.

A model or app whose Rust module would be `mod` (a model named `Mod`) gets the module `mod_`
(`src/generated/<app>/mod_.rs`, `models::<app>::mod_`): the file `mod.rs` is the enclosing module's
own. Two files on one path stop generation (`two files of the crate would be written to <path>`).

**The two-file rule.** A generated file starts with
`// Generated by django_orm_bridge. Do not edit; changes are overwritten.` and is rewritten on
every run; a generated file no model accounts for any more is deleted, and only files carrying
that header are ever deleted (under `src/generated/` and `tests/`; your own tests in `tests/` are
never touched). A created-once file is written only when it is missing; after that it is yours
and the generator never compares or overwrites it. Each generated model file pulls in its custom
file (`#[path = "../../custom/<app>/<model>.rs"] pub mod custom;`).

The custom file as it is created:

```rust
use super::{Model, ShopShared};

impl ShopShared for Model {}

#[cfg(feature = "seaorm")]
#[sea_orm::entity::prelude::async_trait::async_trait]
impl sea_orm::ActiveModelBehavior for super::ActiveModel {
    async fn before_save<C: sea_orm::ConnectionTrait>(mut self, _db: &C, insert: bool) -> Result<Self, sea_orm::DbErr> {
        super::apply_write_defaults(&mut self, insert);
        Ok(self)
    }
}
```

- **Override a shared member** by writing it in the `impl <Model>Shared for Model` block, e.g.
  `fn tier(&self) -> String { "mine".into() }`. The generated body stays reachable as
  `super::Generated(self).tier()`.
- **Write a native member** (`rust="native"`, below) in the same block: the trait requires it.
- **Add your own write logic** to `before_save` (or other `ActiveModelBehavior` hooks), keeping the
  `apply_write_defaults(&mut self, insert);` call.
- **A custom file created before write defaults existed** lacks them: add `apply_write_defaults` to
  its `use super::{...}` line and make the body of `before_save` call
  `apply_write_defaults(&mut self, insert);` before `Ok(self)`, as above. Without it, Rust inserts
  get none of Django's defaults or `auto_now` values.
- **A `Cargo.toml` created before the supported versions were declared** lacks
  `rust-version = "1.94"` under `[package]`; add it to get Cargo's choice of dependencies that build
  on that release.
- **A custom file or `Cargo.toml` created before the `seaorm` feature existed** names SeaORM
  unconditionally: put `#[cfg(feature = "seaorm")]` on its `use sea_orm...` lines and its
  `ActiveModelBehavior` impl (or start from the file above), and give `Cargo.toml` the
  `[features]` table above, `optional = true` on `sea-orm`, `serde = { version = "1", features =
  ["derive"] }`, and the support crate without `features = ["seaorm"]`.
- **A `Cargo.toml` created before the parity test existed** lacks exact float parsing: change its
  `serde_json` dependency to `serde_json = { version = "1.0.157", features = ["float_roundtrip"] }`.
  Without it, a float read from the parity file can be one unit in the last place off.

## Decorators

```python
from django_orm_bridge import expression, shared

class Product(models.Model):
    price_cents = models.IntegerField(default=0)

    @property
    @shared
    def tier(self) -> str:
        if self.price_cents >= 10000:
            return "premium"
        else:
            return "standard"

class Shop(models.Model):
    @expression(Count("products"))
    def product_count(self) -> int: ...

    @shared(rust="native")
    def score(self) -> float:
        ...   # anything; Rust gets its own implementation
```

A return annotation is required on every member (`<qualname>: a return type annotation is
required`). Postponed annotations (`from __future__ import annotations`, or a quoted annotation)
are evaluated in the member's module; one that cannot be stops: `<file>:<line>: the return
annotation '<text>' cannot be resolved: <error>`. `rust=` takes `"generated"` (the default) or
`"native"`; anything else raises `ValueError` when the model is defined.

### `@shared`: Python translated to Rust

The member's source is translated to an expression tree and printed as Rust. The generated body
is the default method of `<Model>Shared`; call it on a model as `shop.lon()` with the trait in
scope. Only this subset is accepted:

| Construct | Accepted |
|---|---|
| Function | a method or `@property` with `self` as the only parameter; an optional docstring |
| Return annotation | `int`, `float`, `bool`, `str`, or one of them `\| None` (`Optional[...]`) |
| Statements | `return` and `if` / `elif` / `else` that return on every path; statements after an `if` without `else` are its `else` |
| Fields | `self.<field>` of the model's own table (fields of abstract bases included, not those of a multi-table parent): integer fields (`int`), `FloatField` (`float`), `BooleanField` (`bool`), `CharField`, `TextField`, `SlugField`, `EmailField`, `URLField`, `FilePathField`, `GenericIPAddressField` (`str`); a foreign key's own column `self.<name>_id`; a point field's `.x` and `.y`; a file field's `.url` once its truthiness is checked, when the field is stored in a plain `FileSystemStorage` on `MEDIA_URL`; other field types only in a `None` test |
| Literals | `int`, `float`, `bool`, `str`, `None`; a negative number |
| Arithmetic | `+ - * / // %` on numbers (`/` always gives a float); `str + str` |
| Comparisons | one operator, no chains: `== != < <= > >=` on numbers and on strings, `== !=` on bools; `is None` / `is not None` on a nullable field (not a file field) |
| Logic | `and`, `or`, `not`; `x if c else y`; a condition may test a field's truthiness (`int`, `float`, `bool`, `str`, file) |
| Strings | f-strings with plain `{expr}` of `int`, `float`, `bool`, `str` (no `!r`, no format spec); `.lower()`, `.upper()`, `.strip()`, `.startswith(s)`, `.endswith(s)` |
| None | a nullable field must be narrowed first: `if self.f is not None`, `if self.f`, and chains of `and` / `or` narrow it |

Python's semantics are kept: `//` and `%` floor, `/` divides as floats, a float in an f-string
prints as Python's `str(float)`, truthiness is Python's, integers are `i64`, an IP address field
is the text Python holds, a file URL is `settings::media_url` joined like Django's
`FileSystemStorage.url` (set the base with `django_orm_bridge::settings::set_media_url`, Django's
`MEDIA_URL`; the default is `/media/`).

Anything else stops `export` and `generate`; nothing is approximated. The refusals, each
prefixed with `<file>:<line>: `:

- `unsupported construct: <construct>` (any construct outside the table, including an
  unsupported annotation)
- `unsupported construct: truthiness of <type> field self.<field>`
- `self.<field> can be None here; handle None first`
- `self.<field> can be empty here; check it first` (a file's `.url` without a truthiness check)
- `self.<field> is not a field of <Model>`
- `self.<field> is a relation; members that follow a relation are not translated`
- `self.<field> is a field of the parent model <app.Parent>; members that reach a parent row are not
  translated` (multi-table inheritance: the column is in the parent's table, not the child's entity)
- `self.<field>.url: the field is stored in <storage class>, whose URLs are not translated (only a
  plain FileSystemStorage on MEDIA_URL is); write the member with rust="native"` (S3 or any other
  storage, or a `FileSystemStorage` with its own `location` or `base_url`)
- `the return annotation '<text>' cannot be resolved: <error>`
- `returns <type> on some path but is annotated <type>`
- `source of <qualname> is not available: <error>`

The `rust` target can also refuse: `<app.Model>.<member>: no Rust type for the annotation <annotation>`,
`<app.Model>.<member>: no Rust type for the result type <type>`, `self.<field>: no faithful
conversion of <rust type> to a Python <type>` (a field mapped by `TYPES` to another Rust type) and
`integer literal <value> does not fit i64`.

### `@expression`: a Django expression as SQL

`@expression(<Django expression>)` makes the member a read-only value computed by the database
(reading it on a saved instance runs one query; it needs a saved row). The export compiles the
expression to SQL correlated to the model's own table, and the generated file gets

```rust
pub fn product_count_expr() -> sea_orm::sea_query::SimpleExpr  // Expr::cust(<the SQL>)
```

for select, filter and order:

```rust
use sea_orm::sea_query::ExprTrait;

let rows: Vec<(i64, i64)> = shop::Entity::find()
    .select_only()
    .column(shop::Column::Id)
    .expr(shop::product_count_expr())
    .filter(shop::product_count_expr().gt(0))
    .order_by_desc(shop::product_count_expr())
    .into_tuple()
    .all(&db)
    .await?;
```

An expression that does not compile stops the export:
`<app.Model>.<member>: cannot compile the expression to SQL: <error>`.

### `rust="native"`

`@shared(rust="native")` and `@expression(..., rust="native")` are not translated: the trait
`<Model>Shared` requires them and you write them in the custom file. A native shared member is
`fn <name>(&self) -> <type>`; a native expression is `fn <name>_expr() -> SimpleExpr` (no
`self`), declared and written under `#[cfg(feature = "seaorm")]`, and the generated file still
exposes the free function `<name>_expr()`, so callers use one spelling either way. A native expression whose SQL does not compile is accepted.

## Types and settings

| Django field | Rust type |
|---|---|
| `AutoField`, `IntegerField`, `PositiveIntegerField` | `i32` |
| `BigAutoField`, `BigIntegerField`, `PositiveBigIntegerField` | `i64` |
| `SmallAutoField`, `SmallIntegerField`, `PositiveSmallIntegerField` | `i16` |
| `CharField`, `TextField`, `FileField` (and their subclasses) | `String` |
| `BooleanField` | `bool` |
| `FloatField` | `f64` |
| `DecimalField` | `django_orm_bridge::types::Decimal` (`rust_decimal`) |
| `DateTimeField` / `DateField` / `TimeField` | `django_orm_bridge::types::{DateTime, Date, Time}` (`chrono`, a `DateTime` with its offset) |
| `UUIDField` | `django_orm_bridge::types::Uuid` |
| `JSONField` | `django_orm_bridge::types::Json` (`serde_json::Value`) |
| `BinaryField` | `Vec<u8>` |
| `GenericIPAddressField` | `django_orm_bridge::types::IpNetwork` (`ipnetwork`), JSON through `django_orm_bridge::serde_ip` |
| `GeometryField` and its subclasses (`geometry(<type>,<srid>)` and `geography(<type>,<srid>)` columns, 2D) | `django_orm_bridge::Geometry` |
| `ForeignKey`, `OneToOneField` | the type of the column it points to |

A nullable column is `Option<T>`. A field class is matched with its bases, most specific first.
A spatial column travels as EWKB: `select_as = "bytea"` and `save_as = "geometry"` (or
`"geography"` for `geography=True`), which PostGIS casts both ways. `Geometry` holds 2D geometries
of every kind (`Geometry::point(x, y, srid)`, `Geometry::from_wkt(wkt, srid)`); a column with a Z or
M coordinate (`dim=3`) stops generation (`<app.Model>.<field>: <db type> columns are not supported;
django_orm_bridge::Geometry holds 2D geometries only`), as reading it would drop the coordinate.
Field names that are Rust keywords become raw identifiers (`r#type`). An unmapped class stops:
`<app.Model>.<field>: no rust type for <class>; add it to ORM_BRIDGE['TYPES']['rust']`.

The `ORM_BRIDGE` setting:

```python
ORM_BRIDGE = {
    # app labels or app.Model labels (any case); without INCLUDE every model is exported
    "INCLUDE": ["shop", "auth.User"],
    "EXCLUDE": ["shop.Tagged"],
    # per target, a field class (dotted path) -> its Rust type, SeaORM column attributes and a sample
    # value, and optionally "serde_with", a module for #[serde(with = ...)]; "seaorm" is still read
    "TYPES": {"rust": {
        "django.db.models.DurationField": {"rust": "i64", "attrs": [], "sample": "1"},
    }},
}
```

An entry that is no installed app or model stops (`ORM_BRIDGE['INCLUDE'] names '<entry>', which
is not an installed app or model`), and so does a relation to an excluded model (`<app.Model>.<field>
points to <app.Model>, which is excluded`). Proxy models are not exported (a relation to a proxy
points to its concrete model); unmanaged ones are.

## Writes from Rust

Django fills field defaults and `auto_now` in `Model.save()`, and follows `on_delete` in Python:
the database does neither. Each generated model file has:

- **`apply_write_defaults(model, insert)`**, called by the custom file's `before_save`: on insert,
  the default of every column left `NotSet` and the `auto_now_add` timestamps (set even over a value
  given, as Django does); on every save, the `auto_now` timestamps. Defaults applied: JSON
  constants, `Decimal`, `UUID`, `date`, `time`, aware `datetime`, a 2D GEOS `Point` (one without an
  SRID takes the field's, as Django saves it), and the callables `dict`, `list`, `timezone.now`,
  `uuid.uuid4`. A default with no exact Rust form is a comment in that function: set the column
  yourself. That is another callable (a `functools.partial` too), a constant that does not fit the
  column, a naive `datetime` (its instant depends on Django's `TIME_ZONE`), an aware `time`, a
  point in another SRID (Django would transform it), another geometry, or any other object. The
  description (`export`) carries such a constant as `{"kind": "constant", "type": ..., "value":
  <text>}`, and anything else as `{"kind": "opaque", "repr": ...}`.
- **`insert_many(db, rows)`**: `Entity::insert_many` with the write defaults applied to every row.
  The rows of one call may set different columns: a column some row sets is inserted for every
  row, as NULL where a row leaves it `NotSet` and no write default fills it.
- **`update_many()`**: `Entity::update_many()` with the `auto_now` columns already set to now.
- **`delete_cascade(db, pk)`**: deletes the row as Django's `Model.delete()` does, in one
  transaction, and returns the number of rows deleted (0 when there is no row `pk`). Like Django's
  collector it finds every row first and writes after: `PROTECT` refuses the whole delete before
  anything is written (`BridgeError::Protected`); `RESTRICT` refuses unless the same delete removes
  the restricting rows; `CASCADE` deletes them in turn (each row once, cycles included);
  `SET_NULL` and `SET_DEFAULT` (a constant default) update them; `DO_NOTHING` and the
  database-level `DB_*` forms are left to the database.

## `ensure_schema`

```rust
django_orm_bridge::ensure_schema(&db, &django_models::SCHEMA_VERSION).await?;
```

Compares `django_migrations` with the migrations the crate was generated from, for the apps the
crate covers (rows of other apps are ignored): every expected migration must be applied and no
other migration of those apps may be. A squashed migration counts as applied when it is or when
everything it replaces is, and what it replaces is never unexpected. `hash` identifies the
generated list and is not compared. Errors: `BridgeError::Schema { missing, unexpected }` and
`BridgeError::NoMigrationsTable`. Call it on a connection, not inside a transaction (a missing
table aborts the transaction).

Once a squash is transitioned (the migrations it replaced deleted from the app, and its `replaces`
removed), Django ignores the rows those migrations left in `django_migrations`; `ensure_schema`
reports them as unexpected. Clear them with `python manage.py migrate <app> --prune` (or delete the rows
by app and name).

## The generated tests

`tests/serde.rs` runs in the plain build; the other two need the feature and the database of
`DATABASE_URL`: `cargo test --features seaorm`.

- **`tests/serde.rs`** reads every row of `manage.py orm_bridge parity --rows rows.json` as its
  model and writes it back, comparing the JSON exactly: `BRIDGE_ROWS_FILE=rows.json cargo test
  --test serde`. A datetime is written in Django's current time zone; a naive one (`USE_TZ =
  False`) stops `parity --rows`, as the JSON form needs an offset. It fails on a model the
  crate does not have, on a row that differs or does not read, and on a file with entries none of
  which it compared. Without `BRIDGE_ROWS_FILE` it is skipped.

- **`tests/smoke.rs`** first calls `ensure_schema`, then inserts one row of every managed model,
  parents first, from the type map's samples, reads it back and compares every column it set,
  updates one column and compares it, and deletes its rows children first through
  `delete_cascade`. It runs in a transaction with constraints checked immediately and rolls it
  back, so it leaves no rows behind even when it fails (sequences of auto-increment keys still
  advance). Unmanaged models are not inserted.
  A model that needs a row of itself, or a cycle of non-nullable relations, stops generation:
  `smoke test: cycle of required relations through <models>`.
- **`tests/parity.rs`** checks that the generated bodies compute what Python computes. Write the
  Python values with `manage.py orm_bridge parity --out parity.json` on a database with rows, then
  run `BRIDGE_PARITY_FILE=parity.json BRIDGE_MEDIA_URL=<MEDIA_URL> DATABASE_URL=<same database>
  cargo test --features seaorm --test parity`. Two integers compare as integers; any other two
  numbers compare as `f64` with `==`, so a float compares exactly (the file holds the shortest
  text of each double, read back exactly), `-0.0` equals `0.0`, and an int equals a float of the
  same value (an int beyond 2^53 is rounded to `f64` first). Infinities and NaN are written
  `{"float": "inf"}`, `{"float": "-inf"}`, `{"float": "nan"}` and compare by that text, so NaN
  equals NaN. A row on which the Python member raised `ZeroDivisionError` or `OverflowError`, the
  accepted differences below, is skipped and counted; any other exception stops `orm_bridge
  parity`, naming model, pk and member, and so does a primary key with no JSON form (only ints,
  strings and UUIDs have one). The test fails on a member the crate does not have, and on a file
  with entries none of which it compared. Without `BRIDGE_PARITY_FILE` it is skipped.

## Differences from Django

- Signals and model validation (`clean`, `full_clean`, validators) do not run for writes from Rust.
- SeaORM's own `Entity::insert_many` / `Entity::update_many` skip the write defaults; use the
  generated `insert_many` / `update_many`.
- The generated `update_many` refreshes `auto_now` columns, where Django's `QuerySet.update` does not.
- Django's implicit `""` for a non-null text field without a default is not applied: an insert
  that leaves it `NotSet` fails on the `NOT NULL` constraint.
- `DateField` / `TimeField` `auto_now(_add)` take the date or time in the process's local time
  zone (`TZ`), where Django uses its `TIME_ZONE`.
- True division (`/`) by zero gives `inf` or `NaN` where Python raises `ZeroDivisionError`; `//`
  and `%` by zero panic where Python raises.
- Integers are `i64`: arithmetic that leaves its range overflows where Python's integers grow.
  True division converts both integers to `f64` first, so above 2^53 it can differ from Python,
  which divides the exact integers, and Python raises `OverflowError` for an integer too large for
  a float where Rust's `i64` never is.
- `delete_cascade` finds the rows to follow with one `IN (...)` list per relation and step, not in
  batches as Django does: a delete that reaches more than 65,535 rows through one relation fails
  on PostgreSQL's limit of bind parameters.
- `delete_cascade` reports only the first refusal, uses one error variant
  (`BridgeError::Protected`) for both `PROTECT` and `RESTRICT`, and does not mirror signals,
  multi-table inheritance parents or generic relations.
- The key of an automatic many-to-many table (`User.groups.through`) is described as the
  migration state builds it under the current `DEFAULT_AUTO_FIELD`, which is what a migration
  creates today. A table created before that setting changed keeps its older key type; the export
  cannot see that, and the smoke test (reading the key back) fails on it.
- Setters and members that follow a relation (`self.shop.name`) are not translated; write them
  natively. So are members that read a field of a multi-table parent (a child inherits them: override
  them in the child with `@shared(rust="native")`), and `.url` of a file field on a storage other
  than the plain `FileSystemStorage`.
- Geometry is 2D; columns with a third coordinate stop generation.

## Adding a target

A target is a package `django_orm_bridge/targets/<name>/` whose module exposes `target`, an
instance of `django_orm_bridge.targets.Target`: its `render(description, crate_name,
bridge_crate)` returns a `django_orm_bridge.generate.Rendered` (files rewritten every run, and
files created once). Its templates live in `django_orm_bridge/templates/orm_bridge/<name>/`, and a
project overrides one by putting a template of the same name in its own templates. `generate
--target <name>` then works with the same two-file rule.

## Developing

```sh
docker compose up -d db                     # PostGIS on 127.0.0.1:5444
cd python && uv run pytest -W error         # -m "not rust" skips the tests that run Cargo
cd rust && cargo test --no-default-features && cargo test --features seaorm
cd rust && cargo check --target wasm32-unknown-unknown --no-default-features
```

The example project (`python/tests/example/`) reads its database from `BRIDGE_DB_HOST`,
`BRIDGE_DB_PORT`, `BRIDGE_DB_NAME`, `BRIDGE_DB_USER` and `BRIDGE_DB_PASSWORD`; the support crate's
tests from `BRIDGE_DATABASE_URL`. `tests/test_e2e.py` generates the example crate, fills a fresh
database through the Django ORM, writes the parity and rows files and runs the crate's tests with
`tests/e2e/*.rs` added, in three builds: plain (`cargo test`, only the serde test has tests), with `--features
seaorm` against the database (smoke, parity and `tests/e2e/*.rs`), and `cargo check --target
wasm32-unknown-unknown` (needs `rustup target add wasm32-unknown-unknown`).
