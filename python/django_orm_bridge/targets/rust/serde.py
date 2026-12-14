"""The generated `tests/serde.rs`: every model reads the JSON form of its rows, as `manage.py
orm_bridge parity --rows` writes them, and writes the same JSON back; its `f64` fields hold the
exact bits Python held. It needs no database."""

from . import types


def _floats(entity) -> str:
    """A closure from a model to the bits of its `f64` fields, by Django field name."""
    found = []
    for f in entity.desc["fields"]:
        if types.entry({**f, "model": entity.label}).rust != "f64":
            continue
        place = f"m.{types.rust_name(f['name'], entity.label)}"
        bits = f"{place}.map(f64::to_bits)" if f["null"] else f"Some({place}.to_bits())"
        found.append(f"({types.rust_string(f['name'])}, {bits})")
    return f"|m| vec![{', '.join(found)}]" if found else "|_| Vec::new()"


def arms(entities: dict) -> list[str]:
    """The `match` arm of each model: its label to the round trip through its `Model`."""
    return [f"        {types.rust_string(label)} => round_trip::<models::{entity.short}::Model>(row, {_floats(entity)}),"
            for label, entity in sorted(entities.items())]
