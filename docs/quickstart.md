# Quickstart

From a Django project to Rust code that queries its models like Django, in eight steps, each with
the command and what it prints. The code is the example [`examples/library`](../examples/library/README.md).

You need Python 3.13+, Django 5.2+, Rust 1.94+, and a database Django can migrate (the commands
compile `@expression` members on it). The example uses PostgreSQL.

## 1. Install

```sh
pip install django-orm-bridge        # or: uv add django-orm-bridge
```

```python
# settings.py
INSTALLED_APPS = [..., "django_orm_bridge", "library"]
ORM_BRIDGE = {"INCLUDE": ["library"]}    # optional: without it every model is exported
```

## 2. Mark the logic Rust needs on the Django models

```python
from django.db import models
from django.db.models import Count

from django_orm_bridge import expression, shared


class Author(models.Model):
    name = models.CharField(max_length=100)
    born = models.DateField(null=True)

    @expression(Count("books"))           # computed by the database: compiled to SQL
    def book_count(self) -> int: ...


class Tag(models.Model):
    name = models.SlugField(unique=True)


class Book(models.Model):
    author = models.ForeignKey(Author, on_delete=models.CASCADE, related_name="books")
    title = models.CharField(max_length=200)
    subtitle = models.CharField(max_length=200, null=True)
    price = models.DecimalField(max_digits=8, decimal_places=2)
    published = models.DateTimeField(null=True)
    tags = models.ManyToManyField(Tag, related_name="books")

    @property
    @shared                               # translated to Rust
    def display_title(self) -> str:
        if self.subtitle:
            return f"{self.title}: {self.subtitle}"
        return self.title
```

What `@shared` accepts, and every refusal: [decorators.md](decorators.md).

## 3. Migrate

```sh
python manage.py makemigrations library
python manage.py migrate
```

## 4. See what the tool makes of a member

```sh
$ python manage.py orm_bridge explain library.Book.display_title
library.Book.display_title: shared
fn display_title(&self) -> String {
    if self.subtitle().is_some_and(|v| !v.is_empty()) { format!("{}: {}", self.title(), self.subtitle().unwrap()) } else { self.title().to_string() }
}
```

A refused member prints `refused: <file>:<line>: <why>` and exits 1 ([commands.md](commands.md#explain)).

## 5. Generate the crate

```sh
python manage.py orm_bridge generate --target rust --out ../models_rs --crate-name library_models
```

It prints nothing on success. The crate ([generated-crate.md](generated-crate.md)) has one module
per model (`library_models::library::book`), files that are regenerated (`src/generated/`, never
edit them) and files that are yours (`src/custom/`, `Cargo.toml`, `AGENTS.md`).

## 6. Depend on it from Rust

```toml
[dependencies]
library_models = { path = "../models_rs" }                  # plain: no database, builds for WASM
django_orm_bridge = "0.3"
# with PostgreSQL: library_models = { path = "../models_rs", features = ["seaorm"] }
#                  django_orm_bridge = { version = "0.3", features = ["seaorm"] }
```

## 7. Query like Django

Without a database, on the rows Django wrote (`python manage.py orm_bridge parity --rows rows.json`):

```rust
use django_orm_bridge::{MemoryStore, StoreError, types::Decimal};
use library_models::library::book::{self, BookLike, BookShared};

let store = MemoryStore::new(library_models::registry());
store.load_parity_rows(&rows)?;          // rows: Vec<serde_json::Value> read from rows.json
store.mark_all_complete()?;              // it holds every row: relation steps may read them

// Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
let cheap = book::Model::objects(&store)
    .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
    .order_by([book::fields::PUBLISHED.desc()])
    .to_vec()
    .await?;
println!("{}", cheap[0].display_title());                 // The Dispossessed: An Ambiguous Utopia
println!("{}", cheap[0].author(&store).await?.name);       // Ursula K. Le Guin
```

On PostgreSQL the same code takes another store:

```rust
let db = sea_orm::Database::connect(url).await?;
django_orm_bridge::ensure_schema(&db, &library_models::SCHEMA_VERSION).await?;
let store = django_orm_bridge::SeaOrmStore::new(db);
```

The whole program, its output and the PostgreSQL run are in
[`examples/library`](../examples/library/README.md). The interface: [django-interface.md](django-interface.md);
the lookups: [queries.md](queries.md); the stores: [stores.md](stores.md).

## 8. Verify, and keep it current in CI

```sh
python manage.py makemigrations --check --dry-run
python manage.py orm_bridge generate --target rust --out ../models_rs --check   # exit 1 when stale
python manage.py orm_bridge parity --rows rows.json
BRIDGE_ROWS_FILE=$PWD/rows.json cargo test --manifest-path ../models_rs/Cargo.toml   # every row read and written back
cargo check --manifest-path ../models_rs/Cargo.toml --target wasm32-unknown-unknown   # the browser build
```

With a database: `cargo test --features seaorm` ([generated-tests.md](generated-tests.md)).
After every model change: `makemigrations`, `migrate`, `generate`, and commit the migration with
the generated files.
