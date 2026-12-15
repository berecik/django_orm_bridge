# Differences from Django

Where Rust does not do what Django does, or refuses what Django accepts. Everything not listed
here is meant to give Django's answer; a difference not listed is a bug.

**Known limits.** A foreign key to the parent of a multi-table inheritance stops `generate`
(`<app.Child>: no field id to point a relation at`): the child inherits the reverse relation, whose
target field is the parent's key.

A store reads one database, the connection it was given. Django's multi-database features
(`using()`, `db_manager()`, database routers) are not carried: a project that routes models to
several databases must give each store the right connection, and members are translated as if every
model were in the store's database. `using()` is outside the shared interface (`QuerySet.using is
not in the shared interface: the store decides the database`), and a manager bound by
`db_manager()` to a database or to router hints is not plain (`Manager()._db = "<alias>"`).

- Signals and model validation (`clean`, `full_clean`, validators) do not run for writes from Rust.
- A secret field is `Option<T>` in Rust, `None` meaning "not read": `save()` of a row whose secret
  is `None` keeps the stored value (Django's `save()` writes every field, and has no "not read"),
  and refuses a new row with `None` ([types-and-settings.md](types-and-settings.md#secret-fields)).
- SeaORM's own `Entity::insert_many` / `Entity::update_many` skip the write defaults; use the
  generated `insert_many` / `update_many`.
- The generated `update_many` refreshes `auto_now` columns, where Django's `QuerySet.update` does not
  (a queryset's `update` through a store does as Django: no `auto_now`).
- A store's `count()` across a multi-valued relation counts each row once: Django's
  `distinct().count()`, not its plain `count()`.
- A `None` in an `in` list is refused (Django drops it; under `exclude` Django 6.1 matches NULL
  with it, 5.2 and 6.0 drop it there too); a
  decimal beyond 28 significant digits is refused (Django accepts it); ordering by an address,
  JSON, a geometry or bytes is refused.
- A row's primary key cannot be changed through `update` (Django's `filter(pk=..).update(pk=..)`
  can).
- Django's implicit `""` for a non-null text field without a default is not applied: an insert
  that leaves it `NotSet` fails on the `NOT NULL` constraint.
- `DateField` / `TimeField` `auto_now(_add)` take the date or time in the process's local time
  zone (`TZ`), where Django uses its `TIME_ZONE`.
- True division (`/`) by zero gives `inf` or `NaN` where Python raises `ZeroDivisionError`; `//`
  and `%` by zero panic where Python raises.
- Integers are `i64`: arithmetic that leaves its range overflows where Python's integers grow.
  True division converts both integers to `f64` first, so above 2^53 it can differ from Python,
  which divides the exact integers, and Python raises `OverflowError` for an integer too large for
  a float where Rust's `i64` never is.
- `delete_cascade` reports only the first refusal, uses one error variant
  (`BridgeError::Protected`) for both `PROTECT` and `RESTRICT`, and does not mirror signals,
  multi-table inheritance parents or generic relations.
- The key of an automatic many-to-many table (`User.groups.through`) is described as the
  migration state builds it under the current `DEFAULT_AUTO_FIELD`, which is what a migration
  creates today. A table created before that setting changed keeps its older key type; the export
  cannot see that, and the smoke test (reading the key back) fails on it.
- Setters are not translated, nor members that follow a relation on a model that is not a
  `SharedModel`, nor the writes inside a member (`save`, `create`, `update`, `delete`) in 0.5;
  write them natively. A member that follows a relation reads the related row from the store each
  time it names it (Django caches it on the instance). So are members that read a field of a multi-table parent (a child inherits them: override
  them in the child with `@shared(rust="native")`), and `.url` of a file field on a storage other
  than the plain `FileSystemStorage`.
- In a `@shared` member: `values_list(f, flat=True)` of a `distinct()` queryset is refused (Django
  removes duplicate values; the stores give one value per row), a slice needs an order (Django's
  unordered rows are the database's), the stores order by the key last where Django leaves ties to
  the database (order totally), and a relation to a model whose default manager leaves rows out is
  refused (the stores have every row; use `<Model>.shared.filter(...)`).
- Geometry is 2D; columns with a third coordinate stop generation.
- The SQL of an `@expression` member is compiled by the installed Django, and Django versions
  write it differently (5.2 writes `U0."id"` where 6.1 writes `"U0"."id"`). The generated crate,
  and so `generate --check`, depend on the Django version: generate and check with the Django
  version the project runs (pin it in the project's lock file).
