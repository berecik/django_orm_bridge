# Changelog

All notable changes. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/);
versions follow [Semantic Versioning](https://semver.org/). Before 1.0 a minor version may
break; every break is listed here and has a section in [docs/upgrading.md](docs/upgrading.md).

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
  crate root, as before); `seaorm` items are marked as such.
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
- The refusal of a `Cargo.toml` without the feature `seaorm`, and the warning about ungated custom
  files, say `see docs/upgrading.md, Upgrading from 0.1` (was `see README, ...`).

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

[0.3.0]: https://github.com/berecik/django_orm_bridge/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/berecik/django_orm_bridge/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/berecik/django_orm_bridge/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/berecik/django_orm_bridge/releases/tag/v0.1.0
