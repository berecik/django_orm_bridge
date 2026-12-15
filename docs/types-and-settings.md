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

The `ORM_BRIDGE` setting:

```python
ORM_BRIDGE = {
    # app labels or app.Model labels (any case); without INCLUDE every model is exported
    "INCLUDE": ["shop", "auth.User"],
    "EXCLUDE": ["shop.Tagged"],
    # per target, a field class (dotted path) -> its Rust type (one that builds without SeaORM),
    # SeaORM column attributes and a sample value, and optionally "serde_with", a module for
    # #[serde(with = ...)]. The key "seaorm" (0.1's) is still read, and is deprecated: use "rust"
    "TYPES": {"rust": {
        "django.db.models.DurationField": {"rust": "i64", "attrs": [], "sample": "1"},
    }},
}
```

An entry that is no installed app or model stops (`ORM_BRIDGE['INCLUDE'] names '<entry>', which
is not an installed app or model`), and so does a relation to an excluded model (`<app.Model>.<field>
points to <app.Model>, which is excluded`). Proxy models are not exported (a relation to a proxy
points to its concrete model); unmanaged ones are.
