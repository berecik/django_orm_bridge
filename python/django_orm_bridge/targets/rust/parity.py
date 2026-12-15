"""The generated `tests/parity.rs`: the generated body of every `@shared` member computes in Rust
what the Python member computes, on the rows `manage.py orm_bridge parity` read."""

from . import types

# How a row's primary key is read from its JSON value, by the Rust type of the key.
_KEYS = {
    **{t: f"serde_json::from_value::<{t}>(pk.clone())?" for t in ("i16", "i32", "i64", "String")},
    types.UUID: 'Uuid::parse_str(pk.as_str().ok_or("a UUID key is a JSON string")?)?',
}


def generated_members(entity) -> list[str]:
    return [m["name"] for m in entity.desc["members"] if m["kind"] == "shared" and m["rust"] == "generated"]


def blocks(entities: dict) -> tuple[list[str], list[str], list[str]]:
    """The table of the members compared, the `match` arm of each model, and the comments on the
    models whose key cannot be read from JSON."""
    table, arms, comments = [], [], []
    for label, entity in sorted(entities.items()):
        members = generated_members(entity)
        if not members:
            continue
        pk = next(f for f in entity.desc["fields"] if f["name"] == entity.desc["pk"])
        rust = types.entry({**pk, "model": label}).rust
        if rust not in _KEYS:
            # `orm_bridge parity` refuses such a key too, so no entry names this model
            comments.append(f"// {label} is not compared: its {rust} primary key has no JSON form.")
            continue
        names = ", ".join(types.rust_string(m) for m in members)
        table.append(f"    ({types.rust_string(label)}, &[{names}]),")
        module = f"models::{entity.short}"
        calls = "".join(f"                {types.rust_string(m)} => {module}::Generated(&row)."
                        f"{types.method_name(m, label)}().py(),\n" for m in members)
        arms.append(
            f"        {types.rust_string(label)} => {{\n"
            f"            let key = {_KEYS[rust]};\n"
            f"            let row = {module}::Entity::find_by_id(key).one(db).await?;\n"
            f'            let row = row.ok_or_else(|| format!("{label} pk {{pk}}: no such row"))?;\n'
            f"            match member {{\n{calls}"
            "                _ => unreachable!(\"the table lists the members\"),\n"
            "            }\n        }")
    return table, arms, comments
