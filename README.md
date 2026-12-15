# django_orm_bridge

[![PyPI](https://img.shields.io/pypi/v/django-orm-bridge)](https://pypi.org/project/django-orm-bridge/)
[![crates.io](https://img.shields.io/crates/v/django_orm_bridge)](https://crates.io/crates/django_orm_bridge)
[![docs.rs](https://img.shields.io/docsrs/django_orm_bridge)](https://docs.rs/django_orm_bridge)
[![License: MIT](https://img.shields.io/crates/l/django_orm_bridge)](LICENSE)

django_orm_bridge generates a Rust crate from Django models, so Rust code (a service, a WebAssembly
client, an offline cache) works with the same models as the Django project without defining them
twice. The crate has one plain, serialisable struct per model (serde; it builds for
`wasm32-unknown-unknown`), and with its feature `seaorm` the same structs are SeaORM entities.
Model logic marked on the Django model is carried over: `@shared` translates a Python property to
Rust, `@expression` compiles a Django expression to SQL. Each model has Django's interface in
Rust, `Model::objects(&store).filter(..).order_by(..)`, over a store you choose: `MemoryStore`
(rows in memory, no database) or `SeaOrmStore` (PostgreSQL). What cannot be carried over exactly
is refused with a message naming the model and the member or field (for a member, the file and
line too); nothing is approximated.

**The rule it enforces: Django is the only schema authority.** Tables, columns, keys and
migrations are defined by Django models and Django migrations, nowhere else. The Rust crate is
generated from the models, never written by hand where the generator owns it, and it refuses
(`ensure_schema`) a database whose applied migrations are not the ones it was generated from.

## Install

```sh
pip install django-orm-bridge        # or: uv add django-orm-bridge
```

Add `"django_orm_bridge"` to `INSTALLED_APPS`. The generated crate depends on the support crate
[`django_orm_bridge`](https://crates.io/crates/django_orm_bridge) from crates.io
(`django_orm_bridge = "0.3"`). The Python package lives in `python/`, the support crate in `rust/`.

## In one page

From [`examples/library`](examples/library/README.md); the test suite checks that this code is
the example's and runs it. The Django models (abridged: the example also has `Author.born` and a
`Tag` model), with one member of each kind:

```python
from django_orm_bridge import expression, shared

class Author(models.Model):
    name = models.CharField(max_length=100)

    @expression(Count("books"))            # SQL, computed by the database
    def book_count(self) -> int: ...

class Book(models.Model):
    author = models.ForeignKey(Author, on_delete=models.CASCADE, related_name="books")
    title = models.CharField(max_length=200)
    subtitle = models.CharField(max_length=200, null=True)
    price = models.DecimalField(max_digits=8, decimal_places=2)
    published = models.DateTimeField(null=True)

    @property
    @shared                                # translated to Rust
    def display_title(self) -> str:
        if self.subtitle:
            return f"{self.title}: {self.subtitle}"
        return self.title
```

Two commands, where `manage.py` is, on a migrated database:

```sh
python manage.py orm_bridge generate --target rust --out ../models_rs --crate-name library_models
python manage.py orm_bridge parity --rows rows.json      # every row, in the models' JSON form
```

Rust, querying them like Django: without a database on a `MemoryStore`, or on PostgreSQL with the
feature `seaorm` and a `SeaOrmStore`; the query code is the same.

```rust
use django_orm_bridge::{MemoryStore, StoreError, types::Decimal};
use library_models::library::book::{self, BookLike, BookShared};

let store = MemoryStore::new(library_models::registry());
store.load_parity_rows(&rows)?;          // the rows of rows.json
store.mark_all_complete()?;
// or: let store = SeaOrmStore::new(sea_orm::Database::connect(url).await?);

// Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
let cheap = book::Model::objects(&store)
    .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
    .order_by([book::fields::PUBLISHED.desc()])
    .to_vec()
    .await?;
println!("{}", cheap[0].display_title());                 // The Dispossessed: An Ambiguous Utopia
println!("{}", cheap[0].author(&store).await?.name);       // Ursula K. Le Guin

// Book.objects.get(title="Dune")
match book::Model::objects(&store).get(book::fields::TITLE.exact("Dune")).await {
    Err(StoreError::DoesNotExist { model }) => println!("DoesNotExist ({model})"),   // DoesNotExist (library.Book)
    Err(other) => return Err(other.into()),
    Ok(found) => println!("found {}", found.id),
}
```

Step by step: [docs/quickstart.md](docs/quickstart.md).

## What you get

- **A generated crate** with one struct per model, plain or with SeaORM, regenerated files kept
  apart from yours: [docs/generated-crate.md](docs/generated-crate.md).
- **Django's JSON** for every field kind, so rows Django wrote read and write back unchanged:
  [docs/json-form.md](docs/json-form.md).
- **Model logic from Django**: `@shared`, `@expression`, `rust="native"`, with the accepted subset
  and every refusal: [docs/decorators.md](docs/decorators.md).
- **Django's interface in Rust**: `objects`, lazy querysets, relation accessors, `save`, `delete`,
  `DoesNotExist`: [docs/django-interface.md](docs/django-interface.md).
- **Queries as data**, typed lookups with Django's rules, a canonical JSON form:
  [docs/queries.md](docs/queries.md).
- **Two stores** under one contract, both tested against Django's own answers:
  [docs/stores.md](docs/stores.md).
- **Django's write-time behaviour** (defaults, `auto_now`, `on_delete`) with SeaORM:
  [docs/writes.md](docs/writes.md); **a schema check** at start-up:
  [docs/schema-check.md](docs/schema-check.md).
- **Generated tests** that prove Rust reads Django's data and computes what Python computes:
  [docs/generated-tests.md](docs/generated-tests.md).
- **A CLI** with `--check` for CI and `explain`: [docs/commands.md](docs/commands.md).
- The rest: [types and settings](docs/types-and-settings.md),
  [differences from Django](docs/differences-from-django.md), [cookbook](docs/cookbook.md),
  [upgrading](docs/upgrading.md), [developing](docs/developing.md); the index is
  [docs/README.md](docs/README.md).

## Supported versions

The policy: the newest feature release of Python, Django and Rust, and the two before it. The
floors today, each checked in CI (`python_floor`, `rust_floor`) as well as the newest releases:

| | Floor | Newest tested |
|---|---|---|
| Python | 3.13 (`requires-python`) | 3.15 |
| Django | 5.2 | 6.1 |
| Rust | 1.94 (`rust-version` of the support crate and of the generated `Cargo.toml`) | 1.96 |

## For coding agents (Claude Code, and others)

- [AGENTS.md](AGENTS.md): the rules, for a project that uses the tool and for this repository;
  every generated crate also gets an `AGENTS.md` of its own. In detail:
  [docs/for-agents.md](docs/for-agents.md).
- A Claude Code skill (`skills/django-orm-bridge/`), installed as a plugin:
  `/plugin marketplace add berecik/django_orm_bridge`, then
  `/plugin install django-orm-bridge@django-orm-bridge`.
- [llms.txt](llms.txt): an index of the documentation with raw URLs, one page at a time;
  [llms-full.txt](llms-full.txt): this README and every docs page in one file.
- [Context7](https://context7.com): the library is listed there; `context7.json` sets what it
  indexes and its rules.
- `python manage.py orm_bridge explain <app.Model>[.<member>] [--format json]`: what the tool makes
  of a model or member (the Rust method, the SQL, or the refusal) without generating anything.

## Project

The public repository is [github.com/berecik/django_orm_bridge](https://github.com/berecik/django_orm_bridge).
It mirrors the GitLab repository where the work and the pipeline run.
[CHANGELOG.md](CHANGELOG.md) · [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) ·
[MIT license](LICENSE)
