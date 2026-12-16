# django_orm_bridge

Support crate for the Rust models that
[django-orm-bridge](https://pypi.org/project/django-orm-bridge/) generates from Django models.
The Django app generates a crate with one struct per Django model, and that crate depends on
this one. You use this crate's types through the generated models: `Model::objects(&store)`, the
stores, the queries, the errors.

Two builds:

- **default**: no database crate; builds for `wasm32-unknown-unknown`. Django's queryset
  interface (`QuerySet`, `Query`, typed lookups, a canonical JSON form), the `Store` trait and
  `MemoryStore` (rows held in memory, every query evaluated in plain Rust), the model metadata
  (`BridgeModel`), `Geometry`, the plain field types (`types::{DateTime, Date, Time, Decimal, Uuid,
  Json, IpNetwork}`), serde helpers that write values exactly as Django does, the
  Python-compatible helpers the translated model members use, `SchemaVersion`.
- **`seaorm`** (feature): `SeaOrmStore` (the store of a PostgreSQL database Django migrated), the
  SeaORM conversions of `Geometry`, Django's write-time behaviour (defaults, `auto_now`,
  `on_delete`), and `ensure_schema`, which refuses a database whose applied Django migrations are
  not the ones the models were generated from.

```toml
[dependencies]
django_orm_bridge = "0.5"                                         # data and MemoryStore, WASM
# django_orm_bridge = { version = "0.5", features = ["seaorm"] }  # with PostgreSQL
```

Minimum Rust: 1.94. API reference: <https://docs.rs/django_orm_bridge>. Documentation of the
whole tool, one page per topic: <https://github.com/berecik/django_orm_bridge/blob/main/docs/README.md>;
a complete, tested example: <https://github.com/berecik/django_orm_bridge/tree/main/examples/library>.
