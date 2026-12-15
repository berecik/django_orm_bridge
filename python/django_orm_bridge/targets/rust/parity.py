"""The generated `tests/parity.rs`: the generated body of every `@shared` member computes in Rust
what the Python member computes, on the rows `manage.py orm_bridge parity` read. A member that
uses the database is answered twice: by `SeaOrmStore` on the database, and by a `MemoryStore`
holding the same rows (every row of every model and the values of every `@expression` member,
read through `SeaOrmStore`)."""

from ...translate import database
from . import types

# How a row's primary key is read from its JSON value, by the Rust type of the key.
_KEYS = {
    **{t: f"serde_json::from_value::<{t}>(pk.clone())?" for t in ("i16", "i32", "i64", "String")},
    types.UUID: 'Uuid::parse_str(pk.as_str().ok_or("a UUID key is a JSON string")?)?',
}


def generated_members(entity) -> list[dict]:
    return [m for m in entity.desc["members"] if m["kind"] == "shared" and m["rust"] == "generated"]


def _is(t, key: str) -> bool:
    return isinstance(t, dict) and key in t


def _converted(t) -> str:
    """The JSON the parity file holds for a member's Rust `value` of the tree type `t`, as Python
    writes it: a row as its key, rows and a queryset as their keys in order."""
    if _is(t, "queryset"):
        return "keys(&value.to_vec().await?)"
    if _is(t, "model"):
        return "key(&value)"
    if _is(t, "optional") and _is(t["optional"], "model"):
        return "value.as_ref().map_or(Value::Null, key)"
    if _is(t, "list") and _is(t["list"], "model"):
        return "keys(&value)"
    return "value.py()"


def blocks(entities: dict) -> dict:
    """The parts of the template: the table of the members compared, the `match` arm of each
    model, the comments on the models whose key cannot be read from JSON, the functions that ask a
    store for a member that uses the database, and the loading of the `MemoryStore`."""
    table, arms, comments, functions = [], [], [], []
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
        names = ", ".join(types.rust_string(m["name"]) for m in members)
        table.append(f"    ({types.rust_string(label)}, &[{names}]),")
        module = f"models::{entity.short}"
        calls = []
        for m in members:
            method = types.method_name(m["name"], label)
            name = types.rust_string(m["name"])
            used = database(m["tree"])
            if used == "none":
                calls.append(f"                {name} => vec![(\"\", {module}::Generated(&row).{method}().py())],\n")
                continue
            function = f"{entity.short.replace('::', '_')}_{m['name']}"
            call = f"{module}::Generated(row).{method}(store)" + (".await?" if used == "async" else "")
            functions.append(
                f"async fn {function}<S: Store>(row: &{module}::Model, store: &S) -> Result<Value, StoreError> {{\n"
                f"    let value = {call};\n    Ok({_converted(m['tree']['type'])})\n}}")
            calls.append(f"                {name} => {{\n"
                         "                    let mut found = vec![\n"
                         f"                        (\"SeaOrmStore\", outcome({function}(&row, sea).await)?),\n"
                         f"                        (\"MemoryStore\", outcome({function}(&row, memory).await)?),\n"
                         "                    ];\n"
                         "                    if let Some((on, extra)) = extra {\n"
                         "                        // the row as that store gives it, and the member on that store\n"
                         f"                        let row = extra.get::<{module}::Model>(key.clone()).await?;\n"
                         f'                        let row = row.ok_or_else(|| format!("{label} pk {{pk}}: no such row on {{on}}"))?;\n'
                         f"                        found.push((on, outcome({function}(&row, extra).await)?));\n"
                         "                    }\n"
                         "                    found\n"
                         "                }\n")
        uses = any(database(m["tree"]) != "none" for m in members)
        arms.append(
            f"        {types.rust_string(label)} => {{\n"
            f"            let key = {_KEYS[rust]};\n"
            f"            let row = {module}::Entity::find_by_id({'key.clone()' if uses else 'key'}).one(db).await?;\n"
            f'            let row = row.ok_or_else(|| format!("{label} pk {{pk}}: no such row"))?;\n'
            f"            match member {{\n{''.join(calls)}"
            "                _ => unreachable!(\"the table lists the members\"),\n"
            "            }\n        }")
    loads = []
    if functions:
        for label, entity in sorted(entities.items()):
            model = f"models::{entity.short}::Model"
            expressions = [m["name"] for m in entity.desc["members"] if m["kind"] == "expression"]
            lines = [f"    let rows = {model}::objects(sea).order_by([]).to_vec().await?;"]
            if expressions:
                lines.append("    let pks: Vec<_> = rows.iter().map(BridgeModel::pk).collect();")
            lines.append("    memory.load(rows)?;")
            for name in expressions:
                lines.append(f"    let values = sea.expression_values::<{model}>({types.rust_string(name)}, pks.clone()).await?;\n"
                             f"    memory.load_expression_values::<{model}>({types.rust_string(name)}, values)?;")
            loads.append("\n".join(lines))
    return {"table": table, "arms": arms, "comments": comments, "functions": functions, "loads": loads}
