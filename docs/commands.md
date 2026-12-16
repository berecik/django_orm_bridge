# Commands

The management command `orm_bridge` and its actions, `export`, `generate`, `parity`, `explain` and
`interface`: every option, the exit status, and the output of each, taken from real runs.

**The database must be PostgreSQL** (with PostGIS when the models use geometry fields). Every
action but `interface` refuses another vendor before it does anything, with
`django_orm_bridge needs a PostgreSQL database (the connection '<alias>' is <vendor>)`.

Add `"django_orm_bridge"` to `INSTALLED_APPS`. The management command `orm_bridge` has five
actions; the first four take `--database` (default `default`), the connection used to compile
`@expression` members and, for `parity`, the rows read. They need a database Django migrated;
use a local or throw-away one. `python manage.py orm_bridge --version` prints the package's
version (also `django_orm_bridge.__version__`).

```sh
# the description of every exported model, as JSON: the only input of the generators
python manage.py orm_bridge export --output models.json
python manage.py orm_bridge export --output models.json --check   # exit 1 with a diff if it differs

# the crate of a target
python manage.py orm_bridge generate --target rust --out ../models_rs
python manage.py orm_bridge generate --target rust --out ../models_rs --check

# the Python values of the generated @shared members on every row, for the crate's parity test,
# and every row of every model in the JSON form of the models, for its serde test
python manage.py orm_bridge parity --out parity.json --rows rows.json

# what the tool makes of a model or a member, without generating a crate (exit 1 on a refusal)
python manage.py orm_bridge explain shop.Product.tier
python manage.py orm_bridge explain shop.Product --format json

# the shared interface: what a member of a SharedModel may call (needs no database)
python manage.py orm_bridge interface
python manage.py orm_bridge interface --format json
```

`python manage.py orm_bridge <action> --help` lists the options of an action. The outputs below
are from the example project [`examples/library`](../examples/library/README.md); paths in
refusals are shortened to `library/models.py`. A failure is printed on stderr as
`CommandError: <message>` and exits 1.

## `explain`

```
orm_bridge explain <app.Model>[.<member>] [--format {text,json}] [--database DATABASE]
```

`explain <app.Model>.<member>` prints the member's kind (`shared`, `expression`, `native`) and, for
`@shared`, the Rust method as it would be generated, for `@expression` its SQL, or the refusal
exactly as `export` reports it; `explain <app.Model>` prints its fields (Rust type and JSON kind),
relations and members, one line each. `--format json` gives the same as a JSON object with stable
keys (a member: `model`, `member`, `kind`, `decorator`, `rust`, `sql`, `refused`; a model: `model`,
`table`, `exported`, `fields`, `relations`, `members`). It exits 1 when the member, or for a model
any of its members, is refused (all of them are still printed), 0 otherwise; it writes nothing.
A field's kind is a stable name, the same as in the support crate's messages: `int16`, `int32`,
`int64`, `float`, `bool`, `text`, `decimal(<scale>)`, `datetime`, `date`, `time`, `uuid`,
`json`, `bytes`, `geometry(<srid>)`, `geography(<srid>)`, `ip`, `file`, `other`.

```sh
$ python manage.py orm_bridge explain library.Book.display_title
library.Book.display_title: shared
fn display_title(&self) -> String {
    if self.subtitle().is_some_and(|v| !v.is_empty()) { format!("{}: {}", self.title(), self.subtitle().unwrap()) } else { self.title().to_string() }
}

$ python manage.py orm_bridge explain library.Author.book_count
library.Author.book_count: expression
SQL: (SELECT COUNT("U1"."id") AS "_v" FROM "library_author" "U0" LEFT OUTER JOIN "library_book" "U1" ON ("U0"."id" = "U1"."author_id") WHERE "U0"."id" = ("library_author"."id") GROUP BY "U0"."id")

$ python manage.py orm_bridge explain library.Author
library.Author (table library_author)
field id: i64 (int64)
field name: String (text)
field born: Option<django_orm_bridge::types::Date> (date, null)
relation books: reverse_foreign_key -> library.Book
member book_count: expression
```

A native `@shared` member prints `written in the custom file (rust="native")` under its first line. A
refused member (here two members added to `Book` for the purpose, not in the example):

```sh
$ python manage.py orm_bridge explain library.Book.retag      # return self.tags.update(name="sf")
library.Book.retag: shared
refused: library/models.py:37: qs.update(**fields) is in the shared interface but not yet translated inside shared members

$ python manage.py orm_bridge explain library.Book.loud_subtitle --format json   # return self.subtitle.upper()
{
  "decorator": "shared",
  "kind": "shared",
  "member": "loud_subtitle",
  "model": "library.Book",
  "refused": "library/models.py:42: self.subtitle can be None here; handle None first",
  "rust": null,
  "sql": null
}
```

A model as JSON (`explain library.Author --format json`, abridged to one field):

```json
{
  "exported": true,
  "fields": [
    {"column": "born", "json_kind": "date", "name": "born", "null": true, "rust": "Option<django_orm_bridge::types::Date>", "secret": false}
  ],
  "members": [{"kind": "expression", "name": "book_count", "refused": null}],
  "model": "library.Author",
  "relations": [{"kind": "reverse_foreign_key", "left_out": null, "name": "books", "target": "library.Book"}],
  "shared": false,
  "table": "library_author"
}
```

A name that is not `<app.Model>` or `<app.Model>.<member>` stops with
`<name>: expected <app.Model> or <app.Model>.<member>`; an unknown model with
`<label>: no such model (...)`; a method that is not marked with
`<label>.<name>: not a @shared or @expression member of the model`.

`"shared"` says whether the model adopts `SharedModel` ([shared-model.md](shared-model.md)).

## `interface`

```
orm_bridge interface [--format {text,json}]
```

Prints the shared interface ([shared-model.md](shared-model.md)): every call a member of a
`SharedModel` may make, its kind, how Django writes it and its counterpart in the Rust support
crate, then the names refused with what to do instead. The text form is the Markdown table of
[shared-model.md](shared-model.md#the-interface); `--format json` is
`{"entries": {<kind>: [{"name", "kind", "python", "rust", "note"}, ...]}, "refused": {<name>: <reason>}}`,
the kinds being `lazy`, `evaluating`, `write`, `instance`, `lookup`, `relation` and `geographic`.
It needs no database.

```sh
$ python manage.py orm_bridge interface | head -4
| Kind | Django | Rust (support crate) | Note |
| --- | --- | --- | --- |
| Queryset, lazy | `qs.all()` | `QuerySet::all` |  |
| Queryset, lazy | `qs.filter(...)` | `QuerySet::filter` | the lookups below, at most one relation deep |
```

## `generate`

```
orm_bridge generate --target TARGET --out OUT [--crate-name CRATE_NAME] [--bridge-crate BRIDGE_CRATE]
                    [--no-lock-check] [--check] [--format {text,json}] [--database DATABASE]
```

Writes the crate of a target (today one target, `rust`: [generated-crate.md](generated-crate.md))
into `--out`. It prints nothing when all goes well. A refusal (a member outside the accepted
subset, a field class with no Rust type, ...) stops it before anything is written:

```sh
$ python manage.py orm_bridge generate --target rust --out models_rs
CommandError: library/models.py:37: qs.update(**fields) is in the shared interface but not yet translated inside shared members
```

`generate` also takes `--crate-name` (the package name; by default the name in
`<out>/Cargo.toml`, or `django_models` for a new crate, so `--check` compares the generated tests,
which name the crate, with the name it was created with; a `Cargo.toml` that names no package
stops: `<out>/Cargo.toml names no package; pass --crate-name`) and `--bridge-crate` (the Cargo
dependency on the support crate, default `"0.5"`, the release on crates.io; pass a `path` or a
`git` table to use another copy, as the example does with `'{ path = "../../../rust" }'`; it is
written as given, and must be one line holding a TOML inline table or a version string; one that
enables the support crate's `seaorm` feature itself gets a warning on stderr, as the crate's
default build is then not database-free). The dependency is written into `Cargo.toml` when the
crate is created; `Cargo.toml` is created once, so a later `--bridge-crate` does not change it.

With `--check` it writes nothing and exits 1 listing (on stderr) `not generated: <file>`,
`differs: <file>`, `missing: <file>`, `stale: <file>` (a generated file a write would delete) and
what an existing `Cargo.toml` lacks (see [upgrading.md](upgrading.md#upgrading-from-01)). Run it
in CI next to `makemigrations --check`, with the Django version the project runs: the SQL of
`@expression` members is compiled by the installed Django, and Django releases write it
differently (5.2 writes `U0."id"` where 6.1 writes `"U0"."id"`), so a crate generated with one
release differs from another's.

```sh
$ python manage.py orm_bridge generate --target rust --out models_rs --check
CommandError: not generated: tests/smoke.rs
missing: src/generated/library/book_tags.rs
differs: src/generated/library/tag.rs
stale: src/generated/library/gone.rs
```

`export --check` and `generate --check` take `--format json` too: on a failure they print a JSON
object listing the files by kind, `{"differs": [...], "missing": [...], "stale": [...],
"not_generated": [...]}` (`generate` adds `"refused"`: what `Cargo.toml` lacks), and exit 1;
without the flag the text form is unchanged.

```sh
$ python manage.py orm_bridge generate --target rust --out models_rs --check --format json
{
  "differs": [
    "src/generated/library/tag.rs"
  ],
  "missing": [
    "src/generated/library/book_tags.rs"
  ],
  "not_generated": [
    "tests/smoke.rs"
  ],
  "refused": [],
  "stale": [
    "src/generated/library/gone.rs"
  ]
}
```

What each kind means and what to do: [cookbook.md](cookbook.md#fix-a-failing-generate---check-in-ci).

`generate` also stops before writing anything when the code it would write needs a newer patch
release of the support crate than the crate's `Cargo.lock` holds (the lock beside the crate, or
the nearest above it, a workspace's). In 0.5.1 that is a model with an `auto_now` or
`auto_now_add` field on a lock at 0.5.0; the message names the lock file it judged:

```sh
$ python manage.py orm_bridge generate --target rust --out models_rs
CommandError: /work/shop/models_rs/Cargo.lock holds django_orm_bridge 0.5.0; the generated code needs 0.5.1 (a model has an auto_now or auto_now_add field): run `cargo update -p django_orm_bridge` where that Cargo.lock is, then generate again; if this crate does not build on that entry, pass --no-lock-check (see docs/upgrading.md, From 0.5.0 to 0.5.1)
```

What is judged, and what is not:

- only a release the lock takes from a registry, and only for a crate whose own `Cargo.toml`
  asks a registry for the support crate: a crate that takes it by `path` or `git` is never
  judged, whatever a lock above it holds;
- a dependency inherited from the workspace (`django_orm_bridge = { workspace = true }`, or
  `django_orm_bridge.workspace = true`) is the workspace root's: the entry of
  `[workspace.dependencies]` in the nearest `Cargo.toml` above with a `[workspace]` table is read
  as the crate's own would be (a registry requirement is asked of the lock; `path` or `git` is not
  judged). When that root or its entry is not found, the files are written with the `note:`;
- a lock that holds several releases (a workspace whose members are on different ones): the
  check cannot tell which entry the generated crate builds on, so it passes when any of them is
  sufficient, and stops only when none is;
- with no `Cargo.lock` the files are written and a `note:` on stderr says what they need;
- `--check` writes nothing and is not stopped: it lists the files as they differ;
- `--no-lock-check` skips the check, for a stop that is wrong for the crate (a lock above it
  that it does not build on).

A file the generator would rewrite that exists without the generated header is never overwritten:
`generate` stops before writing anything with `<file> exists and is not a generated file; move it
away or delete it` (for example your own `tests/smoke.rs`):

```sh
$ python manage.py orm_bridge generate --target rust --out models_rs
CommandError: tests/smoke.rs exists and is not a generated file; move it away or delete it
```

A write reports what it keeps: `kept: src/generated/<file> (not a generated file)` on stdout, and
on stderr the custom file of each model that is no longer exported, `warning:
src/custom/<app>/<model>.rs is the custom file of a model that is no longer exported; it is kept
(delete it yourself if you do not need it)`:

```sh
$ python manage.py orm_bridge generate --target rust --out models_rs
kept: src/generated/library/notes.rs (not a generated file)
```

`--target seaorm`, the target's name in 0.1, still works in 0.3 and says on stderr
`the target "seaorm" is now "rust" (SeaORM is its feature "seaorm"); this name goes away in 0.4`.

## `export`

```
orm_bridge export --output OUTPUT [--check] [--format {text,json}] [--database DATABASE]
```

Writes the description of every exported model (`ORM_BRIDGE["INCLUDE"]` / `"EXCLUDE"`,
[types-and-settings.md](types-and-settings.md)) as JSON, the input of the generators. `generate`
describes the models itself and does not read this file; keep it when a tool of your own reads
it, or to review model changes in a diff. It starts:

```json
{
  "format": 2,
  "models": [
    {
      "app": "library",
      "fields": [
        {
          "auto_now": false,
          "auto_now_add": false,
          "class": "django.db.models.BigAutoField",
          "column": "id",
          "db_type": "bigint",
```

With `--check` it writes nothing and, when the file differs, prints a unified diff and exits 1:

```sh
$ python manage.py orm_bridge export --output models.json --check
--- models.json (on disk)
+++ models.json (from the models)
@@ -124,7 +124,7 @@
           "default": {
             "kind": "none"
           },
-          "max_length": 201,
+          "max_length": 200,
           "name": "title",
```

```sh
$ python manage.py orm_bridge export --output models.json --check --format json
{
  "differs": [
    "models.json"
  ],
  "missing": [],
  "not_generated": [],
  "stale": []
}
```

The description is the same on every supported Python: a member's union annotation is written
`X | None` (`Optional[X]` included), so `export --check` does not depend on the Python version.
A description written by 0.2 (format 1) is refused by 0.3 ([upgrading.md](upgrading.md)).

## `parity`

```
orm_bridge parity [--out OUT] [--rows ROWS] [--database DATABASE]
```

Reads the rows of the database and writes, with `--out`, the Python value of every generated
`@shared` member on every row (for the crate's parity test) and, with `--rows`, every row of every
exported model in the [JSON form](json-form.md) (for its serde test, and for a `MemoryStore`:
`MemoryStore::load_parity_rows`). Without either it stops with `pass --out, --rows or both`.
The file formats and the tests that read them are in [generated-tests.md](generated-tests.md).

```sh
$ python manage.py orm_bridge parity --out parity.json --rows rows.json
$ head -7 parity.json
[
 {
  "model": "library.Book",
  "pk": 1,
  "member": "display_title",
  "value": "A Wizard of Earthsea"
 },
```

`rows.json` of the example is [`examples/library/rows.json`](../examples/library/rows.json).
