# django_orm_bridge

Code for other ORMs, generated from Django models. Today there is one target, `rust`: a crate
with one struct per Django model, in two builds.

- **Plain** (the default): the models as serialisable data (serde, in the JSON form below), each
  with its interface trait, metadata and typed field handles, their `@shared` members, the SQL of
  their `@expression` members as constants, and the migrations they were generated from. No database crate: it builds for `wasm32-unknown-unknown`, so the same
  models serve a browser or any other Rust that only reads and writes JSON.
- **`seaorm`** (the crate's feature): the same structs are also
  [SeaORM](https://www.sea-ql.org/SeaORM/) entities, with relations, Django's write-time defaults,
  `on_delete` and the schema check against the database.

Under both lies the support crate `django_orm_bridge` (`rust/`), with the same two builds.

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
pip install django-orm-bridge        # or: uv add django-orm-bridge
```

The package is on [PyPI](https://pypi.org/project/django-orm-bridge/) and the support crate on
[crates.io](https://crates.io/crates/django_orm_bridge) ([docs.rs](https://docs.rs/django_orm_bridge)).
Coding agents: see [AGENTS.md](AGENTS.md); Claude Code users can install the skill with
`/plugin marketplace add berecik/django_orm_bridge` and
`/plugin install django-orm-bridge@django-orm-bridge`.

Add `"django_orm_bridge"` to `INSTALLED_APPS`. The management command `orm_bridge` has four
actions; each takes `--database` (default `default`), the connection used to compile
`@expression` members and, for `parity`, the rows read.

```sh
# the description of every exported model, as JSON: the only input of the generators
python manage.py orm_bridge export --output models.json
python manage.py orm_bridge export --output models.json --check   # exit 1 with a diff if it differs

# the crate of a target
python manage.py orm_bridge generate --target rust --out ../models_rs
python manage.py orm_bridge generate --target rust --out ../models_rs --check

# the Python values of the generated @shared members on every row, for the crate's parity test,
# and every row of every model in the JSON form of the models, for its serde test
python manage.py orm_bridge parity --out parity.json --rows rows.json

# what the tool makes of a model or a member, without generating a crate (exit 1 on a refusal)
python manage.py orm_bridge explain shop.Product.tier
python manage.py orm_bridge explain shop.Product --format json
```

`explain <app.Model>.<member>` prints the member's kind (`shared`, `expression`, `native`) and, for
`@shared`, the Rust method as it would be generated, for `@expression` its SQL, or the refusal
exactly as `export` reports it; `explain <app.Model>` prints its fields (Rust type and JSON kind),
relations and members, one line each. `--format json` gives the same as a JSON object with stable
keys (a member: `model`, `member`, `kind`, `decorator`, `rust`, `sql`, `refused`; a model: `model`,
`table`, `exported`, `fields`, `relations`, `members`).

`export --check` and `generate --check` take `--format json` too: on a failure they print a JSON
object listing the files by kind, `{"differs": [...], "missing": [...], "stale": [...],
"not_generated": [...]}` (`generate` adds `"refused"`: what `Cargo.toml` lacks), and exit 1;
without the flag the text form is unchanged.

`generate` also takes `--crate-name` (the package name; by default the name in
`<out>/Cargo.toml`, or `django_models` for a new crate, so `--check` compares the generated tests,
which name the crate, with the name it was created with; a `Cargo.toml` that names no package
stops: `<out>/Cargo.toml names no package; pass --crate-name`) and `--bridge-crate` (the Cargo dependency on the support crate, default
`"0.3"`, the release on crates.io;
pass a `path` or a `git` table to use another copy; it is written as given, and must be one line
holding a TOML inline table or a version string; one that enables the support crate's `seaorm`
feature itself gets a warning on stderr, as the crate's default build is then not database-free).
With `--check` it writes nothing and exits 1 listing (on stderr) `not generated: <file>`,
`differs: <file>`, `missing: <file>`, `stale: <file>` (a generated file a write would delete) and
what an existing `Cargo.toml` lacks (see "Upgrading from 0.1"). Run it in CI next to
`makemigrations --check`.

`--target seaorm`, the target's name in 0.1, still works and says
`the target "seaorm" is now "rust" (SeaORM is its feature "seaorm"); this name goes away in 0.3`.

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
AGENTS.md                     created once, yours: the rules of the crate for coding agents
src/lib.rs                    generated: <app>::<model> re-exports, SCHEMA_VERSION
src/schema_version.rs         generated: the migrations the crate was made from
src/generated/<app>/<model>.rs  generated: Model, its interface, metadata, field handles, members;
                              with seaorm relations, writes, deletes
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
has no SeaORM, SQLx or Tokio. Everything that names SeaORM (the relations, `Related`, the write
and delete functions, `<name>_expr()`) is behind `#[cfg(feature = "seaorm")]`; the interface
(`<Model>Like`), the metadata (`BridgeModel`) and the handles (`fields`), the shared members
(`<Model>Shared`, `Generated`), the `<NAME>_SQL` constants and `SCHEMA_VERSION` are plain. Its one
dev-dependency, `tokio` (the runtime of the smoke and parity tests), is built by a plain
`cargo test` as well, as Cargo has no optional dev-dependencies; a library build, the WASM one
included, never builds it. A crate that uses the models with a database asks for the feature:

```toml
django_models = { path = "../models_rs", features = ["seaorm"] }
```

**The JSON form of a model** (serde, in both builds): its keys are the struct's field names, which
are Django's `attname`s, as `Model.objects.values()` has them: a foreign key is `shop_id`, a keyword
is itself (`type`, not `r#type`). Its values:

| Field kind | JSON |
|---|---|
| integers, `FloatField`, `BooleanField`, text | a number, a boolean, a string |
| `DecimalField` | a string at the column's `decimal_places` (`"0.00"`, `"10.50"`), never a number or an exponent |
| `DateTimeField` | ISO 8601 with a numeric offset, `+00:00` for UTC (`"2026-12-14T10:00:00.120000+01:00"`, `"2026-12-14T20:23:07+00:00"`) |
| `DateField` / `TimeField` | `"2026-12-14"` / `"10:00:00.000005"` |
| `UUIDField` | a string |
| `JSONField` | the value itself |
| `BinaryField` | an array of bytes |
| `GenericIPAddressField` | the address, as Django holds it (`"192.168.0.1"`) |
| `FileField`, `ImageField` | the stored name |
| geometry | `{"srid": 4326, "wkt": "POINT (19.9354 50.054)"}` |
| None | `null` |

Datetimes and times are written as Python's `isoformat()` writes them: microseconds as six
digits when there are some, none when there are not, and a datetime's offset as `+hh:mm`, never
`Z` (chrono's own serde would write `Z` and three-digit fractions, so the generated fields use
`django_orm_bridge::serde_datetime` and `serde_time`; reading accepts `Z` and any fraction).
`parity --rows` writes the same text, so a row of Django's JSON reads into the struct and writes
back unchanged (`tests/serde.rs`). Decimals go through `django_orm_bridge::serde_decimal` at the
column's scale, so they stay strings whatever features other crates enable in `rust_decimal`.

What is guaranteed: **JSON text** is identical for Django-written JSON read into a model and
written back. A row **read from the database through SeaORM** equals Django's row **as a value**:
the structs compare equal, decimals are written at the column's scale as Django writes them (a
zero, which the database returns as `0`, too), and a datetime is the same instant but comes back
from `timestamptz` at UTC, so its text has `+00:00` where Django's has the current time zone's
offset. Compare datetimes as instants, not as text.

### Building for WebAssembly

```sh
rustup target add wasm32-unknown-unknown
cargo check --target wasm32-unknown-unknown      # the plain build: no feature
```

The support crate's plain build pulls in chrono, rust_decimal, uuid (with `js` on wasm32),
ipnetwork, geo-types, geozero (WKT and WKB only), serde, serde_json and thiserror; nothing that needs a socket, a clock or
threads. The `seaorm` feature does not build for wasm32.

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
  `super::Generated(self).tier()`. The override is `Model`'s only: another implementation of the
  interface (below) keeps the generated body unless its own impl overrides it.
- **Write a native member** (`rust="native"`, below) in the same block: the trait requires it.
- **Add your own write logic** to `before_save` (or other `ActiveModelBehavior` hooks), keeping the
  `super::apply_write_defaults(&mut self, insert);` call, and anything else that names SeaORM under
  `#[cfg(feature = "seaorm")]`, so the plain build still builds.

### The interface of a model, its metadata and field handles

Next to `Model`, each generated file has three plain items (no feature, WASM included).

**The interface trait `<Model>Like`**: one accessor per field, named as the struct's field
(`r#type` for a keyword), returning a copy of a `Copy` value (integers, floats, bools, decimals,
datetimes, dates, times, UUIDs, addresses), `&str` for text, `&[u8]` for bytes and a borrow of
anything else (`&Geometry`, `&Json`), each in an `Option` when the field is nullable. `Model`
implements it. An implementer returns borrows of the crate's own types, so a source that decodes
lazily (a remote handle, a JSON row) keeps the decoded values in itself and lends them out.

A field named like a method `Model` already has (from its derives, std's blanket impls,
`BridgeModel` or, with `seaorm`, SeaORM's model traits: `clone`, `clone_from`, `clone_into`, `eq`,
`ne`, `fmt`, `to_owned`, `to_string`, `serialize`, `deserialize`, `into`, `try_into`, `from`,
`try_from`, `type_id`, `borrow`, `borrow_mut`, `as_ref`, `as_mut`, `hash`, `cmp`, `partial_cmp`,
`default`, `pk`, `field_meta`, `relation_meta`, `expression_meta`, `get`, `set`, `try_get`,
`find_related`, `find_linked`, `into_active_model`, `delete`, `try_into_model`) would make
`model.clone()` ambiguous or silently shadowed, so its accessor takes a trailing `_`
(`fn clone_(&self)`, with a doc comment naming the field); the struct field, the JSON key, the
metadata and the `fields::` handle keep the Django name. A shared member of such a name gets the
same `_` (`fn default_(&self)`), in its trait and in `Generated`, so a native one is written under
that name in the custom file. Django refuses field names ending in `_`, so none collides. The generated bodies of the `@shared` members are the default methods of
`<Model>Shared: <Model>Like`, written against the accessors (`self.title()`, not `self.title`),
so they run on **any** implementation of the interface: a remote handle, a cached row, a test
double. There is no blanket implementation; each type opts in with its own impl, where it may
override members for itself (as the custom file does for `Model`) and must write the native ones:

```rust
use models::shop::product::{ProductLike, ProductShared};

struct ProductRow(serde_json::Value);    // a row held otherwise

impl ProductLike for ProductRow {
    fn id(&self) -> i64 { self.0["id"].as_i64().unwrap() }
    fn shop_id(&self) -> i64 { self.0["shop_id"].as_i64().unwrap() }
    fn title(&self) -> &str { self.0["title"].as_str().unwrap() }
    fn price_cents(&self) -> i32 { self.0["price_cents"].as_i64().unwrap() as i32 }
    fn note(&self) -> Option<&str> { self.0["note"].as_str() }
}

impl ProductShared for ProductRow {}     // the generated members, as on Model

// ProductRow(json).label() runs the code of model.label(), with another `self`
```

`Generated(x)` gives the generated body of a member on any implementation `x`, whatever that
implementation overrides (`Generated(&row).tier()`); it is `Generated<'_, Model>` when not named,
as in 0.2. A native member written in the custom file may read `Model`'s fields directly or
through the accessors; one that should run on other implementations too uses the accessors.

**The metadata**: `Model` implements `django_orm_bridge::BridgeModel`: `LABEL`
(`"shop.Product"`), `TABLE`, `PK` (the key's field name), `FIELDS` (each field's name, column,
`FieldKind` and nullability, in the struct's order), `RELATIONS` (each forward, reverse and
many-to-many relation: its kind, target label, the fields and columns it matches, and for a
many-to-many the through table and its two columns), `type Pk` and `fn pk(&self)`. `FieldKind`
follows the table of the JSON form above (`Decimal { scale }`, `Geometry { geography, srid }`;
`Other` for a class the project maps itself).

**The field handles**: the module `fields` has a `Field<Model, T>` per field, `T` the struct
field's type (`fields::TITLE: Field<Model, String>`, `fields::NOTE: Field<Model, Option<String>>`),
and a `Rel<Model, Target>` per relation (`product::fields::SHOP: Rel<product::Model,
shop::Model>`, `shop::fields::PRODUCTS`, `shop::fields::CATEGORIES`). Their names are the Django
names in upper snake case (`logoUrl` is `LOGO_URL`, `type` is `TYPE`); a name already taken gets
`_` appended, fields first, so a relation yields to a field. A handle is `Copy`, holds the name
only and gives its metadata with `.meta()`; queries are built from them.

### Queries

`django_orm_bridge::Query<M>` is a Django queryset as data: a condition, an ordering, a slice,
`distinct` and `none()`. A store runs it (see "Stores"); it is plain, so it builds for
WebAssembly. It is built from the field handles:

```rust
use models::shop::{product, shop};
use django_orm_bridge::{Geometry, Query};

let here = Geometry::point(19.9354, 50.054, 4326);
let q = Query::<shop::Model>::all()
    .filter(shop::fields::PRODUCTS.via(product::fields::TITLE.icontains("tea")))?
    .exclude(shop::fields::TYPE.isnull(true))?
    .filter(shop::fields::LOCATION.dwithin(here.clone(), 500.0) | shop::fields::NAME.startswith("The"))?
    .order_by([shop::fields::LOCATION.distance_to(here).asc(), shop::fields::NAME.desc()])?
    .slice(0, Some(20));
```

| Builder | On | Django |
|---|---|---|
| `exact(v)`, `is_in([..])` | every field but a geometry | `f=v`, `f__in=[..]` |
| `iexact`, `contains`, `icontains`, `startswith`, `istartswith`, `endswith`, `iendswith` | text fields (`String`) | `f__icontains=v`... |
| `gt`, `gte`, `lt`, `lte`, `range(a, b)` | numbers, decimals, dates, times, datetimes, text, UUIDs | `f__gt=v`, `f__range=(a, b)` |
| `isnull(bool)` | every field | `f__isnull=True` |
| `dwithin(point, metres)`, `distance_lte(point, metres)` | geometry fields | `f__dwithin=(p, D(m=..))` |
| `asc()`, `desc()`, `distance_to(point).asc()` | fields, geometry fields | `order_by("f")`, `"-f"`, `Distance("f", p)` |
| `REL.via(cond)` | a relation handle, `cond` on the related model's own fields | `rel__f__...` |
| `REL.exists()`, `REL.is_empty()` | a relation handle | `rel__isnull=False` (distinct), `rel__isnull=True` |
| `a & b`, `a \| b`, `!a` | conditions | `Q(a) & Q(b)`, `\|`, `~` |

The `@expression` members have typed handles too, in the module `expressions` next to `fields`
(`shop::expressions::PRODUCT_COUNT: Expression<shop::Model, i64>`), with the lookups of their kind
and `asc()`/`desc()`; a member whose annotation is not `int`, `float`, `bool` or `str` (or one of
them `| None`) has none.

A builder takes exactly the field's own value type (`&str` too for text; nothing else converts, so
`STOCK.exact(true)` does not compile and an integer literal takes the field's width), and
writes it in the JSON form of the field, as the model writes it (a decimal at the field's scale
or with its own places when it has more: a lookup value is never rounded; a datetime with its
offset); a nullable field's lookups take the inner type, and None is asked with
`isnull(true)` (Django turns `f=None` into that; here `exact(None)` does not compile, and a JSON
field's `exact(Value::Null)` gives `isnull(true)`). A condition fits
only a query of its own model, a text lookup only a text field, and a condition across a relation
cannot cross another one: all three are compile errors. `REL.via(a & b)` asks for one related row
meeting both; `REL.via(a) & REL.via(b)` lets two different rows meet them, as Django's
`filter(rel__a).filter(rel__b)` across a multi-valued relation; `!REL.via(a)` is Django's
`exclude(rel__a)`: no related row meets `a`.

The methods are Django's, with its rules (checked against Django by `tests/test_query_rules.py`):
`filter` twice is an `and` (`filter(a).filter(b)` and `filter(a & b)` are the same query, the same
JSON), `exclude(c)` is `filter(!c)`, `order_by` replaces the order and `order_by([])` removes even
`Meta.ordering`, `reverse()` flips whatever ordering applies (an unordered query stays unordered),
slices compose (`[5:][:3]` is offset 5, limit 3; an empty slice makes the query empty), and
`filter`, `exclude`, `order_by`, `reverse` and `distinct` on a sliced query are errors with
Django's message.

**Geography.** `dwithin`, `distance_lte` and `distance_to` take a point in SRID 4326 and metres,
and apply only to a geography field or a geometry field in SRID 4326 (on a projected field they
are an error). On a `geography` column the distance is on the WGS84 spheroid (PostGIS geography);
on a geometry column in SRID 4326 on a sphere of radius 6371008.8 m (`ST_DistanceSphere`, which
Django's distance lookups use there). `dwithin` in metres on a geometry column is an extension:
Django refuses it. The in-memory store computes on the sphere for both: on a geography column it
can differ from the SQL store by up to about 0.5 % near a threshold.

**What a store implements** (the full contract is the documentation of `django_orm_bridge::query`):
a lookup on a NULL field is false and its negation true (Django's two-valued `exclude`), while a
lookup on a NULL `@expression` member is unknown, through `not`/`and`/`or` as in SQL (Django leaves
annotations three-valued, so `exclude(member=x)` drops the rows where it is NULL); `in []`
matches nothing and a `null` in an `in` list is refused (Django drops it from a filter but not
under `exclude`: see the table below); text `exact` is a binary comparison; the case-insensitive
lookups compare as Django does on PostgreSQL, `UPPER(a)` with `UPPER(b)`, by Unicode's simple
upper-case mapping (`UnicodeData.txt`, Unicode 17.0 as in the Rust toolchain; a SQL store by the
database's locale and C library: an older library's Unicode tables differ on recently added
letters, and with an ICU collation `upper('ß')` is `SS`); `contains`/`startswith`/`endswith`
take `%`, `_` and `\` literally; datetimes compare as instants, decimals as numbers (never
rounded to the field's scale; beyond 28 significant digits refused), `-0.0` equals `0.0`, a JSON
field's `exact` as `jsonb` does (`1` equals `1.0`); `range`, `dwithin` and `distance_lte` are
inclusive. Ordering: values by kind, booleans `false` first, UUIDs by their text; an address,
JSON, a geometry, bytes or a project type cannot be an ordering key; NULLs come last ascending
and first descending, and every store orders by the primary key last, so ties and an unordered
slice come in one order;
`get`, `count` and `exists` of an unsliced query do not order (as Django), so a `Meta.ordering`
that is not carried does not stop them. A `via` is existential: a row comes once, `distinct()`
changes nothing, and **`count()` across a multi-valued relation is Django's
`distinct().count()`**; a row with no related row meets no `via`. Text ordering and `gt`/`lt` on
text follow the store's collation (the database's, or code point order in memory), **which can
differ**. A store calls `query.check()` before it runs a typed query: a value no builder should
give (a non-finite float, a point in another SRID, a NUL character in text) is refused there.

**Limits**, the same for every store (`QueryError::TooLarge`): at most 1 000 condition nodes
(`MAX_NODES`; an `in` list is one), nested at most 32 deep (`MAX_DEPTH`), an `in` list of at most
100 000 values (`MAX_IN`), at most 1 000 ordering keys, an offset and a limit at most 2^63-1. A
store that holds only part of the rows (a cache) answers `StoreError::NotCached`, naming the
model, when a relation step or a cascade needs every row of a model it does not hold
(`MemoryStore::mark_complete::<M>()` says it holds them all; `mark_all_complete()` after loading a
whole `parity --rows`).

**Django's lookups across a relation, as conditions** (Django joins with a LEFT JOIN, where a
missing related row can match, and splits a negated lookup across a multi-valued relation into
subqueries; checked against Django by the end-to-end test):

| Django | Condition |
|---|---|
| `filter(rel__f=v)` | `REL.via(F.exact(v))` |
| `filter(rel__a=x, rel__b=y)`, one call, multi-valued `rel` | `REL.via(A.exact(x) & B.exact(y))`: one related row meets both |
| `filter(rel__a=x).filter(rel__b=y)` | `REL.via(A.exact(x)) & REL.via(B.exact(y))` |
| `filter(rel__f__isnull=True)` | `REL.via(F.isnull(true)) \| REL.is_empty()` |
| `filter(rel__isnull=True)` | `REL.is_empty()` (a forward key: also its column `isnull(true)`) |
| `filter(rel__isnull=False)` | `REL.exists()` |
| `exclude(rel__f=v)` | `!REL.via(F.exact(v))` |
| `exclude(rel__a=x, rel__b=y)`, multi-valued `rel` | `!(REL.via(A.exact(x)) & REL.via(B.exact(y)))`, not `!REL.via(A & B)` |
| `filter(f__in=[None, a])` | `F.is_in([a])` (Django drops the None) |
| `exclude(f__in=[None, a])` | `!(F.is_in([a]) \| F.isnull(true))` (Django: `NOT (f IN (a) OR f IS NULL)`) |
| `exclude(f__in=[None])` | `!F.isnull(true)` |

A Django queryset across a multi-valued relation repeats a row per matching related row unless it
is `distinct()`; the stores answer as its `distinct()` form, so code translated from Django should
be `.distinct()` there (the translator of shared members will refuse it otherwise).

**`Meta.ordering`** is carried as `BridgeModel::ORDERING` when it names the model's own plain fields
(`["maybe", "-value"]`); otherwise (a relation path, a relation, an expression, `"?"`) it is
`DefaultOrdering::NotCarried(<why>)` and a query that relies on it, unordered and not
`order_by([])`, is refused with that reason rather than ordered otherwise.

**The JSON form** (`serde`) is a wire format and a cache key: its keys come in a fixed order, every
part is optional and left out at its default (`Model.objects.all()` is `{}`, so a part a later
version adds does not change existing JSON), and an unknown key or lookup is an error. Fields, relations and members are named as text, so a
server reads it as a `RawQuery` with no model type and checks it against a model with
`raw.validate::<M>()`, which names the unknown field, relation or member, the lookup that does
not apply to a field's kind, or the value that is not of the field's kind
(`shop.Product.stock: the lookup icontains does not apply to a Int { bits: 32 } value`), or a
value out of an integer's width; deserialising a `Query<M>` validates it. `validate` and
`canonical()` give the canonical form a cache key is made from: an empty query is just
`{"empty": true}`, groups of one and double negations are folded, nested groups flattened, values
written one way per kind (a datetime at UTC, a decimal at the field's scale or its own when it has
more places, a float as a float). `{"via": {"relation": ..., "cond":
"all"}}` is `REL.exists()`.
The order of an `and`'s operands, and equivalent conditions written differently, are not
normalised. A condition or an ordering may name an `@expression` member
(`{"member": {"name": "product_count", "op": "gt", "value": 0}}`), described by the model's
`BridgeModel::EXPRESSIONS`.

```json
{"filter":{"lookup":{"field":"stock","op":"gt","value":1}},"limit":10}
```

### Using the models like Django

Every generated model has Django's interface over a **store** (below), the same in the service,
in WebAssembly and offline:

```rust
use models::shop::{product, shop::{self, ShopLike}};
use django_orm_bridge::MemoryStore;

let store = MemoryStore::new(models::registry());   // or SeaOrmStore::new(db) with the feature seaorm
let cheap = shop::Model::objects(&store)
    .filter(shop::fields::PRODUCTS.via(product::fields::PRICE_CENTS.lt(500)))
    .order_by([shop::fields::NAME.asc()])
    .to_vec()
    .await?;
let first = &cheap[0];
let products = first.products(&store).count().await?;          // a reverse relation: a queryset
let owner = first.owner(&store).await?;                          // a forward one: the row (Option if nullable)
let made = product::Model::objects(&store)
    .create(product::New { id: None, shop_id: first.id, title: "Tea".into(), price_cents: Some(250), note: None })
    .await?;
```

- `Model::objects(&store)` is a `QuerySet`: the lazy methods of `Query` (`filter`, `exclude`,
  `order_by`, `reverse`, `distinct`, `slice`, `none`) chain as Django's; what Django refuses (a
  filter on a sliced queryset) is kept and returned by the evaluating call: `to_vec`, `count`,
  `exists`, `get(q)` (`one()` without a condition), `first`, `last`, `values_list(field)`, and the
  writes `create(new)`, `update(changes)` and `delete()`. A queryset's `update` and `delete` are
  refused on a slice, with Django's messages; `update` sets no `auto_now` field (Django's
  `QuerySet.update()` does not; `model.save()` does), and `delete` collects every row in one
  collector, as Django's `QuerySet.delete()` (a `RESTRICT` is lifted when the restricting row goes
  in the same delete). `count()` across a multi-valued relation counts each row once.
  `get` fails with `StoreError::DoesNotExist` or `MultipleObjectsReturned { at_least: 2 }` (it asks
  for two rows). `first()` and `last()` follow Django: the queryset's order (its own or
  `Meta.ordering`), else the key; `last()` reverses an ordered queryset.
- **Relations** are methods of the interface `<Model>Like`, with default bodies built from the
  field accessors, so every implementation of the interface has them: a forward or reverse
  one-to-one relation is a future of the related row (`Option` when the key is nullable;
  `DoesNotExist` when it points to nothing; read with the store's `get` when the key points to the
  target's primary key), a reverse or many-to-many relation a `QuerySet`. A
  many-to-many relation whose other side has no name for it (`related_name="+"`) gives a queryset
  that fails with `StoreError::Refused` when evaluated. Their names follow the accessor rule above.
- `model.save(&store)` writes the whole row (inserting it when its key is new),
  `model.delete(&store)` deletes as Django does (`on_delete`, from `RelationMeta`), and
  `model.refresh_from_db(&store)` reads it again. With the `seaorm` feature these inherent methods
  shadow SeaORM's `ModelTrait::delete` on `Model`: call that one as `ModelTrait::delete(model, &db)`.
  A bare `DatabaseConnection` is no store (`SeaOrmStore` wraps it), so `model.delete(&db)` does not
  compile rather than delete with the other semantics. They are inherent methods of `Model`: a
  shared member written against `<Model>Like` cannot call them yet.
- `New` (to insert): the fields without a default plain, the others `Option` (None: not given).
  `Changes` (to update): every field but the primary key `Option` (None: unchanged), a nullable one
  `Option<Option<T>>` (`Some(None)`: set NULL); `Changes::default()` changes nothing. A row's key
  is not changed: `Changes` has no key field (JSON naming one is an error), and a store refuses a
  key change (`Refused`: insert a new row and delete the old one). Both serialise in the JSON form of
  the model, leaving out what is not given.
- `StoreError`: `DoesNotExist`, `MultipleObjectsReturned`, `Backend`, `Conflict` (a unique
  constraint, the key included: a conflict, not a failure), `ForeignKey` (a key pointing to no
  row; with Django's deferred keys, at commit), `Refused` (a protected row, a write the store
  cannot apply, a key change), `NotCached` (an `@expression` value, or every row of a model, that
  the store does not hold), `Query` (a query that does not fit the model, a `Meta.ordering` not
  carried, what Django refuses on a slice, a query beyond the limits), and, reserved for the remote
  and offline stores, `Unavailable` (the store cannot be reached) and `Stale { model, pk }` (a
  write based on an outdated row).

### Stores

`django_orm_bridge::Store` is the trait every store implements: `get`, `list`, `count`, `insert`,
`update`, `save`, `delete` and `expression_values`, each generic over the model, and the bulk
`update_where(query, changes)` and `delete_where(query)`, whose default bodies go row by row
through the others (so a store need not write them; the SQL store makes them one statement and one
transaction). Each write is a Django operation: `insert` is `objects.create` (a SQL store applies
the defaults, `auto_now_add` and `auto_now`); `save` is `save()` (`auto_now` set); `update(pk,
changes)` is `save(update_fields=...)` (`auto_now` set; no changes, nothing written);
`update_where` is `QuerySet.update` (no `auto_now`, no defaults; no changes: 0, nothing touched);
`delete`/`delete_where` are `delete()` and return `Deleted { total, by_model }`, Django's `(total,
{label: n})`. `update_where` and `delete_where` refuse a sliced query with Django's messages.
`MemoryStore` has no clock and no defaults: it applies none of them (a cache in front of a server
gets those values from the server's answer). They return
futures that are `Send` except on `wasm32` (`MaybeSend`), so code generic over `S: Store` can be
spawned on a multi-threaded Tokio runtime and still builds for the browser; an implementation
writes them as `async fn`. A store implements the query contract of `django_orm_bridge::query`
(summarised under "Queries") and calls `query.check()` first.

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
one: `NotCached`). It applies no defaults: a field `New` leaves out is NULL when the field is
nullable, an integer key is the largest one plus 1, anything else missing is refused (the SQL
store applies Django's defaults). `delete` follows `on_delete`: CASCADE, PROTECT (refused even when
the same delete would remove the protecting row), RESTRICT (refused unless that row goes too),
SET_NULL, SET_DEFAULT (with a constant default), DO_NOTHING; the database-level forms likewise.
The end-to-end test runs a list of Django querysets on the example apps against it and against the
SQL store, and compares what Django answered: the pks and their order, `count`, `exists`,
`first`, `last`, `get` and its errors, `values_list` and the number of rows a `delete` removes
(`tests/e2e/queries.py`).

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

**Known limits** (for later versions): `MemoryStore` checks no foreign key on a write (the SQL
store gets the database's error); stores read and write whole rows only (a remote store that hides
a column has no partial form yet), and keys `MemoryStore` assigns offline (the largest plus one)
will collide with keys the server assigns.

**Planned additions** (additive, so not breaking): an atomic batch of write operations on the
`Store` trait (with a default that runs them in sequence), idempotency keys and row versions on
writes (for retries and offline `save`), and subscriptions as a separate trait (`WatchStore:
Store`), keyed by the canonical query.

## Cookbook

Recipes, each as numbered commands with what to expect. `<crate>` is the generated crate's
directory; the commands run in the Django project unless they start with `cargo`.

**Add a shared property.**
1. Mark it on the Django model: `@property` then `@shared` on a method with a return annotation.
2. `python manage.py orm_bridge explain app.Model.name`: prints `app.Model.name: shared` and the Rust
   method, or `refused: <why>` (exit 1): rewrite it inside the subset ("Decorators").
3. `python manage.py orm_bridge generate --target rust --out <crate>`: the model's generated file
   gains the method in `<Model>Shared`.
4. `python manage.py orm_bridge parity --out parity.json --rows rows.json`, then in `<crate>`
   `BRIDGE_PARITY_FILE=parity.json DATABASE_URL=... cargo test --features seaorm`:
   `parity: compared N values` (Rust gives what Python gave on every row).

**Add an expression member.**
1. `@expression(<Django expression>)` on a method with a return annotation and body `...`.
2. `orm_bridge explain app.Model.name`: prints its SQL.
3. `generate`: the file gains `<NAME>_SQL`, `<name>_expr()` (seaorm) and a typed handle
   `expressions::<NAME>`; `Model::objects(&store).filter(expressions::NAME.gt(0))` works on the SQL
   store (`MemoryStore` reads values you load with `load_expression_values`).

**Share logic the subset cannot express.**
1. `@shared(rust="native")` (or `@expression(..., rust="native")`).
2. `generate`: `<Model>Shared` declares the method; the crate does not build until you write it.
3. Write it in `src/custom/<app>/<model>.rs`, inside `impl <Model>Shared for Model { ... }`.
4. `cargo test`, `cargo test --features seaorm`, `cargo check --target wasm32-unknown-unknown`.

**Add a model or a field.**
1. Change the Django model, `python manage.py makemigrations`, `migrate`.
2. `generate`: new or changed files under `src/generated/`, a new custom file for a new model,
   `SCHEMA_VERSION` updated.
3. Commit the migration and the generated files together; `generate --check` in CI keeps them so.

**Query from Rust like Django.**
1. `Model::objects(&store).filter(fields::TITLE.icontains("tea")).exclude(fields::NOTE.isnull(true))
   .order_by([fields::ID.desc()]).slice(0, Some(20)).to_vec().await?`.
2. Relations: `shop.products(&store)` (a queryset), `product.shop(&store).await?` (the row);
   conditions across a relation with `fields::PRODUCTS.via(...)`, `.exists()`, `.is_empty()`; a
   Django lookup across a relation maps by the table under "Queries".
3. Writes: `objects(&store).create(New {..})`, `.filter(..).update(Changes {..})` (one statement),
   `.filter(..).delete()` (`on_delete` followed), `model.save(&store)`.

**Use the crate in a service with SeaORM.**
1. Depend on the crate with `features = ["seaorm"]`.
2. At start-up: `ensure_schema(&db, &<crate>::SCHEMA_VERSION).await?` (refuses a database whose
   migrations differ), then `let store = SeaOrmStore::new(db)`.
3. Several writes atomically: `let tx = store.begin().await?; ...; tx.commit().await?`.
4. SeaORM code still has the connection: `store.connection()`.

**Use it without a database.**
1. Depend on the crate without features (it builds for `wasm32-unknown-unknown`).
2. `let store = MemoryStore::new(<crate>::registry()); store.load_json("app.Model", rows)?;`
3. The same queryset code as on the server; `cargo check --target wasm32-unknown-unknown`.

**Fix a failing `generate --check` in CI.**
1. Run `generate --check --format json` locally: the files by kind.
2. `differs`/`missing`/`stale`: a model, migration or member changed without regenerating: run
   `generate`, review the diff, commit it with the Django change. `not_generated`: a file of yours
   sits where the tool writes: move it under `src/custom/`. `refused`: fix `Cargo.toml` as it says.

**Upgrade from 0.2.** Follow "Upgrading from 0.2" below, step by step.

## Upgrading from 0.2

1. **Install 0.3** (`pip install -U django-orm-bridge`) and move the crate's dependency to
   `django_orm_bridge = "0.3"` in its `Cargo.toml` (created once: the generator does not edit it).
2. **Export again** if you keep a description file: 0.3 reads description format 2 and refuses
   one written by 0.2 (`the description has format 1 ...`); `export --check` reports the
   difference once. `generate` describes the models live and is not affected.
3. **Generate.** New: the interface, metadata, handles, `objects`, `New`/`Changes`, the
   `SeaOrmModel` impl and a created-once `AGENTS.md` (`generate --check` reports `missing:
   AGENTS.md` until you generate once). Custom files written by 0.2 keep compiling unchanged.
4. **Fix what the compiler names**, each with its exact fix:
   - An accessor or member whose name `Model` already has (`clone`, `get`, `delete`, `objects`,
     `save`, `refresh_from_db`, ... ; the list is `TAKEN_METHODS`) is generated with a trailing
     `_` (`m.get_()`); rename a native member of such a name in the custom file the same way.
   - With `seaorm`, the inherent `Model::delete`, `save`, `objects` and `refresh_from_db` take a
     store and shadow SeaORM's `ModelTrait::delete` (and the like): write
     `ModelTrait::delete(model, &db)` (`use sea_orm::ModelTrait`) for SeaORM's own; `model.delete(&db)`
     with a bare connection no longer compiles. To use the Django-like methods, wrap it:
     `SeaOrmStore::new(db)`.
   - `<Model>Shared`'s supertrait is `<Model>Like` instead of `Borrow<Model>`: a type of yours that
     implemented `<Model>Shared` through `Borrow<Model>` implements `<Model>Like` (one accessor per
     field) instead, and generic code bound on `Borrow<Model>` reads the accessors.
   - Metadata built by hand (`FieldMeta`, `RelationMeta`, ...) is `#[non_exhaustive]`: use the
     constructors (`FieldMeta::new(..)`, `RelationMeta::new(..).on(..)`); a hand-written
     `BridgeModel` needs `type New` and `type Changes`.
   - A `FileField` saved through the generated writes without a value is now stored as `""`, as
     Django stores it (0.2 left it NULL).
   - `delete_cascade` binds the keys it follows as one array parameter (`= ANY($1)`), so a delete
     reaching more than 65 535 rows works; `delete_cascade_many` returns `Deleted` (per model).
5. **Verify**: `generate --check`, then in the crate `cargo test`, `cargo test --features seaorm`,
   `cargo check --target wasm32-unknown-unknown`.

## Upgrading from 0.1

0.1 generated SeaORM-only code, and its created-once files (`Cargo.toml`, the custom files) are
yours: the generator never edits them. In order:

1. **Rename the target** in scripts and CI: `--target seaorm` becomes `--target rust` (the old name
   works, with a notice, until 0.3), and `ORM_BRIDGE["TYPES"]["seaorm"]` becomes
   `ORM_BRIDGE["TYPES"]["rust"]` (the old key is still read, and is deprecated). Template overrides
   under `orm_bridge/seaorm/` are still used where `orm_bridge/rust/` has none, with a warning:
   move them. A `TYPES` entry's `rust` type must build without SeaORM (name a plain type).
2. **Change `Cargo.toml`** before generating: until it has the feature, `generate` stops, before
   writing anything, with `Cargo.toml has no feature "seaorm": add the [features] block and make
   sea-orm optional (see README, Upgrading from 0.1)`, and `--check` lists the same line. Add the
   block, `optional = true` on `sea-orm`, and `serde`, and move the support crate to `0.2`:

   ```toml
   [features]
   default = []
   seaorm = ["dep:sea-orm", "django_orm_bridge/seaorm"]

   [dependencies]
   django_orm_bridge = "0.2"
   sea-orm = { version = "1.1.20", optional = true, default-features = false, features = [...as before...] }
   serde = { version = "1", features = ["derive"] }
   ```

   Leave `features` off the support crate: the crate's own `seaorm` feature turns it on.
3. **Generate.** The generated files are rewritten and the custom files are left byte for byte as
   they are. The `seaorm` build works at once (`cargo test --features seaorm`): 0.1's custom
   files only name what that build has.
4. **Gate the custom files** for the plain build. After a write, `generate` warns, listing every
   custom file that names SeaORM, or what the generated module has only with the feature
   (`ActiveModel`, `Entity`, `apply_write_defaults`, ...), outside `#[cfg(feature = "seaorm")]`.
   Put that line on each item that names SeaORM: the `use sea_orm...` lines, the `use
   super::{ActiveModel, ..., apply_write_defaults}` line (split off what the plain build has, `use
   super::{Model, <Model>Shared};`) and the `impl ActiveModelBehavior` block with its
   `#[async_trait]`:

   ```rust
   #[cfg(feature = "seaorm")]
   use sea_orm::entity::prelude::*;
   ```

   or put `#![cfg(feature = "seaorm")]` on a file that is only for the database.
5. **Ask for the feature** where the models are used with a database:
   `django_models = { ..., features = ["seaorm"] }`. Code that named SeaORM's types for columns
   (`DateTimeWithTimeZone`, `Decimal`, `Json`, ...) gets the same types under
   `django_orm_bridge::types`.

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
expression to SQL correlated to the model's own table, and the generated file gets the SQL as a
constant, in both builds, and with the `seaorm` feature an expression built from it:

```rust
pub const PRODUCT_COUNT_SQL: &str = "(SELECT COUNT(...) ... WHERE \"U0\".\"id\" = (\"shop_shop\".\"id\") ...)";
pub fn product_count_expr() -> sea_orm::sea_query::SimpleExpr  // Expr::cust(PRODUCT_COUNT_SQL)
```

With SeaORM, as a column, in a filter and in an order:

```rust
use sea_orm::sea_query::ExprTrait;   // gt, gte, eq... on the expression

let rows: Vec<(i64, i64)> = shop::Entity::find()
    .select_only()
    .column(shop::Column::Id)
    .expr_as(shop::product_count_expr(), "product_count")
    .filter(shop::product_count_expr().gt(0))
    .order_by_desc(shop::product_count_expr())
    .into_tuple()
    .all(&db)
    .await?;
```

With SQLx (or any SQL), the constant:

```rust
let rows: Vec<(i64, i64)> = sqlx::query_as(&format!("SELECT id, {} FROM shop_shop", shop::PRODUCT_COUNT_SQL))
    .fetch_all(&pool)
    .await?;
```

The limit: the SQL is a correlated subquery that names the outer table by its real name
(`"shop_shop"."id"`), so the outer query must select from that table without an alias. A native
expression (`rust="native"`) has no SQL constant.

An expression that does not compile stops the export:
`<app.Model>.<member>: cannot compile the expression to SQL: <error>`.

### `rust="native"`

`@shared(rust="native")` and `@expression(..., rust="native")` are not translated: the trait
`<Model>Shared` requires them and you write them in the custom file. A native shared member is
`fn <name>(&self) -> <type>`; a native expression is `fn <name>_expr() -> SimpleExpr` (no
`self`), declared and written under `#[cfg(feature = "seaorm")]`, and the generated file still
exposes the free function `<name>_expr()`, so callers use one spelling either way. Every type
that implements `<Model>Shared` writes the native members in its own impl (see "The interface of
a model"). A native expression whose SQL does not compile is accepted.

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
    # per target, a field class (dotted path) -> its Rust type (one that builds without SeaORM),
    # SeaORM column attributes and a sample value, and optionally "serde_with", a module for
    # #[serde(with = ...)]. The key "seaorm" (0.1's) is still read, and is deprecated: use "rust"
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
`DATABASE_URL`. A CI job for a generated crate, with `rows.json` and `parity.json` written by
`manage.py orm_bridge parity --rows rows.json --out parity.json` on the same database:

```sh
BRIDGE_ROWS_FILE=rows.json cargo test                     # plain: serde.rs
DATABASE_URL=... BRIDGE_PARITY_FILE=parity.json BRIDGE_MEDIA_URL=... cargo test --features seaorm
cargo check --target wasm32-unknown-unknown               # the plain build for the browser
```

`parity --rows` is what the serde test reads: the rows Django holds, in the JSON form, so the
test proves that Rust reads Django's data and writes it as Django would, without a database. Each
entry is `{"model": "app.Model", "row": {...}}`; a model with `FloatField` columns also gets
`"floats"`, the exact bits of each as hex (`{"value": "0x3fb999999999999a", "maybe": null}`), which
the test compares with `f64::to_bits()` of the field read: comparing JSON numbers as numbers
would not catch a lossy parse, nor tell `-0.0` from `0.0`.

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
- The generated `update_many` refreshes `auto_now` columns, where Django's `QuerySet.update` does not
  (a queryset's `update` through a store does as Django: no `auto_now`).
- A store's `count()` across a multi-valued relation counts each row once: Django's
  `distinct().count()`, not its plain `count()`.
- A `None` in an `in` list is refused (Django drops it, or under `exclude` matches NULL); a
  decimal beyond 28 significant digits is refused (Django accepts it); ordering by an address,
  JSON, a geometry or bytes is refused.
- A row's primary key cannot be changed through `update` (Django's `filter(pk=..).update(pk=..)`
  can).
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
`tests/e2e/*.rs` added, in three builds: plain (`cargo test`, only the serde test has tests),
with `--features seaorm` against the database (smoke, parity and `tests/e2e/*.rs`), and `cargo
check --target wasm32-unknown-unknown` (needs `rustup target add wasm32-unknown-unknown`).
`tests/data/crate_0_1/` is a crate as 0.1.0 generated it, which the tests upgrade.

**Releasing.** Tag `vX.Y.Z` on `main` (the version in `python/pyproject.toml`, `rust/Cargo.toml`,
`.claude-plugin/` and the skill): the tag's pipeline runs every test job and then `publish_pypi`,
which checks that the tag matches `python/pyproject.toml`, builds with `uv build` and publishes to
PyPI by Trusted Publishing (an OIDC token exchanged for a short-lived upload token; no stored
secret). The job runs only for a protected tag whose commit is on `main` (it fails otherwise), in
the deployment environment `pypi`. Set up once: protect the `v*` tags in GitLab (Settings →
Repository → Protected tags, Maintainers only), protect the environment `pypi` (Settings →
Deployments → Environments), and configure PyPI's trusted publisher with namespace
`marysia-app/cityexplorer`, project `django_orm_bridge`, pipeline file `.gitlab-ci.yml` and
environment `pypi`. The crate is published with `cargo publish` from the tag, in `rust/`.
