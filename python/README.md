# django-orm-bridge

Django stays the only schema authority; Rust gets its models generated.

`django-orm-bridge` is a Django app that writes a Rust crate from your Django models: one
plain, serialisable struct per model (serde; builds for `wasm32-unknown-unknown`), which is
also a [SeaORM](https://www.sea-ql.org/SeaORM/) entity when the crate's feature `seaorm` is on:
relations, Django's write-time defaults, `on_delete`, and a check that the database has the
migrations the crate was generated from. Model logic marked on the Django model is carried to
Rust: `@shared` translates a Python property or method, `@expression` gives a Django expression
to the database as SQL.

```sh
pip install django-orm-bridge
```

```python
INSTALLED_APPS += ["django_orm_bridge"]
```

```python
from django_orm_bridge import expression, shared

class Product(models.Model):
    price_cents = models.IntegerField(default=0)

    @property
    @shared
    def tier(self) -> str:
        return "premium" if self.price_cents >= 10000 else "standard"

class Shop(models.Model):
    @expression(Count("products"))
    def product_count(self) -> int: ...
```

```sh
python manage.py orm_bridge generate --target rust --out ../models_rs
python manage.py orm_bridge generate --target rust --out ../models_rs --check   # for CI
```

Generated files are rewritten on every run; your own Rust lives in `src/custom/`, which is
created once and never overwritten. Nothing is approximated: what cannot be carried over
exactly is refused with a message that names the model, the member and the line.

Requires Python 3.13+, Django 5.2+; the generated crate needs Rust 1.94+ and the support crate
[`django_orm_bridge`](https://crates.io/crates/django_orm_bridge).

Full documentation: <https://github.com/berecik/django_orm_bridge#readme>.
For coding agents: [AGENTS.md](https://github.com/berecik/django_orm_bridge/blob/main/AGENTS.md).
