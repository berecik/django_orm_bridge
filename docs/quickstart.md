# Quickstart

From an empty directory to Rust that queries Django models like Django, with and without a
database: every command and every file, in order. It builds the example `examples/library`.

You need Python 3.13+, Rust 1.94+, Docker (or another PostgreSQL server), and nothing else.
**django_orm_bridge needs PostgreSQL** (PostGIS only when the models use geometry fields): its
commands refuse another database, because the `@expression` SQL, the column types and the
generated code are PostgreSQL's.

## 1. A PostgreSQL database

```sh
docker run -d --name library-db -e POSTGRES_PASSWORD=postgres -e POSTGRES_DB=library_example \
  -p 127.0.0.1:5432:5432 postgres:18
```

## 2. A Django project with one app

```sh
mkdir library && cd library
python3 -m venv .venv && . .venv/bin/activate
pip install django-orm-bridge "psycopg[binary]"
django-admin startproject library_project .
python manage.py startapp library
```

In `library_project/settings.py`, add the two apps, point `DATABASES` at the database, and limit
the export to the app (without `ORM_BRIDGE` every installed model is exported):

```python
INSTALLED_APPS = [
    # ... Django's apps, as startproject wrote them ...
    "django_orm_bridge",
    "library",
]

DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.postgresql",
        "HOST": "127.0.0.1",
        "PORT": "5432",
        "NAME": "library_example",
        "USER": "postgres",
        "PASSWORD": "postgres",
    }
}

ORM_BRIDGE = {"INCLUDE": ["library"]}
```

## 3. The models, with the logic Rust needs marked on them

`library/models.py`:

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

`@shared` translates `display_title` to Rust; `@expression` compiles `book_count` to SQL. What
`@shared` accepts, and every refusal: [decorators.md](decorators.md).

## 4. Migrate, and add rows

```sh
python manage.py makemigrations library
python manage.py migrate
```

`library/fixtures/library.json` (three authors, three tags, four books):

<!-- file: examples/library/library/fixtures/library.json -->
```json
[
  {"model": "library.author", "pk": 1, "fields": {"name": "Ursula K. Le Guin", "born": "1929-10-21"}},
  {"model": "library.author", "pk": 2, "fields": {"name": "Stanisław Lem", "born": "1921-09-12"}},
  {"model": "library.author", "pk": 3, "fields": {"name": "Anonymous", "born": null}},
  {"model": "library.tag", "pk": 1, "fields": {"name": "sf"}},
  {"model": "library.tag", "pk": 2, "fields": {"name": "classic"}},
  {"model": "library.tag", "pk": 3, "fields": {"name": "essays"}},
  {"model": "library.book", "pk": 1, "fields": {"author": 1, "title": "A Wizard of Earthsea", "subtitle": null, "price": "9.99", "published": "1968-11-01T00:00:00Z", "tags": [2]}},
  {"model": "library.book", "pk": 2, "fields": {"author": 1, "title": "The Dispossessed", "subtitle": "An Ambiguous Utopia", "price": "12.50", "published": "1974-05-01T00:00:00Z", "tags": [1, 2]}},
  {"model": "library.book", "pk": 3, "fields": {"author": 2, "title": "Solaris", "subtitle": null, "price": "11.00", "published": "1961-06-01T00:00:00Z", "tags": [1, 2]}},
  {"model": "library.book", "pk": 4, "fields": {"author": 2, "title": "Summa Technologiae", "subtitle": null, "price": "24.90", "published": null, "tags": [3]}}
]
```

```sh
python manage.py loaddata library          # Installed 10 object(s) from 1 fixture(s)
```

## 5. See what the tool makes of a member

```sh
$ python manage.py orm_bridge explain library.Book.display_title
library.Book.display_title: shared
fn display_title(&self) -> String {
    if self.subtitle().is_some_and(|v| !v.is_empty()) { format!("{}: {}", self.title(), self.subtitle().unwrap()) } else { self.title().to_string() }
}
```

A refused member prints `refused: <file>:<line>: <why>` and exits 1 ([commands.md](commands.md#explain)).

## 6. Generate the crate, and write the rows as JSON

```sh
python manage.py orm_bridge generate --target rust --out models_rs --crate-name library_models
python manage.py orm_bridge parity --rows rows.json
```

`generate` prints nothing on success. The crate ([generated-crate.md](generated-crate.md)) has one
module per model (`library_models::library::book`), files that are regenerated (`src/generated/`,
never edit them) and files that are yours (`src/custom/`, `Cargo.toml`, `AGENTS.md`). `rows.json`
holds every row in the models' [JSON form](json-form.md).

The SQL of `@expression` members is compiled by the installed Django, and Django releases write
it differently: generate (and `generate --check`) with the Django version the project runs.

## 7. Query without a database

```sh
cargo new offline
```

`offline/Cargo.toml`:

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

`offline/src/main.rs`:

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

```sh
cd offline && cargo run && cd ..
```

<!-- output: offline -->
```text
The Dispossessed: An Ambiguous Utopia | 12.50
A Wizard of Earthsea | 9.99
Solaris | 11.00
The Dispossessed is by Ursula K. Le Guin
Dune: DoesNotExist (library.Book)
```

This build has no database crate; `cargo check --target wasm32-unknown-unknown` passes on it.

## 8. Query PostgreSQL

The same queries through `SeaOrmStore`, with the crate's feature `seaorm`, plus a filter on the
`@expression` member, which the database computes:

```sh
cargo new postgres
```

`postgres/Cargo.toml`:

<!-- file: examples/library/postgres/Cargo.toml -->
```toml
[package]
name = "library_postgres"
version = "0.1.0"
edition = "2024"

[dependencies]
library_models = { path = "../models_rs", features = ["seaorm"] }
django_orm_bridge = { version = "0.5", features = ["seaorm"] }
sea-orm = { version = "1.1", default-features = false, features = ["sqlx-postgres", "runtime-tokio-rustls"] }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

`postgres/src/main.rs`:

<!-- file: examples/library/postgres/src/main.rs -->
```rust
use django_orm_bridge::types::Decimal;
use django_orm_bridge::{SeaOrmStore, StoreError};
use library_models::library::author;
use library_models::library::book::{self, BookLike, BookShared};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL")?;
    let db = sea_orm::Database::connect(url.as_str()).await?;
    // refuses a database whose applied migrations are not those the crate was generated from
    django_orm_bridge::ensure_schema(&db, &library_models::SCHEMA_VERSION).await?;
    let store = SeaOrmStore::new(db);

    // Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
    let cheap = book::Model::objects(&store)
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
        cheap[0].author(&store).await?.name
    );

    // Book.objects.get(title="Dune")
    match book::Model::objects(&store)
        .get(book::fields::TITLE.exact("Dune"))
        .await
    {
        Err(StoreError::DoesNotExist { model }) => println!("Dune: DoesNotExist ({model})"),
        Err(other) => return Err(other.into()),
        Ok(found) => println!("Dune: {}", found.id),
    }

    // Author.objects.filter(book_count__gte=2).order_by("name"): the @expression member, in SQL
    let busy = author::Model::objects(&store)
        .filter(author::expressions::BOOK_COUNT.gte(2))
        .order_by([author::fields::NAME.asc()])
        .values_list(author::fields::NAME)
        .await?;
    println!("Authors with two books or more: {}", busy.join(", "));
    Ok(())
}
```

```sh
cd postgres && DATABASE_URL=postgres://postgres:postgres@127.0.0.1:5432/library_example cargo run && cd ..
```

<!-- output: postgres -->
```text
The Dispossessed: An Ambiguous Utopia | 12.50
A Wizard of Earthsea | 9.99
Solaris | 11.00
The Dispossessed is by Ursula K. Le Guin
Dune: DoesNotExist (library.Book)
Authors with two books or more: Stanisław Lem, Ursula K. Le Guin
```

## 9. Verify, and keep it current in CI

```sh
python manage.py makemigrations --check --dry-run
python manage.py orm_bridge generate --target rust --out models_rs --check   # exit 1 when stale
BRIDGE_ROWS_FILE=$PWD/rows.json cargo test --manifest-path models_rs/Cargo.toml   # every row read and written back
cargo check --manifest-path models_rs/Cargo.toml --target wasm32-unknown-unknown  # the browser build
```

With a database: `cargo test --features seaorm` in `models_rs` ([generated-tests.md](generated-tests.md)).
After every model change: `makemigrations`, `migrate`, `generate`, and commit the migration with
the generated files.

Every file above is a file of [`examples/library`](../examples/library/README.md), and the test
suite builds and runs both programs and compares their output with this page
(`python/tests/test_example_library.py`). Next: the interface ([django-interface.md](django-interface.md)),
the lookups ([queries.md](queries.md)), choosing a store ([stores.md](stores.md)).

A complete application: [family_todo](https://github.com/berecik/family_todo), Django, a Rust
service on the data API and a React and a Flutter front ([README](../README.md#example-application)).
