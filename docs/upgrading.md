# Upgrading

Step-by-step upgrades from 0.3 to 0.4, from 0.2 to 0.3 and from 0.1 to 0.2: what to change in the created-once
files, what the tool refuses until you do, and the exact fix of each compiler error.

The list of changes of each release is in [CHANGELOG.md](../CHANGELOG.md).

## Upgrading from 0.3

1. **Install 0.4** (`pip install -U django-orm-bridge`) and move the crate's dependency to
   `django_orm_bridge = "0.4"` in its `Cargo.toml` (created once: the generator does not edit it).
   The code 0.4 generates uses the support crate's 0.4 items (`Expression::values`, the stores'
   secrets): `generate` stops on a `Cargo.toml` that asks for an older one
   (`Cargo.toml depends on django_orm_bridge "0.3"; the code 0.4 generates needs "0.4": ...`).
   Generated crates of 0.3 regenerate in place; the created-once files (custom files, `AGENTS.md`)
   are not touched, and custom files written for 0.3 compile unchanged: pure members keep their
   signature.
2. **Secret fields** ([types-and-settings.md](types-and-settings.md#secret-fields)). The `password`
   of every user model (`auth.User`, a custom `AbstractBaseUser` model) is now secret by default:
   - In Rust it is `Option<String>` (was `String`): `None` means "not read". Read it as
     `user.password.as_deref()`; set it as `Some(hash)`. `New` keeps it as `String`, and its JSON
     form must hold it (a missing one is an error, never an empty value).
   - It is no longer in the JSON form (`serde_json`, `parity --rows`, `MemoryStore::rows_json`), and
     `Debug` prints `<secret>`. Code that sent a user row as JSON and expected the hash in it no
     longer gets it; rows a program saved with `rows_json` and loads again with `load_json` hold it
     as `None`, and such a row cannot be inserted as a new row (a new row needs its secret).
   - A query that filters by it keeps working on a store, but has no JSON form and prints
     `<secret>` ([queries.md](queries.md#a-secret-field-in-a-query)): code that serialised such a
     query (to send it, or as a cache key) gets an error. `Cond` has the new variant `Secret`; a
     `match` on `Cond` outside the crate already needs `_` (it is `#[non_exhaustive]`).
   - `ORM_BRIDGE_SECRET_FIELDS` on a model adds to the default; un-marking is
     `ORM_BRIDGE["NOT_SECRET_FIELDS"]` only. To keep 0.3's behaviour for a field:
     `ORM_BRIDGE["NOT_SECRET_FIELDS"] = ["auth.User.password"]`.
   - A nullable field you mark secret stops generation; mark only NOT NULL fields.
3. **The `ORM_BRIDGE` setting**: an unknown key now stops `export` and `generate` (0.3 ignored it).
   Fix the key the message names. `SAMPLES` must be a dict and names no relation.
4. **Models dragged in by a relation** (`auth.User` and `Group`, `Permission`, `ContentType`) can
   now be left out: `ORM_BRIDGE["EXCLUDE_FIELDS"] = ["auth.User.groups", "auth.User.user_permissions"]`
   ([types-and-settings.md](types-and-settings.md)); the refusal lists every such relation of a
   model at once, ready to paste.
5. **Members that use the database** ([decorators.md](decorators.md#shared-on-a-sharedmodel-members-that-use-the-database)).
   What 0.3 refused (a member that follows a relation, uses a queryset, reads another member)
   is translated on a `SharedModel` (`from django_orm_bridge.models import SharedModel`, no
   migration). Regenerating changes the generated code:
   - such a member becomes a method of `<Model>Shared` that takes the store: call it
     `shop.leaf_categories(&store).await?` (or without `.await?` for one that only builds a
     queryset). A native member you wrote for 0.3 keeps its signature; to override a translated
     one in the custom file, write the generated signature (`orm_bridge explain` prints it);
   - `<Model>Like` gets an accessor per typed `@expression` member (`shop.product_count(&store)`):
     a method of that name of your own type that implements `<Model>Like` now shadows it;
   - on a model that is not a `SharedModel`, such a member is refused with W001's text
     (`... uses the database (...) but <app.Model> is not a SharedModel`) where 0.3 said "is a
     relation"; `manage.py check` warns (W001) and E002 names a reached model that is not a
     `SharedModel`. A field named `shared` on a `SharedModel` is `orm_bridge.E003`.
6. **The parity test** runs members that use the database on `SeaOrmStore` and on a `MemoryStore`
   it fills from the database: run it on a database nothing else writes to meanwhile. Its file
   (`orm_bridge parity --out`) may hold `"ordered": false` and `{"error": "DoesNotExist"}`.
7. **Verify**: `generate --check`, then in the crate `cargo test`, `cargo test --features seaorm`,
   `cargo check --target wasm32-unknown-unknown`.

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
   still works in 0.3, with a notice; it goes away in 0.4), and `ORM_BRIDGE["TYPES"]["seaorm"]` becomes
   `ORM_BRIDGE["TYPES"]["rust"]` (the old key is still read until 0.4). Template overrides
   under `orm_bridge/seaorm/` are still used where `orm_bridge/rust/` has none, with a warning:
   move them. A `TYPES` entry's `rust` type must build without SeaORM (name a plain type).
2. **Change `Cargo.toml`** before generating: until it has the feature, `generate` stops, before
   writing anything, with `Cargo.toml has no feature "seaorm": add the [features] block and make
   sea-orm optional (see docs/upgrading.md, Upgrading from 0.1)`, and `--check` lists the same line. Add the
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
