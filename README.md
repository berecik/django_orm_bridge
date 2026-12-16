# django_orm_bridge

[![PyPI](https://img.shields.io/pypi/v/django-orm-bridge)](https://pypi.org/project/django-orm-bridge/)
[![crates.io](https://img.shields.io/crates/v/django_orm_bridge)](https://crates.io/crates/django_orm_bridge)
[![docs.rs](https://img.shields.io/docsrs/django_orm_bridge)](https://docs.rs/django_orm_bridge)
[![License: MIT](https://img.shields.io/crates/l/django_orm_bridge)](LICENSE)

django_orm_bridge generates a Rust crate from Django models on **PostgreSQL** (PostGIS for
geometry fields; other databases are refused), so Rust code (a service, a WebAssembly
client, an offline cache) works with the same models as the Django project without defining them
twice. The crate has one plain, serialisable struct per model (serde; it builds for
`wasm32-unknown-unknown`), and with its feature `seaorm` the same structs are SeaORM entities.
Model logic marked on the Django model is carried over: `@shared` translates a Python property to
Rust (on a `SharedModel`, also one that uses querysets, relations and other members: it takes the
store in Rust), `@expression` compiles a Django expression to SQL. Each model has Django's interface in
Rust, `Model::objects(&store).filter(..).order_by(..)`, over a store you choose: `MemoryStore`
(rows in memory, no database), `SeaOrmStore` (PostgreSQL), or `RemoteStore` (feature `remote`:
the rows are in a service, which answers through `serve` under a `Policy` that allows nothing by
default). What cannot be carried over exactly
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

The project's database must be PostgreSQL. Add `"django_orm_bridge"` to `INSTALLED_APPS`. The
generated crate depends on the support crate [`django_orm_bridge`](https://crates.io/crates/django_orm_bridge) from crates.io
(`django_orm_bridge = "0.5"`). The Python package lives in `python/`, the support crate in `rust/`.

## In one page

The example [`examples/library`](examples/library/README.md), whose files these are (the test
suite compares them and runs the program); [docs/quickstart.md](docs/quickstart.md) has every
step, from an empty directory, and the PostgreSQL program. The Django models, with one member of
each kind and one `@shared` member that uses the database on a `SharedModel` (`library/models.py`):

<!-- file: examples/library/library/models.py -->
```python
from django.db import models
from django.db.models import Count

from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel


class Author(SharedModel):
    name = models.CharField(max_length=100)
    born = models.DateField(null=True)

    @expression(Count("books"))
    def book_count(self) -> int: ...

    @property
    @shared
    def latest_title(self) -> str | None:
        book = self.books.filter(published__isnull=False).order_by("-published").first()
        if book is None:
            return None
        return book.display_title


class Tag(models.Model):
    name = models.SlugField(unique=True)


class Book(SharedModel):
    author = models.ForeignKey(Author, on_delete=models.CASCADE, related_name="books")
    title = models.CharField(max_length=200)
    subtitle = models.CharField(max_length=200, null=True)
    price = models.DecimalField(max_digits=8, decimal_places=2)
    published = models.DateTimeField(null=True)
    tags = models.ManyToManyField(Tag, related_name="books")

    @property
    @shared
    def display_title(self) -> str:
        if self.subtitle:
            return f"{self.title}: {self.subtitle}"
        return self.title
```

On a migrated PostgreSQL database with rows (`manage.py migrate`, `manage.py loaddata library`):

```sh
python manage.py orm_bridge generate --target rust --out models_rs --crate-name library_models
python manage.py orm_bridge parity --rows rows.json      # every row, in the models' JSON form
```

A Rust program that queries them like Django without a database (`offline/Cargo.toml`, then
`offline/src/main.rs`):

<!-- file: examples/library/offline/Cargo.toml -->
```toml
[package]
name = "library_offline"
version = "0.1.0"
edition = "2024"

[dependencies]
library_models = { path = "../models_rs" }
django_orm_bridge = "0.5"
pollster = "0.4"
serde_json = "1"
```

<!-- file: examples/library/offline/src/main.rs -->
```rust
use django_orm_bridge::types::Decimal;
use django_orm_bridge::{MemoryStore, StoreError};
use library_models::library::book::{self, BookLike, BookShared};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // the rows Django wrote with `python manage.py orm_bridge parity --rows rows.json`
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string("../rows.json")?)?;
    let store = MemoryStore::new(library_models::registry());
    store.load_parity_rows(&rows)?;
    store.mark_all_complete()?; // it holds every row, so queries may answer from them
    pollster::block_on(query(&store))?;
    Ok(())
}

async fn query(store: &MemoryStore) -> Result<(), StoreError> {
    // Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
    let cheap = book::Model::objects(store)
        .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
        .order_by([book::fields::PUBLISHED.desc()])
        .to_vec()
        .await?;
    for b in &cheap {
        println!("{} | {}", b.display_title(), b.price); // display_title is the @shared member
    }
    println!(
        "{} is by {}",
        cheap[0].title,
        cheap[0].author(store).await?.name
    );

    // Book.objects.get(title="Dune")
    match book::Model::objects(store)
        .get(book::fields::TITLE.exact("Dune"))
        .await
    {
        Err(StoreError::DoesNotExist { model }) => println!("Dune: DoesNotExist ({model})"),
        Err(other) => return Err(other),
        Ok(found) => println!("Dune: {}", found.id),
    }
    Ok(())
}
```

`cargo run` in `offline/` prints:

<!-- output: offline -->
```text
The Dispossessed: An Ambiguous Utopia | 12.50
A Wizard of Earthsea | 9.99
Solaris | 11.00
The Dispossessed is by Ursula K. Le Guin
Dune: DoesNotExist (library.Book)
```

On PostgreSQL the same code takes `SeaOrmStore::new(db)` in place of the `MemoryStore`, with the
feature `seaorm` ([quickstart, step 8](docs/quickstart.md#8-query-postgresql)). On a front, it takes
a `RemoteStore` connected to a service that serves the same models
([the example's server and client](examples/library/README.md#the-data-api-a-server-and-a-client)).

## Example application

[family_todo](https://github.com/berecik/family_todo) is a complete application on
django_orm_bridge 0.5, in a repository of its own: a family shares todo lists. It has the three
layers of [docs/layers.md](docs/layers.md), one per folder:

- **`backend/`, Django**: the only schema. Families, memberships, invitations, lists, todos and
  login tokens are `SharedModel`s, with `@shared` members (`Todo.label`, `Todo.is_assigned`) and
  an `@expression` member (`TodoList.open_count`); the password and token hashes are secret
  fields (`ORM_BRIDGE` in
  [`backend/family_todo/settings.py`](https://github.com/berecik/family_todo/blob/main/backend/family_todo/settings.py)).
- **`models_rs/`** and **`contract/models.json`**: the crate `generate` writes and the description
  `export` writes (`make bridge`; `make bridge-check` runs both with `--check`).
- **`api/`, Rust (axum)**: authenticates against the password hashes Django stored, refuses a
  database whose migrations differ (`ensure_schema`), and serves the models with `serve` on
  `SeaOrmStore` under a `Policy` built from `Policy::deny_all()`
  ([`api/src/data.rs`](https://github.com/berecik/family_todo/blob/main/api/src/data.rs),
  [`api/src/policy.rs`](https://github.com/berecik/family_todo/blob/main/api/src/policy.rs)), on a
  WebSocket at `GET /ws`: the token in the `Authorization` header natively, in a subprotocol in
  the browser, with limits per user and per connection.
- **`front/provider`**: one Rust crate holding the `RemoteStore` on the same generated crate,
  built for WebAssembly for the React app (`front/web`) and through flutter_rust_bridge for the
  Flutter app (`front/mobile`).

`make demo` runs the Django admin and the service on demo data; `make demo-check` checks Django,
the generated models on `SeaOrmStore` and `MemoryStore`, and the data API on the same rows. Its
[README](https://github.com/berecik/family_todo/blob/main/README.md) has the commands, the fronts
included.

## What you get

- **A generated crate** with one struct per model, plain or with SeaORM, regenerated files kept
  apart from yours: [docs/generated-crate.md](docs/generated-crate.md).
- **Django's JSON** for every field kind, so rows Django wrote read and write back unchanged:
  [docs/json-form.md](docs/json-form.md).
- **Model logic from Django**: `@shared`, `@expression`, `rust="native"`, with the accepted subset
  and every refusal: [docs/decorators.md](docs/decorators.md); members that use the database on a
  `SharedModel`, whose shared interface is the same in Python and Rust: [docs/shared-model.md](docs/shared-model.md).
- **Django's interface in Rust**: `objects`, lazy querysets, relation accessors, `save`, `delete`,
  `DoesNotExist`: [docs/django-interface.md](docs/django-interface.md).
- **Queries as data**, typed lookups with Django's rules, a canonical JSON form:
  [docs/queries.md](docs/queries.md).
- **Three stores** under one contract, tested against Django's own answers:
  [docs/stores.md](docs/stores.md).
- **The data API** (feature `remote`): a front's `RemoteStore`, the service's `serve`, a `Policy`
  that allows nothing by default, protocol 1 over a WebSocket (on Tokio, and in the browser with
  the caller's token as a subprotocol; the close code of a session the service ended reaches the
  front, `RemoteStore::closed_with`): [docs/remote.md](docs/remote.md), its known gaps in
  [docs/roadmap.md](docs/roadmap.md);
  the three layers of an application and what is written once in each:
  [docs/layers.md](docs/layers.md).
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
floors today, each checked in CI (`python_floor`, `end_to_end_floor`, `rust_floor`) as well as the
newest releases:

| | Floor | Newest tested |
|---|---|---|
| Python | 3.13 (`requires-python`) | 3.15 |
| Django | 5.2 | 6.1 |
| Rust | 1.94 (`rust-version` of the support crate and of the generated `Cargo.toml`) | 1.96 |
| PostgreSQL (PostGIS for geometry fields) | what the Django release requires (14 for Django 5.2); only 18 is tested | 18 (PostGIS 3.6) |
| SeaORM (feature `seaorm`) | 1.1.x (SQLx 0.8) | 1.1.20 |

0.5 is built on **SeaORM 1.1.x** (SQLx 0.8); the data API's WebSocket transports on
**tokio-tungstenite 0.30** (feature `remote-tokio`). The support crate's public API names types of
SeaORM, chrono, rust_decimal, uuid, serde_json and ipnetwork (`types::IpNetwork` is ipnetwork
0.20, SeaORM 1.1's, in the plain build too), and with `remote-tokio` those of tokio-tungstenite
(`remote::tokio::WebSocket::from_stream` takes its `WebSocketStream`), so a new major version of
any of them is a breaking release of this crate; SeaORM 2 support is planned as such a release. `python_floor` runs the
tests without Cargo and `end_to_end_floor` the Cargo tests (the generated crates, their proof
against Django, the example) on the floors of Python and Django.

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
