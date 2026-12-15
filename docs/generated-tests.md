# The generated tests

The three tests every generated crate has: `serde.rs` (Django's rows read and written back,
without a database), `smoke.rs` and `parity.rs` (with the feature `seaorm` and a database).

`tests/serde.rs` runs in the plain build; the other two need the feature and the database of
`DATABASE_URL`. A CI job for a generated crate, with `rows.json` and `parity.json` written by
`manage.py orm_bridge parity --rows rows.json --out parity.json` on the same database, here into
the crate's directory (a relative path in `BRIDGE_ROWS_FILE` and `BRIDGE_PARITY_FILE` is read
from the directory `cargo test` runs in; when a file cannot be read, the test fails naming the
path it tried):

```sh
BRIDGE_ROWS_FILE=rows.json cargo test                     # plain: serde.rs
DATABASE_URL=... BRIDGE_PARITY_FILE=parity.json BRIDGE_MEDIA_URL=... cargo test --features seaorm
cargo check --target wasm32-unknown-unknown               # the plain build for the browser
```

`parity --rows` is what the serde test reads: the rows Django holds, in the JSON form, so the
test proves that Rust reads Django's data and writes it as Django would, without a database. Each
entry is `{"model": "app.Model", "row": {...}}`; a model with `FloatField` columns also gets
`"floats"`, the exact bits of each as hex (`{"value": "0x3fb999999999999a", "maybe": null}`), which
the test compares with `f64::to_bits()` of the field read: comparing JSON numbers as numbers
would not catch a lossy parse, nor tell `-0.0` from `0.0`.

- **`tests/serde.rs`** reads every row of `manage.py orm_bridge parity --rows rows.json` as its
  model and writes it back, comparing the JSON exactly: `BRIDGE_ROWS_FILE=rows.json cargo test
  --test serde`. A datetime is written in Django's current time zone; a naive one (`USE_TZ =
  False`) stops `parity --rows`, as the JSON form needs an offset. It fails on a model the
  crate does not have, on a row that differs or does not read, and on a file with entries none of
  which it compared. Without `BRIDGE_ROWS_FILE` it is skipped.

- **`tests/smoke.rs`** first calls `ensure_schema`, then inserts one row of every managed model,
  parents first, from the type map's samples, reads it back and compares every column it set,
  updates one column and compares it, and deletes its rows children first through
  `delete_cascade`. It runs in a transaction with constraints checked immediately and rolls it
  back, so it leaves no rows behind even when it fails (sequences of auto-increment keys still
  advance). Unmanaged models are not inserted.
  A model that needs a row of itself, or a cycle of non-nullable relations, stops generation:
  `smoke test: cycle of required relations through <models>`.
  The invented samples (`1`, `"1"`, a date in 2000, ...) know nothing of a model's
  `CheckConstraint`s: a model with check constraints and no sample given carries a comment saying
  so (the description lists them as `"check_constraints"`). Give a field its sample with
  `ORM_BRIDGE["SAMPLES"] = {"app.Model.field": value}` (an `int`, `float`, `bool`, `str`,
  `Decimal` or decimal text, `date`, aware `datetime`, `time`, `UUID`, a JSON value, or `None` for
  a nullable field), checked against the field's Rust type at generation
  (`<app.Model>.<field>: the sample 'x' is not an int`, `... does not fit i32`, `... does not fit
  max_length 64`, `... has more than 2 decimal places`); a field with a given sample is not the
  column the test updates. `SAMPLES` is a dict, and a relation has none (its value is the row the
  test makes: `ORM_BRIDGE['SAMPLES'] names '<entry>', a relation: ...`). The description
  (`export`) carries it as the field's `"sample"`: `null` when none is given, otherwise
  `{"kind": "constant", "value": <the value>}`, with `"type"` (`"decimal"`, `"uuid"`, `"datetime"`,
  `"date"`, `"time"`, `"point"`) and the value as text (a point as `{"x", "y", "srid"}`) where JSON
  has no value of that type: `{"kind": "constant", "type": "decimal", "value": "9.50"}`. Leave a model out with `ORM_BRIDGE["SMOKE_SKIP"] = ["app.Model"]`: the
  test says so in a comment and prints `smoke: skipped <models> (...)`, the models that need a row
  of it included.
- **`tests/parity.rs`** checks that the generated bodies compute what Python computes. Write the
  Python values with `manage.py orm_bridge parity --out parity.json` on a database with rows, then
  run `BRIDGE_PARITY_FILE=parity.json BRIDGE_MEDIA_URL=<MEDIA_URL> DATABASE_URL=<same database>
  cargo test --features seaorm --test parity`. A member that uses the database is answered twice,
  by `SeaOrmStore` on that database and by a `MemoryStore` the test fills with every row of every
  model and the values of their `@expression` members, read from it (run it on a database nothing
  else writes to meanwhile, as a member may read every row of a model); a row is compared as its
  key, a queryset as its keys (as a set when the Python queryset has no order), and Django's
  `DoesNotExist` and `MultipleObjectsReturned` as `{"error": ...}` (`parity` runs those members on
  the plain instance, as Django runs them). The test prints how many values used the database. Two integers compare as integers; any other two
  numbers compare as `f64` with `==`, so a float compares exactly (the file holds the shortest
  text of each double, read back exactly), `-0.0` equals `0.0`, and an int equals a float of the
  same value (an int beyond 2^53 is rounded to `f64` first). Infinities and NaN are written
  `{"float": "inf"}`, `{"float": "-inf"}`, `{"float": "nan"}` and compare by that text, so NaN
  equals NaN. A row on which the Python member raised `ZeroDivisionError` or `OverflowError`, the
  accepted differences below, is skipped and counted; any other exception stops `orm_bridge
  parity`, naming model, pk and member, and so does a primary key with no JSON form (only ints,
  strings and UUIDs have one). The test fails on a member the crate does not have, and on a file
  with entries none of which it compared. Without `BRIDGE_PARITY_FILE` it is skipped. With the
  crate's feature `remote`, a second test answers the members that use the database through a
  `RemoteStore` too (a server of the data API on `SeaOrmStore` over a loopback, allow-all policy).

  What it does not compare:
  - **An override in the custom file.** The test runs the generated body (`Generated(&row)`), not
    `Model`'s override of a member (`impl <Model>Shared for Model { fn tier(..) }`): an override
    is yours, and so is its test.
  - **`@expression` members.** Their value is Django's own compiled SQL run by the database, so the
    test leaves them out. The tool's end-to-end proof (`python/tests/test_e2e.py`) compares them
    with Django on its test project; a project's crate does not.
