# Types and settings

The Rust type of each Django field, how a spatial column travels, and the `ORM_BRIDGE` setting:
which models are exported and how a project maps a field class of its own.

## Types

| Django field | Rust type |
|---|---|
| `AutoField`, `IntegerField`, `PositiveIntegerField` | `i32` |
| `BigAutoField`, `BigIntegerField`, `PositiveBigIntegerField` | `i64` |
| `SmallAutoField`, `SmallIntegerField`, `PositiveSmallIntegerField` | `i16` |
| `CharField`, `TextField`, `FileField` (and their subclasses) | `String` |
| `BooleanField` | `bool` |
| `FloatField` | `f64` |
| `DecimalField` | `django_orm_bridge::types::Decimal` (`rust_decimal`) |
| `DateTimeField` / `DateField` / `TimeField` | `django_orm_bridge::types::{DateTime, Date, Time}` (`chrono`, a `DateTime` with its offset) |
| `UUIDField` | `django_orm_bridge::types::Uuid` |
| `JSONField` | `django_orm_bridge::types::Json` (`serde_json::Value`) |
| `BinaryField` | `Vec<u8>` |
| `GenericIPAddressField` | `django_orm_bridge::types::IpNetwork` (`ipnetwork`), JSON through `django_orm_bridge::serde_ip` |
| `GeometryField` and its subclasses (`geometry(<type>,<srid>)` and `geography(<type>,<srid>)` columns, 2D) | `django_orm_bridge::Geometry` |
| `ForeignKey`, `OneToOneField` | the type of the column it points to |

A nullable column is `Option<T>`. A field class is matched with its bases, most specific first.
A spatial column travels as EWKB: `select_as = "bytea"` and `save_as = "geometry"` (or
`"geography"` for `geography=True`), which PostGIS casts both ways. `Geometry` holds 2D geometries
of every kind (`Geometry::point(x, y, srid)`, `Geometry::from_wkt(wkt, srid)`); a column with a Z or
M coordinate (`dim=3`) stops generation (`<app.Model>.<field>: <db type> columns are not supported;
django_orm_bridge::Geometry holds 2D geometries only`), as reading it would drop the coordinate.
Field names that are Rust keywords become raw identifiers (`r#type`). An unmapped class stops:
`<app.Model>.<field>: no rust type for <class>; add it to ORM_BRIDGE['TYPES']['rust']`.

The `ORM_BRIDGE` setting (a key not listed here stops the export: `ORM_BRIDGE has the key 'X', which
is not one of: ...`):

```python
ORM_BRIDGE = {
    # app labels or app.Model labels (any case); without INCLUDE every model is exported
    "INCLUDE": ["shop", "auth.User"],
    "EXCLUDE": ["shop.Tagged"],
    # relations left out, as app.Model.field (a forward key keeps its column): see below
    "EXCLUDE_FIELDS": ["auth.User.groups", "auth.User.user_permissions"],
    # secret fields of models that are not yours, and fields un-marked (see below)
    "SECRET_FIELDS": ["accounts.AuthToken.token_hash"],
    "NOT_SECRET_FIELDS": [],
    # the generated smoke test: a field's sample value, and models it leaves out (generated-tests.md)
    "SAMPLES": {"accounts.AuthToken.ttl_seconds": 3600},
    "SMOKE_SKIP": ["accounts.Session"],
    # manager classes the project declares plain: their querysets return every row (decorators.md)
    "PLAIN_MANAGERS": ["accounts.managers.WithHelpers"],
    # per target, a field class (dotted path) -> its Rust type (one that builds without SeaORM),
    # SeaORM column attributes and a sample value, and optionally "serde_with", a module for
    # #[serde(with = ...)]. The key "seaorm" (0.1's) is read until 0.4: use "rust"
    "TYPES": {"rust": {
        "django.db.models.DurationField": {"rust": "i64", "attrs": [], "sample": "1"},
    }},
}
```

An entry that is no installed app or model stops (`ORM_BRIDGE['INCLUDE'] names '<entry>', which
is not an installed app or model`), and so do the relations of a model to models that are not
exported, all of them in one message with the setting ready to paste (`<app.Model> has relations to
models that are not exported: groups -> auth.Group, user_permissions -> auth.Permission; export
them, or leave the relations out: ORM_BRIDGE['EXCLUDE_FIELDS'] = ['auth.User.groups',
'auth.User.user_permissions']`): a relation is left out only when it is listed, never by itself.

**Leaving a relation out.** `ORM_BRIDGE["EXCLUDE_FIELDS"]` names relations (`app.Model.field`: a
foreign key or one-to-one field, a many-to-many field, or a reverse relation by its accessor
name) the crate leaves out, so a model does not drag in the models it points to. `auth.User` alone:

```python
ORM_BRIDGE = {
    "INCLUDE": ["auth.User", "accounts"],
    "EXCLUDE_FIELDS": ["auth.User.groups", "auth.User.user_permissions"],   # no Group, Permission, ContentType
}
```

What a left-out relation is: a **forward key stays a plain key column** (`content_type_id: i32`)
without a relation accessor, handle, `RelationMeta` or SeaORM relation (the database still has its
foreign key); a **many-to-many or reverse relation is left out**, on both sides (leaving out a
forward key leaves out its reverse on the other model too). The description lists them under the
model's `"left_out"` (`{"name", "kind", "to", "column"}`); `explain` prints `(left out: ...)` on
the relation's line, and also names reverse relations from models that are not exported, which
are always left out. The automatic through table of a many-to-many goes with it: when the
many-to-many is left out or one of its two models is not exported, the table is not exported
either (with `EXCLUDE = ["auth.Group", "auth.Permission"]` there is no `auth.Group_permissions`). The schema the crate checks (`ensure_schema`) lists the migrations of the
exported apps only, so it does not depend on the left-out models' apps. The smoke test sets a
left-out nullable key to NULL and does not insert a model whose left-out key is required (a
comment says so). **A left-out many-to-many keeps its link rows on a delete through the crate**: the
crate's delete (`delete_cascade`, `MemoryStore`) knows only the relations it has, so deleting a
row leaves the rows of the through table that point to it, where Django's delete would remove
them; the database's foreign key from the through table then refuses the delete (or, without
one, the link rows stay). Delete such rows through Django, or keep the many-to-many in the crate
when the crate deletes them. An entry that is not a relation stops (`ORM_BRIDGE['EXCLUDE_FIELDS'] names
'<entry>', which is not a relation of an installed model`). Proxy models are not exported (a relation to a proxy
points to its concrete model); unmanaged ones are.

**Plain managers.** A `@shared` member reads a related model through its default (or base)
manager, as Django does, and the stores have every row: the generator accepts only managers known
to return every row ([decorators.md](decorators.md#shared-on-a-sharedmodel-members-that-use-the-database)).
`ORM_BRIDGE["PLAIN_MANAGERS"]` lists manager classes by dotted path that the project declares plain;
an entry that does not import, or is not a manager class, stops (`ORM_BRIDGE['PLAIN_MANAGERS'] names
'<entry>', which does not import: ...` / `which is not a manager class`). `explain <app.Model>` shows
a model's manager and its verdict.

> **Warning.** A manager declared plain that leaves rows out (by site, by tenant, by a `deleted`
> flag) makes the Rust members answer differently from Django: they count, list and filter every
> row. Declare only a manager whose querysets return every row.

## Secret fields

A secret field (a password hash, a token's hash) is never serialised and never printed in Rust.
Mark your own models' with the class attribute `ORM_BRIDGE_SECRET_FIELDS`, others' with
`ORM_BRIDGE["SECRET_FIELDS"]`:

```python
class AuthToken(models.Model):
    token_hash = models.CharField(max_length=64, unique=True)
    password_fingerprint = models.CharField(max_length=64, default="")

    ORM_BRIDGE_SECRET_FIELDS = ["token_hash", "password_fingerprint"]
```

The attribute follows Django's own per-model settings (`USERNAME_FIELD`, `REQUIRED_FIELDS`): a
class attribute in capitals, inherited, read by no migration, where `Meta` refuses options it does
not know. The `password` of every model of `AbstractBaseUser` (`auth.User`, a custom user model)
is secret by default; a model's attribute **adds** to that default, and the lists of a model and of
every class it inherits from add up (a child's own list keeps its abstract base's) (a custom user model that lists
`["api_key_hash"]` keeps its `password` secret too, and `[]` un-marks nothing). Un-marking is
explicit and only one spelling: `ORM_BRIDGE["NOT_SECRET_FIELDS"]` (`"auth.User.password"`, or a
field of your own model).

> **Warning.** A field listed in `NOT_SECRET_FIELDS` goes into the JSON form of its model, the
> `parity --rows` file and `Debug` output, and a client of a remote store can read it. Un-mark a
> password hash only for a crate that never leaves the server.

An entry that names no field stops, as does a field in both lists, and an attribute that is not a
list of field names (a string would be read letter by letter).

What a secret field is:

- **In a query**: the stores filter by it, and the query keeps the value in the process (`Debug`
  prints `<secret>`, no JSON or canonical form, never read from JSON): [queries.md](queries.md#a-secret-field-in-a-query).
- **In the description**: `"secret": true` on the field (a description without the key: not
  secret). `explain` prints `(text, secret)`.
- **In Rust** a secret is `Option<T>` (`user.password: Option<String>`; the column stays NOT
  NULL, `FieldMeta::nullable` false): `None` means **not read**, never a value. `New` has it plain
  (`String`: a row is inserted with its secret; its JSON form must hold it, as a missing secret
never reads as an empty value), `Changes` as `Option<T>` (None: unchanged).
  A nullable secret stops generation (`<app.Model>.<field>: a secret field cannot be nullable`):
  `None` could not tell NULL from "not read".
- **In the JSON form**: left out, both ways the rows travel: `parity --rows` (Django's side) and
  the generated model's serde (`#[serde(skip_serializing_if = ..., default)]`), so the serde test
  and `parity --rows` agree; a JSON form without the field reads as `None`.
- **`Debug`** prints `<secret>` in place of the value, on `Model`, `New` and `Changes` (written out
  instead of derived; `Some(<secret>)` for a given value in `New` and `Changes`). SeaORM's
  `ActiveModel` derives its own `Debug`, which this does not reach: do not print active models.
- **In the metadata**: `FieldMeta::secret` is true and the handle says so
  (`user::fields::PASSWORD.is_secret()`), so a store that sends rows elsewhere refuses the field
  by default.
- **In the stores** of this process, a secret is a column like any other: `MemoryStore` and
  `SeaOrmStore` read it, write it and filter by it (a token is looked up by its hash). Both follow
  one rule ([stores.md](stores.md#the-store-trait)): **a secret the caller sets (`Some(value)`) is
  written** (by `save`, `create`, `update` with `Changes`, a queryset's `update`); **a secret not
  read (`None`) keeps the stored value** (`save` of a row read from JSON); **a new row with a
  secret not read is refused** (`StoreError::Refused`), never inserted without it.
  `MemoryStore::rows_json` leaves secrets out; a store that keeps rows as JSON in this process
  serialises them inside `django_orm_bridge::secret::with_secrets`.
- **In an `@expression` member: never.** The export refuses a member that reads a secret field,
  directly, across a relation, in a subquery or in an aggregate's filter (`<label>.<member>: an
  @expression may not read a secret field (<app.Model.field>)`, also the system check
  `orm_bridge.E004`): its value, or a condition or an ordering on it, would tell about the
  secret. The check fails closed: a member it cannot analyse (raw SQL, `extra()`) is refused
  while any installed model has a secret field.
- **As a primary key: never.** The export refuses a secret primary key: a key is how every store,
  the JSON form and the protocol name a row.
- **On the data API** ([remote.md](remote.md)): never sent, never received, whatever the policy. A
  remote query, condition, ordering or write that names one is refused before the policy sees it,
  and a `RemoteStore` refuses it before anything is sent.

A marking applies to the column wherever it lives: a field of an abstract base is marked on each
concrete child (each has the column), a multi-table child naming its parent's field marks the
parent's column, a proxy stands for its concrete model, and the user-model default follows the
concrete user model (an attribute on a proxy does not un-mark it: use `NOT_SECRET_FIELDS`). An
entry naming an abstract model, a relation or no field stops.
