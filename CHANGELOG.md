# Changelog

All notable changes. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/). Before 1.0 a minor version may
break; every break is listed here and has an "Upgrading" section in the README.

## [0.3.0] - unreleased

The Django interface in Rust.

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
  `seaorm`). Both are tested against Django's own results on the same querysets.
- **For coding agents.** `orm_bridge explain <app.Model>[.<member>]`, `--format json` on
  `export --check` and `generate --check`, an `AGENTS.md` created once in every generated crate,
  a cookbook in the README.
- **Releases.** A pipeline job that publishes to PyPI by trusted publishing.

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

See "Upgrading from 0.2" in the README.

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
  the crate feature `seaorm`. See "Upgrading from 0.1" in the README.

## [0.1.0] - 2026-12-14

First version: SeaORM entities generated from Django models; `@shared` (Python translated to
Rust) and `@expression` (a Django expression as SQL); generated and custom files kept apart;
Django's write-time defaults and `on_delete` in Rust; `ensure_schema`; generated smoke and
parity tests.

[0.3.0]: https://github.com/berecik/django_orm_bridge/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/berecik/django_orm_bridge/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/berecik/django_orm_bridge/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/berecik/django_orm_bridge/releases/tag/v0.1.0
