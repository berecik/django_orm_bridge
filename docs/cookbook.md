# Cookbook

Recipes for the common tasks, each as numbered commands with what to expect: share a member,
query from Rust, save some fields, use a store, fix a failing check, upgrade.

`<project>` is the Django project's directory (where `manage.py` is) and `<crate>` the generated
crate's. The commands run in `<project>` unless they start with `cargo`, which run in `<crate>`;
a file a command writes lands in the directory it runs in, so a path handed to the other
directory is absolute (`$PWD/parity.json`). The database is PostgreSQL.

## Add a shared property

1. Mark it on the Django model: `@property` then `@shared` on a method with a return annotation.
2. `python manage.py orm_bridge explain app.Model.name`: prints `app.Model.name: shared` and the Rust
   method, or `refused: <file>:<line>: <why>` (exit 1), for example
   `refused: library/models.py:42: self.subtitle can be None here; handle None first`: rewrite it
   inside the subset ([decorators.md](decorators.md)). The output of each case is in
   [commands.md](commands.md#explain).
3. `python manage.py orm_bridge generate --target rust --out <crate>`: the model's generated file
   gains the method in `<Model>Shared`.
4. In `<project>`: `python manage.py orm_bridge parity --out parity.json --rows rows.json`
   writes `<project>/parity.json`; then in `<crate>`:
   `BRIDGE_PARITY_FILE=<project>/parity.json DATABASE_URL=... cargo test --features seaorm -- --show-output`,
   with `<project>` written as an absolute path, prints `parity: compared N values` (Rust gives
   what Python gave on every row).

## Add an expression member

1. `@expression(<Django expression>)` on a method with a return annotation and body `...`.
2. `orm_bridge explain app.Model.name`: prints its SQL.
3. `generate`: the file gains `<NAME>_SQL`, `<name>_expr()` (seaorm) and a typed handle
   `expressions::<NAME>`; `Model::objects(&store).filter(expressions::NAME.gt(0))` works on the SQL
   store (`MemoryStore` reads values you load with `load_expression_values`).

## Share logic the subset cannot express

1. `@shared(rust="native")` (or `@expression(..., rust="native")`).
2. `generate`: `<Model>Shared` declares the method; the crate does not build until you write it.
3. Write it in `src/custom/<app>/<model>.rs`, inside `impl <Model>Shared for Model { ... }`.
4. `cargo test`, `cargo test --features seaorm`, `cargo check --target wasm32-unknown-unknown`.

## Add a model or a field

1. Change the Django model, `python manage.py makemigrations`, `migrate`.
2. `generate`: new or changed files under `src/generated/`, a new custom file for a new model,
   `SCHEMA_VERSION` updated.
3. Commit the migration and the generated files together; `generate --check` in CI keeps them so.

## Query from Rust like Django

1. `Model::objects(&store).filter(fields::TITLE.icontains("tea")).exclude(fields::NOTE.isnull(true))
   .order_by([fields::ID.desc()]).slice(0, Some(20)).to_vec().await?`.
2. Relations: `shop.products(&store)` (a queryset), `product.shop(&store).await?` (the row);
   conditions across a relation with `fields::PRODUCTS.via(...)`, `.exists()`, `.is_empty()`; a
   Django lookup across a relation maps by the table in [queries.md](queries.md#djangos-lookups-across-a-relation).
3. Writes: `objects(&store).create(New {..})`, `.filter(..).update(Changes {..})` (one statement),
   `.filter(..).delete()` (`on_delete` followed), `model.save(&store)`.

## Save some fields of a row

Django's `instance.save(update_fields=["title", "note"])` is `Store::update` with `Changes`: only
the fields `Changes` gives are written (`auto_now` set by a SQL store, as Django does), and the row
as stored comes back.

1. `let changes = product::Changes { title: Some("Tea".into()), note: Some(None), ..Default::default() };`
   (`Some(None)` sets a nullable field NULL; `None` leaves a field as it is.)
2. `let row = store.update::<product::Model>(product.id, changes).await?;` (`use django_orm_bridge::Store;`)
3. For every row of a queryset at once (Django's `QuerySet.update`, no `auto_now`):
   `product::Model::objects(&store).filter(..).update(changes).await?` returns how many matched.

`model.save(&store)` writes the whole row instead; a secret field it holds as `None` (not read)
keeps its stored value ([types-and-settings.md](types-and-settings.md#secret-fields)).

## Share a member through `SharedModel`

1. Make the model a `SharedModel` (`from django_orm_bridge.models import SharedModel`); no
   migration. Make the models it reaches `SharedModel`s too (`orm_bridge.E002` names them).
2. Write the member with `@shared` against the model's relations, `Model.shared` and its other
   members, and test it on `shared_view(instance)`: a call outside the shared interface raises
   `NotSharedError` at once ([shared-model.md](shared-model.md)).
3. `python manage.py check` reports what the translator cannot carry (`orm_bridge.E001`, with the
   refusal of [decorators.md](decorators.md#shared-on-a-sharedmodel-members-that-use-the-database)).
4. Regenerate: the member is a method of `<Model>Shared` that takes the store
   (`shop.leaf_categories(&store).await?`), on `MemoryStore` and `SeaOrmStore` alike; the
   generated `tests/parity.rs` compares it with Django on both.

## Use the crate in a service with SeaORM

1. Depend on the crate with `features = ["seaorm"]`.
2. At start-up: `ensure_schema(&db, &<crate>::SCHEMA_VERSION).await?` (refuses a database whose
   migrations differ), then `let store = SeaOrmStore::new(db)`.
3. Several writes atomically: `let tx = store.begin().await?; ...; tx.commit().await?`.
4. SeaORM code still has the connection: `store.connection()`.

## Use it without a database

1. Depend on the crate without features (it builds for `wasm32-unknown-unknown`).
2. `let store = MemoryStore::new(<crate>::registry()); store.load_json("app.Model", rows)?;`
3. The same queryset code as on the server; `cargo check --target wasm32-unknown-unknown`.

## Serve the models to a front

1. In the crate's `Cargo.toml`: the features `remote`, `remote-tokio` (the service, a native
   front) and `remote-web` (a browser front); a crate generated before 0.5 adds them by hand
   ([upgrading.md](upgrading.md#upgrading-from-04)).
2. The service: authenticate the caller on the WebSocket's upgrade, then per connection
   `serve(transport, &store, &<crate>::remote::Models, &policy, caller, Limits::default())`,
   with a `Policy` from `Policy::deny_all()` that names what the caller may read and write.
3. The front: `RemoteStore::connect(transport, <crate>::remote::SCHEMA)`, spawn the driver, and
   the same queryset code as on the service.
4. A complete server and client: [`examples/library`](../examples/library/README.md#the-data-api-a-server-and-a-client);
   every rule and limit: [remote.md](remote.md).

## Fix a failing `generate --check` in CI

1. Run `generate --check --format json` locally: the files by kind.
2. `differs`/`missing`/`stale`: a model, migration or member changed without regenerating: run
   `generate`, review the diff, commit it with the Django change. `not_generated`: a file of yours
   sits where the tool writes: move it under `src/custom/`. `refused`: fix `Cargo.toml` as it says.

## Upgrade from 0.2

Follow [upgrading.md](upgrading.md#upgrading-from-02), step by step.
