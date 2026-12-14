"""The generated `tests/serde.rs`: every model reads the JSON form of its rows, as `manage.py
orm_bridge parity --rows` writes them, and writes the same JSON back. It needs no database."""

from . import types


def arms(entities: dict) -> list[str]:
    """The `match` arm of each model: its label to the round trip through its `Model`."""
    return [f"        {types.rust_string(label)} => round_trip::<models::{entity.short}::Model>(row),"
            for label, entity in sorted(entities.items())]
