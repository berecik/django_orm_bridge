# The JSON form of a model

How a generated `Model` serialises (serde, in both builds): Django's own text for every field kind,
so a row Django wrote reads into the struct and writes back unchanged.

A row of `library.Book` (from [`examples/library/rows.json`](../examples/library/rows.json),
written by `orm_bridge parity --rows`):

```json
{"id": 2, "author_id": 1, "title": "The Dispossessed", "subtitle": "An Ambiguous Utopia", "price": "12.50", "published": "1974-05-01T00:00:00+00:00"}
```

**The keys** are the struct's field names, which are Django's `attname`s, as
`Model.objects.values()` has them: a foreign key is `author_id`, a keyword is itself (`type`, not
`r#type`). The values:

| Field kind | JSON |
|---|---|
| integers, `FloatField`, `BooleanField`, text | a number, a boolean, a string |
| `DecimalField` | a string at the column's `decimal_places` (`"0.00"`, `"10.50"`), never a number or an exponent |
| `DateTimeField` | ISO 8601 with a numeric offset, `+00:00` for UTC (`"2026-12-14T10:00:00.120000+01:00"`, `"2026-12-14T20:23:07+00:00"`) |
| `DateField` / `TimeField` | `"2026-12-14"` / `"10:00:00.000005"` |
| `UUIDField` | a string |
| `JSONField` | the value itself |
| `BinaryField` | an array of bytes |
| `GenericIPAddressField` | the address, as Django holds it (`"192.168.0.1"`) |
| `FileField`, `ImageField` | the stored name |
| geometry | `{"srid": 4326, "wkt": "POINT (19.9354 50.054)"}` |
| None | `null` |

Datetimes and times are written as Python's `isoformat()` writes them: microseconds as six
digits when there are some, none when there are not, and a datetime's offset as `+hh:mm`, never
`Z` (chrono's own serde would write `Z` and three-digit fractions, so the generated fields use
`django_orm_bridge::serde_datetime` and `serde_time`; reading accepts `Z` and any fraction).
`parity --rows` writes the same text, so a row of Django's JSON reads into the struct and writes
back unchanged (`tests/serde.rs`, [generated-tests.md](generated-tests.md)). Decimals go through `django_orm_bridge::serde_decimal` at the
column's scale, so they stay strings whatever features other crates enable in `rust_decimal`.

What is guaranteed: **JSON text** is identical for Django-written JSON read into a model and
written back. A row **read from the database through SeaORM** equals Django's row **as a value**:
the structs compare equal, decimals are written at the column's scale as Django writes them (a
zero, which the database returns as `0`, too), and a datetime is the same instant but comes back
from `timestamptz` at UTC, so its text has `+00:00` where Django's has the current time zone's
offset. Compare datetimes as instants, not as text.

The same form is used by `New` and `Changes` ([django-interface.md](django-interface.md#new-and-changes)),
by `MemoryStore`, which holds rows as this JSON ([stores.md](stores.md#memorystore)), and by the
values in a query's JSON form ([queries.md](queries.md#the-json-form-of-a-query)). The Rust type of
each field is in [types-and-settings.md](types-and-settings.md).
