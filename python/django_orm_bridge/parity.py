"""The Python values of the generated `@shared` members on every row of a database, and the rows.

A generated crate's parity test computes the same members in Rust on the same rows and compares;
`entries` writes what it compares with. Each entry is `{"model", "pk", "member", "value"}`, or
`{"model", "pk", "member", "error"}` (the exception's class) when the member raised one of the
`ACCEPTED` exceptions on that row; any other exception stops. A member that uses the database runs
on `shared_view(row)` (what Rust has); its value is a row's key, a list of keys for rows and for a
queryset (with `"ordered": false` when the queryset has no order, which the test then compares as
a set), and `{"error": "DoesNotExist"}` or `{"error": "MultipleObjectsReturned"}` when it raised
Django's.

The crate's serde test reads every row as its model and writes it back; `rows` writes what it reads,
`{"model", "row"}` per row (and the exact bits of its float columns, `"floats"`), the row in the
JSON form of the models: the description's field names,
dates and times as Python's `isoformat()` writes them (a datetime in the current time zone, with
its offset: `+00:00`, never `Z`; microseconds only when there are some), decimals and UUIDs
as text, a geometry as `{"srid": 4326, "wkt": "POINT (19.9354 50.054)"}`, a file as its stored name,
`null` for None; a secret field left out. Text is written as the support crate writes it, so the
JSON compares exactly.
"""

import datetime
import decimal
import inspect
import json
import math
import struct
import uuid

from django.apps import apps
from django.core.exceptions import MultipleObjectsReturned, ObjectDoesNotExist
from django.db import models
from django.db.models.fields.files import FieldFile
from django.utils import timezone

from .export import describe
from .models import SharedQuerySet, SharedView, is_shared_model, shared_view


# What the translated subset can raise where Rust gives another result instead (see
# docs/differences-from-django.md): `/`, `//` and `%` by zero, and an integer too large for a float in
# float arithmetic. Not comparing such a row is an accepted difference; anything else is a bug.
ACCEPTED = (ZeroDivisionError, OverflowError)


class ParityError(Exception):
    pass


def _json(value, where: str):
    """A member's value as JSON: floats as numbers that read back exactly, the non-finite ones
    (which JSON has no number for) as `{"float": "inf"}`."""
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, float):
        return value if math.isfinite(value) else {"float": repr(value)}
    raise ParityError(f"{where} is not None, a bool, an int, a float or a str")


def _key(pk, label: str):
    """A primary key as JSON: an int, a str, or a UUID as its text, as the parity test reads them."""
    if isinstance(pk, uuid.UUID):
        return str(pk)
    if isinstance(pk, (int, str)) and not isinstance(pk, bool):
        return pk
    raise ParityError(f"{label}: the primary key {pk!r} has no JSON form; the parity test cannot compare {label}")


def _read(row, model, name: str):
    """The member `name` of a row (or of its shared view): a property is read, a method called."""
    value = getattr(row, name)
    return value if isinstance(inspect.getattr_static(model, name), property) else value()


def _rows_json(value, label: str, where: str):
    """The value of a member that uses the database: rows as their keys."""
    if isinstance(value, SharedView):
        value = value.instance
    if isinstance(value, models.Model):
        return _key(value.pk, label)
    if isinstance(value, SharedQuerySet):
        value = value._queryset
    if isinstance(value, models.QuerySet):
        return [_key(pk, label) for pk in value.values_list("pk", flat=True)]
    if isinstance(value, list):
        return [_rows_json(v, label, where) for v in value]
    return _json(value, where)


def entries(using: str = "default") -> list[dict]:
    found = []
    for desc in describe(using)["models"]:
        members = [m for m in desc["members"] if m["kind"] == "shared" and m["rust"] == "generated"]
        if not members:
            continue
        label = f"{desc['app']}.{desc['name']}"
        model = apps.get_model(label)
        for row in model._base_manager.using(using).order_by("pk"):
            for member in members:
                name = member["name"]
                uses = member.get("database", "none") != "none"
                entry = {"model": label, "pk": _key(row.pk, label), "member": name}
                try:
                    value = _read(shared_view(row) if uses and is_shared_model(model) else row, model, name)
                except ACCEPTED as error:   # Rust does not compare this row
                    entry["error"] = type(error).__name__
                except (ObjectDoesNotExist, MultipleObjectsReturned) as error:
                    if not uses:
                        raise ParityError(f"{label} pk {row.pk} {name}: raised {type(error).__name__}: {error}") from error
                    kind = "DoesNotExist" if isinstance(error, ObjectDoesNotExist) else "MultipleObjectsReturned"
                    entry["value"] = {"error": kind}
                except Exception as error:
                    raise ParityError(f"{label} pk {row.pk} {name}: raised {type(error).__name__}: {error}") from error
                else:
                    where = f"{label}.{name}: the value {value!r} of the row {row.pk}"
                    if uses:
                        queryset = value._queryset if isinstance(value, SharedQuerySet) else value
                        if isinstance(queryset, models.QuerySet) and not queryset.ordered:
                            entry["ordered"] = False
                        entry["value"] = _rows_json(value, label, where)
                    else:
                        entry["value"] = _json(value, where)
                found.append(entry)
    return found


def dumps(found: list[dict]) -> str:
    # json writes a float as its repr, the shortest text that reads back as the same double
    return json.dumps(found, ensure_ascii=False, indent=1, allow_nan=False) + "\n"


# --- rows -----------------------------------------------------------------------------------------


def _number(x: float) -> str:
    """A coordinate as Rust's `Display` writes an f64: the shortest text that reads back, no exponent."""
    if x == 0:
        return "-0" if math.copysign(1, x) < 0 else "0"
    return format(decimal.Decimal(repr(x)).normalize(), "f")


def _coords(points) -> str:
    return ", ".join(" ".join(_number(c) for c in point[:2]) for point in points)


def _member(text: str) -> str:
    """A member of a multi-geometry, `EMPTY` when it has no coordinates."""
    return f"({text})" if text else "EMPTY"


def _polygon(polygon) -> str:
    return ", ".join(_member(_coords(ring.coords)) for ring in polygon)


def _wkt(geom) -> str:
    """The WKT of a 2D GEOS geometry as `django_orm_bridge::Geometry::to_wkt` writes it."""
    kind = geom.geom_type
    if geom.empty:
        return f"{'LINESTRING' if kind == 'LinearRing' else kind.upper()} EMPTY"
    match kind:
        case "Point":
            body = _coords([geom.coords])
        case "LineString" | "LinearRing":
            kind, body = "LineString", _coords(geom.coords)
        case "Polygon":
            body = _polygon(geom)
        case "MultiPoint":
            body = ", ".join(f"({_coords([p.coords])})" for p in geom)
        case "MultiLineString":
            body = ", ".join(_member(_coords(line.coords)) for line in geom)
        case "MultiPolygon":
            body = ", ".join(_member(_polygon(p)) if not p.empty else "EMPTY" for p in geom)
        case "GeometryCollection":
            body = ", ".join(_wkt(g) for g in geom)
            return f"GEOMETRYCOLLECTION ({body})"
        case _:
            raise ParityError(f"no WKT for a {kind}")
    return f"{kind.upper()} ({body})"


def row_value(value, where: str):
    """A column's value in the JSON form of the models."""
    if value is None or isinstance(value, (bool, int, str)):
        return value
    if isinstance(value, float):
        if not math.isfinite(value):
            raise ParityError(f"{where}: {value!r} has no JSON number")
        return value
    if isinstance(value, decimal.Decimal):
        return format(value, "f")
    if isinstance(value, uuid.UUID):
        return str(value)
    if isinstance(value, datetime.datetime):
        if timezone.is_aware(value):
            return timezone.localtime(value).isoformat()   # `+00:00`, never `Z`
        raise ParityError(f"{where} holds a naive datetime; the JSON form needs an offset (USE_TZ)")
    if isinstance(value, (datetime.date, datetime.time)):
        return value.isoformat()
    if isinstance(value, FieldFile):
        return value.name
    if isinstance(value, (bytes, memoryview)):
        return list(bytes(value))
    if isinstance(value, (dict, list)):   # a JSONField's value
        return value
    if hasattr(value, "geom_type") and hasattr(value, "srid"):   # a GEOS geometry
        return {"srid": value.srid, "wkt": _wkt(value)}
    raise ParityError(f"{where}: no JSON form for a {type(value).__name__}")


def float_bits(value: float | None) -> str | None:
    """The exact bits of a double as the serde test compares them: `0x3fb999999999999a` for 0.1."""
    if value is None:
        return None
    return f"0x{struct.unpack('>Q', struct.pack('>d', value))[0]:016x}"


def rows(using: str = "default") -> list[dict]:
    """Every row of every model: `{"model", "row"}`, and `"floats"` for a model with `FloatField`
    columns, their exact bits by field name (a JSON number compared as a number would not tell a
    lossy parse, nor -0.0 from 0.0)."""
    found = []
    for desc in describe(using)["models"]:
        label = f"{desc['app']}.{desc['name']}"
        model = apps.get_model(label)
        # a secret field is not in the JSON form of the models
        names = [f["name"] for f in desc["fields"] if not f.get("secret")]
        columns = {f.attname: f for f in model._meta.concrete_fields}
        floats = [name for name in names if isinstance(columns.get(name), models.FloatField)]
        for row in model._base_manager.using(using).order_by("pk"):
            entry = {"model": label, "row": {name: row_value(getattr(row, name), f"{label}.{name}") for name in names}}
            if floats:
                entry["floats"] = {name: float_bits(getattr(row, name)) for name in floats}
            found.append(entry)
    return found
