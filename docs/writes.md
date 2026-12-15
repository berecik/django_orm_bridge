# Writes from Rust

Django's write-time behaviour (defaults, `auto_now`, `on_delete`) as the generated functions
apply it with the feature `seaorm`, for code that writes through SeaORM directly.

The stores ([stores.md](stores.md)) write through these functions; use them yourself when you
write with SeaORM's own API.

Django fills field defaults and `auto_now` in `Model.save()`, and follows `on_delete` in Python:
the database does neither. Each generated model file has:

- **`apply_write_defaults(model, insert)`**, called by the custom file's `before_save`: on insert,
  the default of every column left `NotSet` and the `auto_now_add` timestamps (set even over a value
  given, as Django does); on every save, the `auto_now` timestamps. Defaults applied: JSON
  constants, `Decimal`, `UUID`, `date`, `time`, aware `datetime`, a 2D GEOS `Point` (one without an
  SRID takes the field's, as Django saves it), and the callables `dict`, `list`, `timezone.now`,
  `uuid.uuid4`. A default with no exact Rust form is a comment in that function: set the column
  yourself. That is another callable (a `functools.partial` too), a constant that does not fit the
  column, a naive `datetime` (its instant depends on Django's `TIME_ZONE`), an aware `time`, a
  point in another SRID (Django would transform it), another geometry, or any other object. The
  description (`export`) carries such a constant as `{"kind": "constant", "type": ..., "value":
  <text>}`, and anything else as `{"kind": "opaque", "repr": ...}`.
- **`insert_many(db, rows)`**: `Entity::insert_many` with the write defaults applied to every row.
  The rows of one call may set different columns: a column some row sets is inserted for every
  row, as NULL where a row leaves it `NotSet` and no write default fills it.
- **`update_many()`**: `Entity::update_many()` with the `auto_now` columns already set to now.
- **Secret fields** ([types-and-settings.md](types-and-settings.md#secret-fields)) are `Option<T>`
  on the entity too, `None` meaning "not read". The stores' `save` leaves such a column out of its
  `UPDATE` (the stored secret stays) and refuses a new row with it; a secret set to `Some(value)`
  is written like any column. SeaORM's own `ActiveModel` writes what you give it: `Set(None)` on a
  secret column is a NOT NULL violation, not "keep".
- **`delete_cascade(db, pk)`**: deletes the row as Django's `Model.delete()` does, in one
  transaction, and returns what it deleted as `Deleted { total, by_model }`, Django's `(total,
  {label: n})` (nothing when there is no row `pk`; 0.2 returned the total alone, now `.total`).
  `delete_cascade_many(db, pks)` does the same for several rows in one collector. Like Django's
  collector it finds every row first and writes after: `PROTECT` refuses the whole delete before
  anything is written (`BridgeError::Protected`); `RESTRICT` refuses unless the same delete removes
  the restricting rows; `CASCADE` deletes them in turn (each row once, cycles included);
  `SET_NULL` and `SET_DEFAULT` (a constant default) update them; `DO_NOTHING` and the
  database-level `DB_*` forms are left to the database.
