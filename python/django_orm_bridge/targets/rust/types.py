"""Django field classes -> Rust field types, SeaORM column attributes, serde attributes and sample values.

A field's type is a plain crate's type, named through the support crate (`django_orm_bridge::types`), so
the model builds without SeaORM; the full path also keeps SeaORM's derive from guessing a column type
from the name (it would take `DateTime` for a timestamp without a time zone)."""

import datetime
import decimal
import ipaddress
import json
import re
import uuid
from dataclasses import dataclass
from typing import Callable

from django.conf import settings
from django.db.models.fields import AutoFieldMixin
from django.utils.module_loading import import_string

from ...fields import class_path
from .. import TargetError


class UnmappedField(TargetError):
    def __init__(self, model, field, cls):
        super().__init__(f"{model}.{field}: no rust type for {cls}; add it to ORM_BRIDGE['TYPES']['rust']")


# Strict and reserved keywords: a field with one of these names is printed as a raw identifier.
KEYWORDS = frozenset("""
    as async await break const continue dyn else enum extern false fn for gen if impl in let loop match
    mod move mut pub ref return static struct trait true type unsafe use where while
    abstract become box do final macro override priv try typeof unsized virtual yield
""".split())
# Keywords that cannot be raw identifiers either.
NOT_RAW = frozenset(["self", "Self", "super", "crate"])


def where(field: dict) -> str:
    return f"{field.get('model')}.{field.get('name')}"


def rust_name(name: str, model: str | None = None) -> str:
    """The Rust identifier of a field name: raw (`r#type`) for a keyword."""
    if name in NOT_RAW:
        raise TargetError(f"{f'{model}.' if model else ''}{name}: no rust name for '{name}'; rename the field "
                          "(self, Self, super and crate cannot be Rust identifiers)")
    return f"r#{name}" if name in KEYWORDS else name


# Methods a generated `Model` has already, from its derives, std's blanket impls, `BridgeModel` and,
# with the `seaorm` feature, SeaORM's model traits. A method of the model's interface or of its
# shared members with one of these names would make `model.<name>()` ambiguous or shadowed, so it
# takes a trailing `_` (`fn clone_(&self)`); the struct field, the JSON key, the metadata and the
# field handle keep the Django name. Django refuses field names ending in `_`, so none collides.
TAKEN_METHODS = frozenset("""
    clone clone_from clone_into eq ne fmt to_owned to_string serialize deserialize into try_into from
    try_from type_id borrow borrow_mut as_ref as_mut hash cmp partial_cmp default
    pk field_meta relation_meta expression_meta
    get set try_get find_related find_linked into_active_model delete try_into_model
    objects save refresh_from_db
""".split())


def method_name(name: str, model: str | None = None) -> str:
    """The Rust name of a method that reads a field or computes a member: the field's name
    (`r#type` for a keyword), with `_` appended when `Model` has a method of that name already."""
    return f"{name}_" if name in TAKEN_METHODS else rust_name(name, model)


def rust_string(text: str, braces: bool = False) -> str:
    """`text` as a Rust string literal; `braces` doubles `{` and `}` for a `format!` string."""
    out = []
    for c in text:
        if c in '\\"':
            out.append("\\" + c)
        elif c in "\n\t\r":
            out.append({"\n": "\\n", "\t": "\\t", "\r": "\\r"}[c])
        elif not c.isprintable():
            out.append(f"\\u{{{ord(c):x}}}")
        elif braces and c in "{}":
            out.append(c * 2)
        else:
            out.append(c)
    return '"' + "".join(out) + '"'


# --- samples ------------------------------------------------------------------------------------

_BASE36 = "0123456789abcdefghijklmnopqrstuvwxyz"


def _base36(n: int) -> str:
    digits = _BASE36[n % 36]
    while n >= 36:
        n //= 36
        digits = _BASE36[n % 36] + digits
    return digits


def _string(field, n):
    limit = field.get("max_length")
    if limit is None and (m := re.fullmatch(r"(?:var)?char\((\d+)\)", field.get("db_type") or "")):
        limit = int(m.group(1))
    text = _base36(n)
    if limit is not None and len(text) > limit:
        raise TargetError(f"{where(field)}: no sample {n} fits max_length {limit}")
    return f"{rust_string(text)}.to_string()"


def _numeric(field) -> re.Match:
    db_type = field.get("db_type") or ""
    m = re.fullmatch(r"numeric\((\d+), ?(\d+)\)", db_type)
    if m is None:
        raise TargetError(f"{where(field)}: cannot read the precision of {db_type}")
    return m


def decimal_places(field) -> int:
    """The digits after the point of a decimal column, from its `numeric(<digits>, <places>)`."""
    return int(_numeric(field).group(2))


def _decimal(field, n):
    db_type = field.get("db_type") or ""
    m = _numeric(field)
    if len(str(n)) > int(m.group(1)):
        raise TargetError(f"{where(field)}: no sample {n} fits {db_type}")
    return f"Decimal::new({n}, {m.group(2)})"


def _time(field, n):
    if n >= 86400:
        raise TargetError(f"{where(field)}: no sample {n} fits a time of day")
    return f"Time::from_hms_opt({n // 3600}, {n // 60 % 60}, {n % 60}).unwrap()"


def _date(field, n):
    d = datetime.date(2000, 1, 1) + datetime.timedelta(days=n)
    return f"Date::from_ymd_opt({d.year}, {d.month}, {d.day}).unwrap()"


def _datetime(field, n):
    moment = datetime.datetime(2000, 1, 1, tzinfo=datetime.UTC) + datetime.timedelta(days=n)
    return f'{DATETIME}::parse_from_rfc3339("{moment.isoformat()}").unwrap()'


def _ip(field, n):
    return f'"{ipaddress.IPv4Address("10.0.0.1") + n}".parse::<IpNetwork>().unwrap()'


def geometry_type(field) -> tuple[str, str, str]:
    """The base (`geometry` or `geography`), the kind and the SRID of a spatial column. A column with
    a Z or M coordinate stops: `Geometry` holds two dimensions, and would drop the others."""
    db_type = field.get("db_type") or ""
    m = re.fullmatch(r"(geometry|geography)\((\w+),(\d+)\)", db_type)
    if m is None:
        raise TargetError(f"{where(field)}: {db_type} columns are not supported; "
                          "only geometry(<type>,<srid>) and geography(<type>,<srid>)")
    if m.group(2) not in _GEOMETRY_KINDS:
        raise TargetError(f"{where(field)}: {db_type} columns are not supported; django_orm_bridge::Geometry "
                          "holds 2D geometries only")
    return m.group(1), m.group(2), m.group(3)


# A sample WKT per 2D kind, with `{a}` and `{b}` for two coordinates; a point is built directly.
_GEOMETRY_KINDS = {
    "POINT": None,
    "GEOMETRY": None,
    "LINESTRING": "LINESTRING({a} {a}, {b} {b})",
    "POLYGON": "POLYGON(({a} {a}, {b} {a}, {b} {b}, {a} {a}))",
    "MULTIPOINT": "MULTIPOINT(({a} {a}), ({b} {b}))",
    "MULTILINESTRING": "MULTILINESTRING(({a} {a}, {b} {b}))",
    "MULTIPOLYGON": "MULTIPOLYGON((({a} {a}, {b} {a}, {b} {b}, {a} {a})))",
    "GEOMETRYCOLLECTION": "GEOMETRYCOLLECTION(POINT({a} {a}))",
}


def _geometry(field, n):
    _, kind, srid = geometry_type(field)
    wkt = _GEOMETRY_KINDS[kind]
    if wkt is None:
        return f"django_orm_bridge::Geometry::point({n}.0, {n}.5, {srid})"
    return f"django_orm_bridge::Geometry::from_wkt({rust_string(wkt.format(a=n, b=n + 1))}, {srid}).unwrap()"


# --- the map ------------------------------------------------------------------------------------


@dataclass(frozen=True)
class Entry:
    rust: str
    attrs: tuple[str, ...]
    sample: Callable[[dict, int], str]
    # a module of serialize/deserialize functions for the JSON form, when the type's own serde
    # impl does not write it; its `option` submodule does an `Option`
    serde_with: str | None = None


def _fixed(text):
    return lambda field, n: text


_TYPES = "django_orm_bridge::types::"
DATETIME, DATE, TIME, DECIMAL, UUID, JSON, IP = (
    _TYPES + name for name in ("DateTime", "Date", "Time", "Decimal", "Uuid", "Json", "IpNetwork"))
GEOMETRY_RUST = "django_orm_bridge::Geometry"
# The support crate's decimal module, whose serializer takes the column's scale.
SERDE_DECIMAL = "django_orm_bridge::serde_decimal"
# PostGIS casts both `geometry` and `geography` to and from EWKB `bytea`.
GEOMETRY_ATTRS = ('column_type = "custom(\\"geometry\\")"', 'select_as = "bytea"', 'save_as = "geometry"')
GEOGRAPHY_ATTRS = ('column_type = "custom(\\"geography\\")"', 'select_as = "bytea"', 'save_as = "geography"')
_RELATION = "relation"

_M = "django.db.models."
_GEOMETRY = "django.contrib.gis.db.models.GeometryField"
_BUILT_IN = {
    **{_M + n: Entry("i32", (), lambda f, n: str(n)) for n in ("AutoField", "IntegerField", "PositiveIntegerField")},
    **{_M + n: Entry("i64", (), lambda f, n: str(n))
       for n in ("BigAutoField", "BigIntegerField", "PositiveBigIntegerField")},
    **{_M + n: Entry("i16", (), lambda f, n: str(n))
       for n in ("SmallAutoField", "SmallIntegerField", "PositiveSmallIntegerField")},
    **{_M + n: Entry("String", (), _string) for n in ("CharField", "TextField", "FileField")},
    _M + "BooleanField": Entry("bool", (), lambda f, n: "true" if n % 2 else "false"),
    _M + "FloatField": Entry("f64", (), lambda f, n: f"{n}.5"),
    # a string at the column's scale, whatever features other crates enable in rust_decimal
    _M + "DecimalField": Entry(DECIMAL, (), _decimal, SERDE_DECIMAL),
    # Django writes a datetime with `+00:00` (chrono's serde: `Z`) and six-digit fractions
    _M + "DateTimeField": Entry(DATETIME, (), _datetime, "django_orm_bridge::serde_datetime"),
    _M + "DateField": Entry(DATE, (), _date),
    _M + "TimeField": Entry(TIME, (), _time, "django_orm_bridge::serde_time"),
    _M + "UUIDField": Entry(UUID, (), lambda f, n: f"Uuid::from_u128({n})"),
    _M + "JSONField": Entry(JSON, (), _fixed("serde_json::json!({})")),
    _M + "BinaryField": Entry("Vec<u8>", (), lambda f, n: f"{n}u64.to_be_bytes().to_vec()"),
    # Django holds the address alone (`192.168.0.1`), which IpNetwork would write as `192.168.0.1/32`
    _M + "GenericIPAddressField": Entry(IP, (), _ip, "django_orm_bridge::serde_ip"),
    _GEOMETRY: Entry(GEOMETRY_RUST, GEOMETRY_ATTRS, _geometry),
    _M + "ForeignKey": _RELATION,
}


def _mro(path: str) -> tuple[list[str], type | None]:
    """The dotted names of a field class and its bases, most specific first, and the class."""
    try:
        cls = import_string(path)
    except ImportError:
        return [path], None
    return [class_path(c) for c in cls.__mro__], cls


def _project_entry(key: str, name: str, entry) -> Entry:
    if not isinstance(entry, dict) or not {"rust", "attrs", "sample"} <= entry.keys():
        raise TargetError(f"ORM_BRIDGE['TYPES']['{key}']['{name}'] needs the keys 'rust', 'attrs' and 'sample'")
    return Entry(entry["rust"], tuple(entry["attrs"]), _fixed(entry["sample"]), entry.get("serde_with"))


def _project_types() -> dict[str, tuple[str, object]]:
    """The project's entries by class, with the key they are under: `rust`, or `seaorm`, the
    target's former name, where `rust` has none."""
    types = getattr(settings, "ORM_BRIDGE", {}).get("TYPES", {})
    return {name: (key, entry) for key in ("seaorm", "rust") for name, entry in types.get(key, {}).items()}


def _find(field: dict) -> tuple[str, Entry | str]:
    """The matching map key and entry: project entries first, the most specific class first."""
    project = _project_types()
    for name in _mro(field["class"])[0]:
        if name in project:
            key, found = project[name]
            return name, _project_entry(key, name, found)
        if name in _BUILT_IN:
            return name, _BUILT_IN[name]
    raise UnmappedField(field.get("model"), field.get("name"), field["class"])


def entry(field: dict) -> Entry:
    """The map entry of a column; a relation takes the entry of the column it points to."""
    name, found = _find(field)
    if found is _RELATION:
        if not field.get("target_class"):
            raise TargetError(f"{where(field)}: the description does not say what the relation points to")
        return entry({**field, "class": field["target_class"], "target_class": None})
    if name == _GEOMETRY and geometry_type(field)[0] == "geography":
        return Entry(found.rust, GEOGRAPHY_ATTRS, found.sample, found.serde_with)
    return found


# The `django_orm_bridge::FieldKind` of each built-in class of the map: what its JSON form holds.
_KINDS = {
    **{_M + n: "Int" for n in ("AutoField", "IntegerField", "PositiveIntegerField", "BigAutoField",
                               "BigIntegerField", "PositiveBigIntegerField", "SmallAutoField", "SmallIntegerField",
                               "PositiveSmallIntegerField")},
    **{_M + n: "Text" for n in ("CharField", "TextField")},
    _M + "FileField": "File",
    _M + "BooleanField": "Bool",
    _M + "FloatField": "Float",
    _M + "DecimalField": "Decimal",
    _M + "DateTimeField": "DateTime",
    _M + "DateField": "Date",
    _M + "TimeField": "Time",
    _M + "UUIDField": "Uuid",
    _M + "JSONField": "Json",
    _M + "BinaryField": "Bytes",
    _M + "GenericIPAddressField": "Ip",
    _GEOMETRY: "Geometry",
}
assert _KINDS.keys() == _BUILT_IN.keys() - {_M + "ForeignKey"}
FIELD_KIND = "django_orm_bridge::FieldKind::"


def field_kind(field: dict) -> str:
    """The `django_orm_bridge::FieldKind` of a column, as a Rust expression, found as its type is (a
    relation takes the kind of the column it points to); `Other` for a class the project maps."""
    name, found = _find(field)
    if found is _RELATION:
        return field_kind({**field, "class": field["target_class"], "target_class": None})
    kind = _KINDS.get(name) if _BUILT_IN.get(name) is found else None
    if kind is None:
        return FIELD_KIND + "Other"
    if kind == "Int":
        return f"{FIELD_KIND}Int {{ bits: {found.rust.removeprefix('i')} }}"
    if kind == "Decimal":
        return f"{FIELD_KIND}Decimal {{ scale: {decimal_places(field)} }}"
    if kind == "Geometry":
        base, _, srid = geometry_type(field)
        return f"{FIELD_KIND}Geometry {{ geography: {'true' if base == 'geography' else 'false'}, srid: {srid} }}"
    return FIELD_KIND + kind



def kind_name(field: dict) -> str:
    """The stable name of a column's kind, as `FieldKind`'s `Display` in the support crate writes it
    (`int64`, `decimal(2)`, `geography(4326)`, ...): what `explain` prints and the errors name."""
    rust = field_kind(field).removeprefix(FIELD_KIND)
    head, _, rest = rust.partition(" {")
    values = dict(part.strip().split(": ") for part in rest.strip(" }").split(", ")) if rest else {}
    match head:
        case "Int":
            return f"int{values['bits']}"
        case "Decimal":
            return f"decimal({values['scale']})"
        case "Geometry":
            return f"{'geography' if values['geography'] == 'true' else 'geometry'}({values['srid']})"
        case "DateTime":
            return "datetime"
        case _:
            return head.lower()

# The Rust types that are `Copy`: an accessor of the model's interface returns them by value.
COPY_TYPES = frozenset(["i8", "i16", "i32", "i64", "i128", "isize", "u8", "u16", "u32", "u64", "u128", "usize",
                        "f32", "f64", "bool", "char", DATETIME, DATE, TIME, DECIMAL, UUID, IP])


def class_rust(cls: str, name: str) -> str | None:
    """The Rust type of a field class; None for a relation, whose type is its target's."""
    found = _find({"class": cls, "model": "self", "name": name})[1]
    return None if found is _RELATION else found.rust


def rust_type(field: dict) -> str:
    t = entry(field).rust
    return f"Option<{t}>" if field["null"] else t


def is_generated_key(field: dict) -> bool:
    """Whether the field is a key the database assigns (an `AutoField`)."""
    cls = _mro(field["class"])[1]
    return bool(field["pk"] and cls is not None and issubclass(cls, AutoFieldMixin))


def column_attrs(field: dict) -> list[str]:
    attrs = []
    if field["column"] != field["name"]:
        attrs.append(f"column_name = {rust_string(field['column'])}")
    if field["pk"]:
        attrs.append("primary_key")
        cls = _mro(field["class"])[1]
        if cls is None:
            raise TargetError(f"{where(field)}: cannot import {field['class']} to tell whether the key is generated")
        if not issubclass(cls, AutoFieldMixin):
            attrs.append("auto_increment = false")
    return attrs + list(entry(field).attrs)


SECRET_HIDDEN = "django_orm_bridge::__private::secret_hidden"
SECRET_ABSENT = "django_orm_bridge::__private::secret_absent"


def is_secret(field: dict) -> bool:
    """Whether the field is secret: never serialised, never printed."""
    return bool(field.get("secret"))


def withheld(field: dict) -> dict:
    """A field as the Rust model holds it: a secret is `Option<T>` (None: not read, the JSON form
    left it out), its column staying NOT NULL. A nullable secret stops: None could not tell NULL
    from a value not read."""
    if not is_secret(field):
        return field
    if field["null"]:
        raise TargetError(f"{where(field)}: a secret field cannot be nullable (in Rust None stands for a secret "
                          "that was not read, which NULL could not be told from)")
    return {**field, "null": True, "column_null": False}


def column_null(field: dict) -> bool:
    """Whether the column may be NULL (a secret's `Option` is not)."""
    return field.get("column_null", field["null"])


def serde_attrs(field: dict, rust_name_: str) -> list[str]:
    """The items of the field's `#[serde(...)]` attribute: a secret field skipped when serialised and
    empty when absent, the Django name of a keyword field, and the module that writes the JSON
    form when the type's own impl does not."""
    attrs = [f"skip_serializing_if = {rust_string(SECRET_HIDDEN)}", "default"] if is_secret(field) else []
    if rust_name_ != field["name"]:
        attrs.append(f"rename = {rust_string(field['name'])}")
    found = entry(field)
    if not found.serde_with:
        return attrs
    with_ = found.serde_with + ("::option" if field["null"] else "")
    if found.serde_with == SERDE_DECIMAL:   # written at the column's scale: `0.00`, as Django writes it
        attrs += [f"serialize_with = {rust_string(f'{with_}::serialize::<{decimal_places(field)}, _>')}",
                  f"deserialize_with = {rust_string(with_ + '::deserialize')}"]
    else:
        attrs.append(f"with = {rust_string(with_)}")
    return attrs


_INT_BITS = {"i16": 16, "i32": 32, "i64": 64}
_PY_NAMES = {"i16": "an int", "i32": "an int", "i64": "an int", "f64": "a float", "bool": "a bool", "String": "a str",
             DECIMAL: "a decimal", DATE: "a date", DATETIME: "a datetime", TIME: "a time", UUID: "a UUID",
             JSON: "a JSON value"}


def _override(field: dict, constant: dict) -> str:
    """The Rust value of a sample given in `ORM_BRIDGE['SAMPLES']`, checked against the field's type."""
    rust = entry(field).rust
    value, typed = constant.get("value"), constant.get("type")
    name = _PY_NAMES.get(rust)
    if name is None or _find(field)[1] is not _BUILT_IN.get(_find(field)[0]) and not field.get("target_class"):
        raise TargetError(f"{where(field)}: no sample override for a {field['class']} field")

    def wrong():
        shown = repr(value) if typed is None else f"{typed} {value}"
        return TargetError(f"{where(field)}: the sample {shown} is not {name}")

    if rust in _INT_BITS:
        if typed or not isinstance(value, int) or isinstance(value, bool):
            raise wrong()
        bits = _INT_BITS[rust]
        if not -(2 ** (bits - 1)) <= value < 2 ** (bits - 1):
            raise TargetError(f"{where(field)}: the sample {value} does not fit {rust}")
        return str(value)
    if rust == "f64":
        if typed or not isinstance(value, (int, float)) or isinstance(value, bool):
            raise wrong()
        return repr(float(value))
    if rust == "bool":
        if typed or not isinstance(value, bool):
            raise wrong()
        return "true" if value else "false"
    if rust == "String":
        if typed or not isinstance(value, str):
            raise wrong()
        limit = field.get("max_length")
        if limit is not None and len(value) > limit:
            raise TargetError(f"{where(field)}: the sample {value!r} does not fit max_length {limit}")
        return f"{rust_string(value)}.to_string()"
    if rust == DECIMAL:
        try:
            number = decimal.Decimal(value) if typed in (None, "decimal") and isinstance(value, str) else None
        except decimal.InvalidOperation:
            number = None
        if number is None or not number.is_finite():
            raise wrong()
        places = decimal_places(field)
        if -number.as_tuple().exponent > places:
            raise TargetError(f"{where(field)}: the sample {value} has more than {places} decimal places")
        return f"Decimal::new({int(number.scaleb(places))}, {places})"
    if rust == DATE and typed == "date":
        d = datetime.date.fromisoformat(value)
        return f"Date::from_ymd_opt({d.year}, {d.month}, {d.day}).unwrap()"
    if rust == DATETIME and typed == "datetime":
        moment = datetime.datetime.fromisoformat(value)
        if moment.tzinfo is None:
            raise TargetError(f"{where(field)}: the sample {value} has no time zone")
        return f"{DATETIME}::parse_from_rfc3339({rust_string(moment.isoformat())}).unwrap()"
    if rust == TIME and typed == "time":
        t = datetime.time.fromisoformat(value)
        return f"Time::from_hms_micro_opt({t.hour}, {t.minute}, {t.second}, {t.microsecond}).unwrap()"
    if rust == UUID and typed == "uuid":
        return f"Uuid::from_u128({uuid.UUID(value).int})"
    if rust == JSON and not typed:
        return f"serde_json::json!({json.dumps(value, ensure_ascii=False)})"
    raise wrong()


def sample_override(field: dict, constant: dict) -> str:
    """A field's sample from `ORM_BRIDGE['SAMPLES']` (the description's `"sample"`), `Some(...)`
    for a nullable field; None only where the field may be NULL."""
    if constant.get("value") is None and "type" not in constant:
        if not field["null"]:
            name = _PY_NAMES.get(entry(field).rust, "a value")
            raise TargetError(f"{where(field)}: the sample None is not {name} (the field is not nullable)")
        return "None"
    value = _override(field, constant)
    return f"Some({value})" if field["null"] else value


def sample(field: dict, n: int) -> str:
    value = entry(field).sample(field, n)
    return f"Some({value})" if field["null"] else value
