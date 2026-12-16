# Changelog

All notable changes. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/). Before 1.0 a minor version may
break; every break is listed here and has a section in [docs/upgrading.md](docs/upgrading.md).

## [0.5.0] - 2026-12-16

The data API: a front holds a `RemoteStore` and uses the generated models on it as the service
does; the service answers through `serve`, under a `Policy` that allows nothing by default
([docs/remote.md](docs/remote.md), [docs/layers.md](docs/layers.md)). Everything new is behind
features that are off by default.

### Changed (breaking for 0.4)
- **The code 0.5 generates needs the support crate 0.5** (the generated `lib.rs` calls
  `django_orm_bridge::remote_module!()`): `generate` stops before writing anything on a crate whose
  `Cargo.toml` (created once) asks crates.io for an older `django_orm_bridge`, and says what to
  change ([docs/upgrading.md](docs/upgrading.md#upgrading-from-04)).
- **The export refuses an `@expression` member that reads a secret field** (directly, across a
  relation, in a subquery or an aggregate's filter): `<label>.<member>: an @expression may not read
  a secret field (<app.Model.field>)`, also the system check `orm_bridge.E004`. Its value, or a
  condition or an ordering on it, would be an oracle on the secret. The check fails closed: two
  nets (the resolved query walked, orderings by name and combined queries included; and its
  compiled SQL searched for a secret column of a table in it), and an expression it cannot
  analyse (raw SQL, `extra()`, anything it cannot see into) is refused, native ones too, whenever
  an installed model has a secret field (`auth.User.password` by default). A
  description that carries one anyway gets it marked (`ExpressionMeta::secret`), and no query
  read from data nor the data API uses it.
- **A primary key cannot be secret** (refused at export).
- **A query read from data** (`RawQuery::validate`, a `Query<M>` deserialised) cannot order by a
  secret field (it would tell the order of the values); a store's own typed query still may.
  `RawQuery::validate` also checks the condition before folding it to its canonical form, so a
  part the folding drops (`or` with `all`) is checked too: such a query that 0.4 accepted is
  refused.
- `generate` warns on stderr about the custom file of each model no longer exported (it was a
  `kept: ... (its model is gone)` line on stdout); the file is still kept.
- `MemoryStore`: every write waits while an atomic unit is open (units journal their writes
  and undo them; before, a unit's snapshot was restored over writes made meanwhile). Its RESTRICT
  refusal names the relation, no longer the key of the restricting row, and a member value it
  does not hold names no row.

### Added
- **Support crate, feature `remote`** (plain Rust, no runtime, no SQL, builds for
  `wasm32-unknown-unknown`):
  - protocol 1 (`remote::protocol`: `Hello`, `Welcome`, `Request`/`Op`, `Response`/`Answer`,
    `WireError`, `Closing`, each with one fixed JSON form; the text of a backend, conflict or
    foreign-key error never crosses), the `Transport` trait (`send`, `recv`, `close`) and
    `transport::loopback()`;
  - `RemoteStore` (`impl Store`): `new`/`connect`/`connect_with_timeout` give the store and the
    `Driver` future the caller spawns; the handshake on protocol and schema hash; requests matched
    by id, many in flight; a timeout of any length (default 30 s); secret fields refused before
    anything is sent;
  - `Dispatch` (implemented by a generated crate's `remote::Models` through `visit` and a
    `ModelVisitor`), `dispatch_model` and `not_dispatched`: the typed call by the model's label (a
    write must be a JSON object; secret fields neither leave nor enter); `QueryError::BadJson`
    for a value of a request that does not read as the model's (naming the field or the kind of
    value, never the value);
  - `Policy<C>`: what a caller may do, nothing by default (`deny_all`, `read`/`insert`/`update`/
    `delete` rules per model as narrowing conditions of the caller's context, `expression`,
    `readonly_fields`, `set_on_insert`, `max_rows`, `allow_all` for tests and trusted callers);
    `Policy::apply`, the pure plan of a request: reads narrowed (ANDed), the target's read rule
    inside every relation step (a rule that itself crosses a relation composes as a step inside
    the step, which the store evaluates in the same query: no row fetched, no cap on rows; each
    model's rule built once per request), `@expression` members only when named; `update_where`
    and `delete_where` narrowed by the write rule and the read rule, so a bulk write's condition
    cannot probe rows the caller may not read. Fields the server owns: `set_on_insert` forces its
    value on an insert; a read-only field (or one set on insert) may be sent unchanged on an
    update but not changed, and only on a row the caller may read; on an insert a read-only
    field is the store's. Keys the database assigns are the service's: an insert naming one, or
    a `save` that does not update, is refused (`<label>: the key is assigned by the service`)
    unless `client_keys::<M>()` allows it. `Q::all()`;
  - `serve(transport, &store, &models, &policy, ctx, Limits)`: one connection. The handshake;
    requests planned by the policy and carried out concurrently (32 at once, counting the
    answers the peer has not taken, then back-pressure; the requests already started run on
    while an answer waits); a peer that takes no answer within `Limits::send_timeout` (30 s)
    loses the connection; when a connection ends, its requests still running fail at their next
    store call and their units are rolled back. Writes in one atomic unit, checked on the stored
    rows (locked, `FOR UPDATE` on `SeaOrmStore`, always in key order whatever the client's
    ordering, so two bulk writes never deadlock on each other; a `save` decides between update and insert on
    the locked row and inserts with an `INSERT`) and undone on refusal; a write's answer shows the
    row only when the caller may read it, checked in that unit (`{"row":null}` otherwise,
    `StoreError::NotShown` on the client), and
    `update_where` and deletes count only rows the caller may read; a row outside the narrowing
    answered as a missing one; a `list` over `max_rows` refused; a message over 1 MiB closing the
    connection with the reason (`{"closing": ...}`); `Limits::relation_steps` (16) bounding the
    relation steps of one request, the policy's included, before any store call;
    `Limits::hello_timeout` (30 s) and `Limits::idle_timeout` (none); `Limits::on_error`, the
    operator's hook for every error whole, before it is reduced for the wire (`ErrorEvent`: the
    connection's number, the request's id, the error). A delete
    checks, in the same unit and before it deletes, every row its `on_delete` rules reach
    (CASCADE: within that model's delete rule; SET_NULL/SET_DEFAULT: its update rule before and
    after, the field not fixed; the link rows of a many-to-many table Django created follow
    unless the policy names that table; an explicit `through=` model needs its own rule); one row
    outside refuses the whole request, and the answer counts only the models the caller may
    read. `Through::auto_created` (`"auto_created"` in the description).
- **Support crate, feature `remote-tokio`**: `remote::tokio::{connect, accept, accept_with}` and
  `WebSocket::from_stream`, WebSocket transports on tokio-tungstenite 0.30. **Feature
  `remote-web`**: `remote::web::connect`, the browser's WebSocket, on wasm32.
- **Support crate**: `Store::atomic(unit)` and the trait `AtomicUnit`, one atomic unit of work
  (`SeaOrmStore`: a transaction; `MemoryStore`: a journal of the unit's writes, undone on
  failure, panic or drop, every write waiting while a unit is open; a unit nested in a unit is a
  savepoint on both); the default refuses, so a store of 0.4 builds unchanged. On `MemoryStore`
  a write on the store itself inside one of its units is refused (it would wait forever), and a
  write that panics in a unit is undone with it. `Query::select_for_update` (`RawQuery::for_update`,
  never on the wire). A relation step inside a step in a store's own query (`Query::check`; a
  query read from data still crosses one relation): `RelationMeta::target_relations`, which the
  generator writes. `FieldMeta::generated`, a key the database assigns, which the generator
  writes. `StoreError::NotShown`. `SeaOrmStore` reports a deadlock or a serialization failure
  (SQLSTATE 40P01, 40001) as `StoreError::Conflict`, to retry, not `Backend`.
- **The generated crate**: `src/remote.rs` behind its feature `remote` (`dispatch`, `Models`,
  `SCHEMA`, `MIGRATIONS`, `models()`): `SCHEMA`, which the handshake compares, is a sha256 of the
  description the crate was generated from and of the support crate's minor version, so crates
  whose generated code means anything different refuse each other (a service and its fronts
  share one generated crate: two generations by different Django releases differ in their
  `@expression` SQL); `MIGRATIONS` is the migrations' hash `ensure_schema` checks; a new `Cargo.toml` has the features `remote`, `remote-tokio` and
  `remote-web`, an existing one is told the line to add. The generated parity test has a second
  test through a `RemoteStore` with the feature `remote`. A new crate's `AGENTS.md` describes the
  data API.
- `FieldMeta::max_length`: Django's `max_length` of a field (`None` when it has none), written by
  the generator as `.max_length(n)`, so a front's form can know the limit Django validates.
- `examples/library`: a data API `server` (on `SeaOrmStore`, under a policy, the caller
  authenticated on the WebSocket upgrade) and `client` (a `RemoteStore` running the same calls,
  then writes inside and outside the policy), run by the test suite.

### Documented
- [docs/remote.md](docs/remote.md): the protocol with every message's JSON (checked against the
  code by `rust/tests/remote_docs.rs`), the policy with a worked example, writes and deletes, the
  limits, what crosses the wire in an error, the security rules, the transports (Tokio, the
  browser, an axum adapter that a test runs), and what `RemoteStore` does not do.
- [docs/layers.md](docs/layers.md): the three layers of an application and what is written once
  in each; what a front still writes by hand.
- The parity test runs the generated body of a member, not an override in the custom file, and
  leaves `@expression` members out ([docs/generated-tests.md](docs/generated-tests.md)).
- `serve` keeps no log of a backend error's text (the rustdoc said "the server's log has the
  rest").
- The description's `"sample"` ([docs/generated-tests.md](docs/generated-tests.md)); a many-to-many
  left out by `EXCLUDE_FIELDS` keeps its link rows on a delete through the crate
  ([docs/types-and-settings.md](docs/types-and-settings.md)).

## [0.4.0] - 2026-12-15

### Added
- **Members that use the database** ([docs/decorators.md](docs/decorators.md#shared-on-a-sharedmodel-members-that-use-the-database)):
  a `@shared` member of a `SharedModel` may use querysets (`self.<relation>`,
  `Model.shared`/`.objects`, another member that returns one; `filter`, `exclude`, `order_by`,
  `reverse`, `distinct`, `all`, `none`, slices; `count`, `exists`, `first`, `last`, `get`,
  `list(...)`, `values_list(f, flat=True)`), keyword lookups and `Q` objects, forward relations
  and their fields and members, other `@shared` and `@expression` members, and locals assigned
  once. Every call is checked against the shared interface; the conditions follow the table of
  docs/queries.md (`None` in `__in` for the running Django, recorded in the tree), and a filter
  that can repeat a row across a multi-valued relation is refused unless the chain is
  `.distinct()`. The writes are refused as "in the shared interface but not yet translated".
- In Rust such a member takes the store: synchronous when it only builds a queryset
  (`fn name<'s, S: Store>(&self, store: &'s S) -> QuerySet<'s, M, S>`), else
  `fn name<S: Store>(&self, store: &S) -> impl Future<Output = Result<T, StoreError>> + MaybeSend`
  (`Send` on a multi-threaded runtime, nothing on wasm32). It uses only `<Model>Like` accessors and
  the `Store`/`QuerySet` API, so it runs on any implementation of the interface and any store.
  `<Model>Like` gets an accessor per typed `@expression` member (`shop.product_count(&store)`).
- The description says how a member uses the store (`"database"`: `none`, `queryset`, `async`).
- The parity proof covers those members: `manage.py orm_bridge parity` runs them on
  `shared_view(row)`; the generated `tests/parity.rs` answers each with `SeaOrmStore` and with a
  `MemoryStore` holding the same rows (rows as keys, querysets as ordered keys, `DoesNotExist` and
  `MultipleObjectsReturned` as values).
- `orm_bridge.E002` and `orm_bridge.W001` come from the translator (a relation, a manager, a lookup
  across a relation, a member read); the export refuses the same members with the same text.
  New check `orm_bridge.E003`: a field or attribute named `shared` on a `SharedModel`.
- `interface.py` marks what the translator does not carry yet (`translated`), and `orm_bridge
  interface` shows it.
- **A query on a secret field keeps its value in the process**: the handle builds
  `Cond::Secret`; `Debug` prints `<secret>` for the value at every level, an error names the field
  only, the query has no JSON or canonical form (`QueryError::Secret`), and `RawQuery::validate`
  refuses a query read from data that names a secret field; the stores still filter by it.
- **`SharedModel`** (`django_orm_bridge.models`): an abstract model without fields (adopting it
  needs no migration) whose `Model.shared` is the model's rows through the **shared interface**,
  the ORM calls the Rust support crate has too, and nothing else (`NotSharedError` names the call
  and what to do instead). `shared_view(instance)` gives an instance's relations the same way and
  runs its `@shared` members against the view. `objects` stays Django's default manager.
- **The shared interface as data** (`django_orm_bridge.interface`): every call with its kind and
  its Rust counterpart, checked against the support crate's source; `manage.py orm_bridge
  interface [--format json]` prints it, [docs/shared-model.md](docs/shared-model.md) carries it.
- **System checks** (`manage.py check`, no database): `orm_bridge.E001` (a member of a
  `SharedModel` cannot be translated), `orm_bridge.E002` (it reaches a model that is not a
  `SharedModel`), `orm_bridge.W001` (a member that uses the database on a model that is not one).
- **Secret fields** (asked for by family_todo): `ORM_BRIDGE_SECRET_FIELDS` on a model,
  `ORM_BRIDGE["SECRET_FIELDS"]` / `["NOT_SECRET_FIELDS"]` in the settings, and the `password` of
  every `AbstractBaseUser` model by default; a marking applies to the column wherever it lives
  (abstract base, multi-table parent, proxy). `"secret": true` in the description; left out of
  `parity --rows` and of the generated serde; `Option<T>` in Rust, `None` meaning "not read";
  `Debug` prints `<secret>` on `Model`, `New` and `Changes`; `FieldMeta::secret` and
  `Field::is_secret`. Both stores write a secret that is set, keep the stored one for `None` and
  refuse a new row with `None` (`django_orm_bridge::secret`).
- **Smoke test samples**: `ORM_BRIDGE["SAMPLES"]` gives a field's sample (checked against its
  type at generation), `ORM_BRIDGE["SMOKE_SKIP"]` leaves a model out (named in the test's output),
  and a model with check constraints and no sample carries a comment. The description lists a
  model's `"check_constraints"`, its `"smoke_skip"` and a field's `"sample"`.
- **Leaving a relation out**: `ORM_BRIDGE["EXCLUDE_FIELDS"]`. A forward key stays a plain key
  column without a relation accessor; a many-to-many or reverse relation is left out; `explain`
  says so, the description lists `"left_out"`, and `ensure_schema` checks only the exported apps.
  `auth.User` no longer needs `Group`, `Permission` and `ContentType`.
- **Typed expression values**: `QuerySet::expression_values(handle)` and
  `Expression::values(&store, pks)` return `Vec<(Pk, T)>`, `T` the handle's Rust type
  (`Store::expression_values` stays); for members annotated `int`, `float`, `bool` or `str` (or
  `| None`), one value per key.
- Cookbook: a partial save is `Store::update` with `Changes`.
- The description marks a model `"shared": true` (additive: format 2 stays; an older description
  reads as `false`); `explain --format json` has `"shared"`.

### Fixed
- Members that use the database (the final review of 0.4): whether a queryset can repeat rows, keeps
  a many-to-many manager's join, has an order or a slice is carried through locals, conditionals
  and member calls; `values_list` of a `distinct()` queryset, a slice without an order, what Django
  refuses after a slice, and a relation whose target's default manager is a custom one are
  refused; `list(qs)` is translated (`to_vec`), on an ordered queryset, as `values_list`; a manager
  is plain only when it overrides no method of the interface (nor its QuerySet class); a row is a
  value only for a relation to its model; a manager is plain only when known (Django's allowlist, or
  a class that defines nothing a plain manager has, and an instance that holds only what Django
  sets and is bound to no database by `db_manager()`; `BaseManager.from_queryset(QS)` is refused,
  `Manager.from_queryset(QS)` is not; a store reads one database, see differences-from-django.md), and
  `ORM_BRIDGE["PLAIN_MANAGERS"]` declares one; `explain` shows a model's manager; `rel__pk`, `rel=self` and writes as statements are
  carried or named; locals named `Ok`, `Some`, `super`... are renamed, a returned local inlined.
- `shared_view` answers as the plain instance (a many-to-many manager's join reused as in Django);
  `orm_bridge parity` runs members on the plain instance.
- `ORM_BRIDGE_SECRET_FIELDS` accumulates along a model's classes: a child's own list keeps its
  abstract base's markings.
- A shared member that follows a relation to a model the export leaves out names the setting
  (`EXCLUDE_FIELDS`, or `INCLUDE`/`EXCLUDE`).
- `shared_view`: a view, and a view of a related row, are values in `filter`, `exclude`, `get`,
  `create` and `update` (they raised `NotSharedError` on Django's `resolve_expression` probe).
- `Model.shared` is every row even when the model names a `Meta.base_manager_name` that filters;
  a lookup on an `@expression` member is checked against its kind; `order_by(Distance(...,
  spheroid=...))`, a `Q` child that is not a lookup and a transform (`opened__date__gt`) are
  refused with their own messages.
- A secret field of `New` is required in its JSON form: a missing one no longer reads as an empty
  value (which both stores inserted).
- The relations of a model to models that are not exported are named in one message, the
  `EXCLUDE_FIELDS` entry ready to paste; the automatic through table of a many-to-many goes with
  it (excluding `auth.Group` no longer stops on `auth.Group_permissions`). A `SAMPLES` entry for a
  relation, `SAMPLES` that is not a dict and an `ORM_BRIDGE_SECRET_FIELDS` that is not a list stop.
- `rust/tests/geometry.rs` no longer fails on a database without PostGIS (its tests created the
  extension at once).
- `StoreError::Backend` no longer carries values: `SeaOrmStore` leaves out the message of a data
  error (SQLSTATE class 22, which quotes the refused parameter) and of a column that did not
  decode; `MemoryStore` and the typed helpers name the kind of a JSON value that does not read,
  never the value ([docs/stores.md](docs/stores.md#what-storeerrorbackend-carries)).

### Changed (breaking for 0.3)
- `auth.User.password` (and every user model's) is secret by default: `Option<String>` in Rust,
  not in the JSON form ([docs/upgrading.md](docs/upgrading.md)); `MemoryStore::rows_json` leaves it
  out and `load_json` of such rows reads it as `None` (not read), so rows saved with `rows_json` and
  loaded again cannot be inserted as new rows. A model's
  `ORM_BRIDGE_SECRET_FIELDS` adds to that default; only `ORM_BRIDGE["NOT_SECRET_FIELDS"]` un-marks.
- The code 0.4 generates needs the support crate 0.4: `generate` stops on a crate whose
  `Cargo.toml` (created once) asks for an older `django_orm_bridge` and says what to change.
- `Cond` has a new variant, `Secret` (it is `#[non_exhaustive]`), and its `Debug` is written by
  hand; `QueryError` has `Secret`. A query on a secret field no longer serialises.
- Members that were refused and are now translated change the generated code (new methods of
  `<Model>Shared` and `<Model>Like`); pure members keep their 0.3 signature. A member of a model
  that is not a `SharedModel` that uses the database is refused with W001's text (it was refused
  as "a relation" before).
- The parity file: a member that uses the database has `"ordered": false` for an unordered
  queryset and may hold `{"error": "DoesNotExist"}` as its value.
- An unknown key of the `ORM_BRIDGE` setting stops the export (`ORM_BRIDGE has the key 'X',
  which is not one of: ...`) instead of being ignored.

## [0.3.0] - 2026-12-15

The Django interface in Rust. Built on **SeaORM 1.1.x** (SQLx 0.8): the support crate's public API
names SeaORM, chrono, rust_decimal, uuid, serde_json and ipnetwork types (`types::IpNetwork` is
ipnetwork 0.20 in the plain build too), so a new major version of any of them is a breaking
release; SeaORM 2 support is planned as such a release. **PostgreSQL only** (PostGIS for geometry
fields).

### Added
- **Model interface.** A generated trait per model (`<Model>Like`: one accessor per field and
  relation). `@shared` members are written against it, so the same member runs on the model,
  on a JSON row, or on any other implementation.
- **Model metadata and typed handles.** `BridgeModel` (label, table, fields, relations,
  ordering, expression members) and `fields::<NAME>` / `expressions::<NAME>` handles.
- **Queries as data.** `Query`, `Cond` and typed lookups (`exact`, `icontains`, `gt`, `is_in`,
  `isnull`, `range`, ...), `&` / `|` / `!`, ordering, slicing, one relation step (`via`,
  `exists`, `is_empty`), geographic conditions. A deterministic, canonical JSON form.
- **Django-style access.** `Model::objects(&store)`, lazy `QuerySet`s (`filter`, `exclude`,
  `order_by`, `reverse`, `distinct`, slicing, `get`, `first`, `last`, `count`, `exists`,
  `values_list`, `create`, `update`, `delete`), relation accessors, `save`, `delete`,
  `refresh_from_db`, `DoesNotExist` and `MultipleObjectsReturned`.
- **Stores.** The `Store` trait (the injected data source) with two implementations under one
  written contract: `MemoryStore` (plain Rust, builds for WASM) and `SeaOrmStore` (SQL, feature
  `seaorm`). Both are tested against Django's own results on the same querysets, on the newest
  Django and on 5.2. `update_where` is a required method (its `auto_now`-free semantics cannot
  be built from `update`). `MemoryStore` checks every loaded row against the model (fields, kinds,
  nulls) and refuses a load with the model, the row's index and the field, changing nothing; on a
  model not marked complete it answers queries, relation steps and `get` of a key it does not hold
  with `NotCached`, never with `DoesNotExist` or a partial result.
- **Forward-compatible types.** `Cond`, `Order`, `RawQuery` and `Deleted` are `#[non_exhaustive]`
  (with `Op`, `QueryError`, `StoreError`, `FieldKind` and the metadata types): later versions can
  add condition kinds, ordering forms, query parts and delete details without a break. Build a
  `RawQuery` from `RawQuery::default()` and its methods, a `Deleted` with `Deleted::from_counts`.
- **What a store answers, written down.** Deletes return `Deleted { total, by_model }`, Django's
  `(total, {label: n})` (`Store::delete`, `delete_where`, `QuerySet::delete`, `Model::delete`,
  the generated `delete_cascade_many`). Limits every store enforces (`QueryError::TooLarge`):
  1 000 condition nodes (`MAX_NODES`), nesting 32 deep (`MAX_DEPTH`), 100 000 values in an `in`
  list (`MAX_IN`), 1 000 ordering keys (`MAX_ORDER`), offset and limit up to 2^63-1
  (`MAX_SLICE`). Refused rather than guessed: `null` in an `in` list (use `isnull`), a NUL
  character in text or JSON, ordering by an address, JSON, a geometry, bytes or a project type,
  a change of a row's primary key (`Changes` has no key field), a sliced `update`/`delete`.
  `MemoryStore::mark_complete::<M>()`, `mark_complete_label` and `mark_all_complete`: a store
  that holds part of the rows answers `StoreError::NotCached` for a relation step or a cascade
  over a model it does not hold in full. `StoreError::Unavailable` and `Stale` are reserved for
  remote and offline stores.
- **SQL store.** An `in` list and the generated deletes bind one array parameter
  (`= ANY($1)`), so an `in` list up to `MAX_IN` values and a cascade over any number of rows fit
  PostgreSQL's limit of 65 535 parameters; the support crate turns on sea-orm's `postgres-array`
  feature, and a newly generated `Cargo.toml` lists it.
- **For coding agents.** `orm_bridge explain <app.Model>[.<member>]`, `--format json` on
  `export --check` and `generate --check`, an `AGENTS.md` created once in every generated crate,
  a cookbook.
- **Documentation.** The README is short; the reference is in `docs/`, one page per topic
  (quickstart, the generated crate, the JSON form, decorators, queries, the Django interface,
  stores, writes, the schema check, types and settings, the generated tests, differences from
  Django, cookbook, upgrading, commands with real output, for coding agents, developing).
  `llms.txt` indexes the pages with raw URLs; `llms-full.txt` holds the README and every page,
  written by `python/scripts/build_llms_full.py`. A test checks that it is current and that every
  link and heading anchor between the files resolves.
- **A runnable example**, `examples/library/`: a Django project (`Author`, `Book`, `Tag`, a
  `@shared` property, an `@expression` member), its generated crate, the rows of
  `parity --rows`, and a Rust program that runs the same Django-style calls on a `MemoryStore`
  and on PostgreSQL through `SeaOrmStore`. A test regenerates it with `--check`, rebuilds the
  rows file and compares both programs' output with the example's README.
- **API documentation on docs.rs**: crate-level docs with doc-tested examples that need no
  database; the modules `model`, `query` (the store contract) and `store` (the meaning of each
  write) are public, so their documentation is published (every item in them is also at the
  crate root, as before); `seaorm` items are marked as such; every public item has a doc comment
  (`#![warn(missing_docs)]`).
- **Releases.** Pipeline jobs that build the packages (no token; the tag checked against the
  versions of both packages; the build backend pinned) and publish them to PyPI by trusted
  publishing (the ID token only there). A CI job runs the Cargo tests on Python 3.13 and
  Django 5.2.
- **Commands.** Help for every option, `orm_bridge --version`, `django_orm_bridge.__version__`.
  The generated serde and parity tests name the file they could not read. The sdist holds only
  what a build needs.

### Changed (breaking for 0.2)
- A description written by 0.2 is refused: run `orm_bridge export` again.
- An accessor or member whose name `Model` already has as a method (`clone`, `eq`, `get`, ...)
  gets a trailing underscore.
- `<Model>Shared` no longer has `Borrow<Model>` as a supertrait; metadata structs are built
  through constructors.
- With the `seaorm` feature, `Model::save`, `delete`, `objects` and `refresh_from_db` shadow
  SeaORM's `ModelTrait` methods of the same name; call SeaORM's as `ModelTrait::delete(model, &db)`.
- A file field without a file is written as `""` by the generated create, as Django stores it
  (0.2 wrote NULL).
- The refusal of a `Cargo.toml` without the feature `seaorm`, and the warning about ungated custom
  files, say `see docs/upgrading.md, Upgrading from 0.1` (was `see README, ...`).
- The generated `delete_cascade` returns `Deleted` (in all and per model), as
  `delete_cascade_many` does; 0.2 returned the total, now `.total`.
- The helpers generated code calls (`py_float`, `py_floordiv`, `py_mod`, `py_strip`, `PyDivMod`,
  `now`, `today`, `time_now`, `uuid4`, `any_of`, `Deletion`, `CollectFuture`, `WriteFuture`) moved
  from the crate root to the hidden module `django_orm_bridge::__private`; regenerate, and use them
  from there only if you must (they are not documented API).
- `generate --check` reports `missing: AGENTS.md` on a crate generated by 0.2 until one `generate`
  creates the file.
- The commands refuse a database that is not PostgreSQL up front, with `django_orm_bridge needs a
  PostgreSQL database (the connection '<alias>' is <vendor>)` (before, errors came from inside the
  export).
- `explain <app.Model>` exits 1 when one of its members is refused. Kinds are written by stable
  names (`int64`, `decimal(2)`, `geography(4326)`, ...) in `explain`'s output, its JSON and the
  support crate's messages, never as Rust `Debug` text.

### Notes
- The SQL of an `@expression` member is compiled by the installed Django, and releases write it
  differently (5.2 writes `U0."id"`, 6.1 `"U0"."id"`): the generated crate, and so
  `generate --check`, depend on the Django version. Generate with the Django version the project
  runs.
- Django 6.1 changed `exclude(f__in=[None, ...])` (it keeps the None as `OR f IS NULL`; 5.2 and 6.0
  drop it): the translation table in `docs/queries.md` gives both.
- The `seaorm` target alias and the `orm_bridge/seaorm/` template folder still work in 0.3; they
  go away in 0.4.

See [docs/upgrading.md](docs/upgrading.md#upgrading-from-02).

## [0.2.1] - 2026-12-15

### Added
- First releases on PyPI (`django-orm-bridge`) and crates.io (`django_orm_bridge`).
- `AGENTS.md`, `llms.txt`, `context7.json`, and a Claude Code plugin with the skill
  `django-orm-bridge`.

### Changed
- A newly generated crate depends on the support crate from crates.io by default.

## [0.2.0] - 2026-12-15

Plain, serialisable models; SeaORM becomes a feature.

### Added
- One `Model` struct per Django model that always derives serde; the default build has no
  database dependency and compiles for `wasm32-unknown-unknown`.
- The JSON form of a model matches Django's own text for every field kind; a generated
  `tests/serde.rs` round-trips real rows (`parity --rows`) and compares floats bit for bit.
- `<NAME>_SQL` constants for `@expression` members, usable from SQLx.

### Changed (breaking for 0.1)
- The target is `rust` (was `seaorm`, kept as an alias with a notice). SeaORM items are behind
  the crate feature `seaorm`. See [docs/upgrading.md](docs/upgrading.md#upgrading-from-01).

## [0.1.0] - 2026-12-14

First version: SeaORM entities generated from Django models; `@shared` (Python translated to
Rust) and `@expression` (a Django expression as SQL); generated and custom files kept apart;
Django's write-time defaults and `on_delete` in Rust; `ensure_schema`; generated smoke and
parity tests.

[0.5.0]: https://github.com/berecik/django_orm_bridge/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/berecik/django_orm_bridge/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/berecik/django_orm_bridge/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/berecik/django_orm_bridge/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/berecik/django_orm_bridge/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/berecik/django_orm_bridge/releases/tag/v0.1.0
