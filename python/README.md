# django-orm-bridge

Django stays the only schema authority; Rust gets its models generated.

`django-orm-bridge` is a Django app that writes a Rust crate from your Django models: one
plain, serialisable struct per model (serde; builds for `wasm32-unknown-unknown`), which is
also a [SeaORM](https://www.sea-ql.org/SeaORM/) entity when the crate's feature `seaorm` is on.
Model logic marked on the Django model is carried to Rust: `@shared` translates a Python property
or method, `@expression` gives a Django expression to the database as SQL. Each model has Django's
interface in Rust, `Model::objects(&store).filter(..).order_by(..)`, over an in-memory store (no
database, WebAssembly) or PostgreSQL through SeaORM.

```sh
pip install django-orm-bridge
```

```python
INSTALLED_APPS += ["django_orm_bridge"]
```

```python
from django_orm_bridge import expression, shared

class Author(models.Model):
    name = models.CharField(max_length=100)

    @expression(Count("books"))
    def book_count(self) -> int: ...

class Book(models.Model):
    author = models.ForeignKey(Author, on_delete=models.CASCADE, related_name="books")
    title = models.CharField(max_length=200)
    subtitle = models.CharField(max_length=200, null=True)

    @property
    @shared
    def display_title(self) -> str:
        if self.subtitle:
            return f"{self.title}: {self.subtitle}"
        return self.title
```

```sh
python manage.py orm_bridge explain library.Book.display_title      # the Rust it becomes, or why not
python manage.py orm_bridge generate --target rust --out ../models_rs
python manage.py orm_bridge generate --target rust --out ../models_rs --check   # for CI
```

Generated files are rewritten on every run; your own Rust lives in `src/custom/`, which is
created once and never overwritten. Nothing is approximated: what cannot be carried over
exactly is refused with a message that names the model, the member and the line.

Requires Python 3.13+, Django 5.2+; the generated crate needs Rust 1.94+ and the support crate
[`django_orm_bridge`](https://crates.io/crates/django_orm_bridge) 0.3.

- Documentation, one page per topic: <https://github.com/berecik/django_orm_bridge/blob/main/docs/README.md>
- Quickstart: <https://github.com/berecik/django_orm_bridge/blob/main/docs/quickstart.md>
- A complete, tested example: <https://github.com/berecik/django_orm_bridge/tree/main/examples/library>
- For coding agents: [AGENTS.md](https://github.com/berecik/django_orm_bridge/blob/main/AGENTS.md),
  [llms.txt](https://raw.githubusercontent.com/berecik/django_orm_bridge/main/llms.txt)
- Changelog: <https://github.com/berecik/django_orm_bridge/blob/main/CHANGELOG.md>
