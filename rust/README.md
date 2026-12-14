# django_orm_bridge

Support crate for the Rust models that
[django-orm-bridge](https://pypi.org/project/django-orm-bridge/) generates from Django models.
You normally do not write code against it first: the Django app generates a crate with one
struct per Django model, and that crate depends on this one.

Two builds:

- **default**: no database crate; builds for `wasm32-unknown-unknown`. `Geometry` (PostGIS
  values with serde), the plain field types (`types::{DateTime, Date, Time, Decimal, Uuid, Json}`),
  serde helpers that write values exactly as Django does, the Python-compatible helpers the
  translated model members use, `SchemaVersion`.
- **`seaorm`** (feature): the SeaORM conversions of `Geometry`, Django's write-time behaviour
  (`write`), and `ensure_schema`, which refuses a database whose applied Django migrations are
  not the ones the models were generated from.

```toml
[dependencies]
django_orm_bridge = "0.2"                                         # data only, WASM
# django_orm_bridge = { version = "0.2", features = ["seaorm"] }  # with a database
```

Minimum Rust: 1.94. Documentation of the whole tool:
<https://github.com/berecik/django_orm_bridge#readme>.
