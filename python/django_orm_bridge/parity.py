"""The Python values of the generated `@shared` members on every row of a database.

A generated crate's parity test computes the same members in Rust on the same rows and compares;
this writes what it compares with. Each entry is `{"model", "pk", "member", "value"}`, or
`{"model", "pk", "member", "error"}` (the exception's class) when the member raised on that row.
"""

import inspect
import json
import math
import uuid

from django.apps import apps

from .export import describe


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


def _key(pk):
    return str(pk) if isinstance(pk, uuid.UUID) else pk


def _read(row, name: str):
    """The member `name` of a row: a property is read, a method called."""
    value = getattr(row, name)
    return value if isinstance(inspect.getattr_static(type(row), name), property) else value()


def entries(using: str = "default") -> list[dict]:
    found = []
    for desc in describe(using)["models"]:
        members = [m["name"] for m in desc["members"] if m["kind"] == "shared" and m["rust"] == "generated"]
        if not members:
            continue
        label = f"{desc['app']}.{desc['name']}"
        model = apps.get_model(label)
        for row in model._base_manager.using(using).order_by("pk"):
            for name in members:
                entry = {"model": label, "pk": _key(row.pk), "member": name}
                try:
                    value = _read(row, name)
                except Exception as error:   # a member that raises on this row: Rust does not compare it
                    entry["error"] = type(error).__name__
                else:
                    entry["value"] = _json(value, f"{label}.{name}: the value {value!r} of the row {row.pk}")
                found.append(entry)
    return found


def dumps(found: list[dict]) -> str:
    # json writes a float as its repr, the shortest text that reads back as the same double
    return json.dumps(found, ensure_ascii=False, indent=1, allow_nan=False) + "\n"
