# The schema check: `ensure_schema`

At start-up, refuse a database whose applied Django migrations are not the ones the crate was
generated from (feature `seaorm`).

```rust
django_orm_bridge::ensure_schema(&db, &django_models::SCHEMA_VERSION).await?;
```

Compares `django_migrations` with the migrations the crate was generated from, for the apps the
crate covers (rows of other apps are ignored): every expected migration must be applied and no
other migration of those apps may be. A squashed migration counts as applied when it is or when
everything it replaces is, and what it replaces is never unexpected. `hash` identifies the
generated list and is not compared. Errors: `BridgeError::Schema { missing, unexpected }` and
`BridgeError::NoMigrationsTable`. Call it on a connection, not inside a transaction (a missing
table aborts the transaction).

Once a squash is transitioned (the migrations it replaced deleted from the app, and its `replaces`
removed), Django ignores the rows those migrations left in `django_migrations`; `ensure_schema`
reports them as unexpected. Clear them with `python manage.py migrate <app> --prune` (or delete the rows
by app and name).
