"""The generated `tests/smoke.rs`: every model can take a row, give it back, change it and delete it.

One row per model, parents first: each column gets the type map's sample, a relation points to
the row inserted for its target. The test then deletes its rows in reverse order through the
generated `delete_cascade`, and nothing else: a migrated database holds Django's own rows (content
types, permissions), which must survive. Samples are numbered by the field's place in its model,
so the columns of a row differ and none is a word Django writes.
"""

from .. import TargetError
from . import types, writes

# The Rust types whose values are `Copy`; others are cloned when used twice.
_COPY = {"i16", "i32", "i64", "f64", "bool", types.UUID, types.DATE, types.TIME, types.DATETIME, types.DECIMAL, types.IP}


def _rust(entity, f: dict) -> str:
    return types.entry({**f, "model": entity.label}).rust


def _value(entity, f: dict, place: str) -> str:
    """`place` (a field of an inserted row), cloned unless it is `Copy`."""
    return place if _rust(entity, f) in _COPY else f"{place}.clone()"


def _sample(entity, f: dict, n: int) -> str:
    """The field's sample: the one `ORM_BRIDGE['SAMPLES']` gives, else the n-th of its type."""
    if f.get("sample") is not None:
        return types.sample_override({**f, "model": entity.label}, f["sample"])
    return types.sample({**f, "model": entity.label}, n)


def _required(entity) -> set[str]:
    """The labels of the models a row of `entity` cannot exist without."""
    return {r["to"] for r in entity.desc["relations"] if not r["null"]}


def _cycle(entities: dict, among: list[str]) -> list[str]:
    """A cycle of required relations among the models of `among`, each of which has a required
    relation to another of them."""
    path, label = [], among[0]
    while label not in path:
        path.append(label)
        label = min(t for t in _required(entities[label]) if t in among)
    return sorted(path[path.index(label):])


def _order(entities: dict, skipped: set[str]) -> list[str]:
    """The labels in insert order: parents first wherever a relation allows, required ones always."""
    left = sorted(label for label in entities if label not in skipped)
    order = []
    while left:
        def ready(label, required_only):
            """No relation (or no required one) waits for a row not inserted yet; never a required
            relation to itself."""
            entity = entities[label]
            targets = _required(entity) if required_only else {r["to"] for r in entity.desc["relations"]}
            return label not in _required(entity) and not (targets - {label}) & set(left)
        found = next((label for label in left if ready(label, False)), None) \
            or next((label for label in left if ready(label, True)), None)
        if found is None:
            stuck = [label for label in left if _required(entities[label]) & set(left)]
            raise TargetError(f"smoke test: cycle of required relations through {', '.join(_cycle(entities, stuck))}")
        order.append(found)
        left.remove(found)
    return order


def _column_null(entity, column: str) -> bool:
    return next(f for f in entity.desc["fields"] if f["column"] == column)["null"]


def _left_out_keys(entity) -> set[str]:
    """The columns of the forward keys left out (ORM_BRIDGE['EXCLUDE_FIELDS']): plain columns that
    still point to rows the test does not know."""
    return {lo["column"] for lo in entity.desc.get("left_out", []) if lo["column"]}


def _skipped(entities: dict) -> tuple[set[str], list[str]]:
    """The models not inserted, and the comments saying why (and a line the test prints naming
    what `ORM_BRIDGE['SMOKE_SKIP']` left out)."""
    unmanaged = sorted(label for label, e in entities.items() if not e.desc["managed"])
    skipped, comments = set(unmanaged), []
    if unmanaged:
        comments += [f"// Not inserted: {', '.join(unmanaged)}. Their models say managed = False:",
                     "// Django does not create their tables, which may not take inserts."]
    for label, entity in sorted(entities.items()):
        keys = [lo for lo in entity.desc.get("left_out", []) if lo["column"] and not _column_null(entity, lo["column"])]
        if keys and label not in skipped:
            skipped.add(label)
            lo = keys[0]
            why = "which is not exported" if lo["to"] not in entities else "a relation left out by EXCLUDE_FIELDS"
            comments.append(f"// Not inserted: {label}, whose {lo['name']} points to {lo['to']}, {why}.")
    asked = sorted(label for label, e in entities.items() if e.desc.get("smoke_skip") and label not in skipped)
    comments += [f"// Not inserted: {label} (ORM_BRIDGE['SMOKE_SKIP'])." for label in asked]
    skipped |= set(asked)
    before = set(skipped)
    order = list(asked)
    changed = True
    while changed:
        changed = False
        for label, entity in sorted(entities.items()):
            missing = sorted(t for t in _required(entity) if t in skipped and t != label)
            if label not in skipped and missing:
                skipped.add(label)
                order.append(label)
                comments.append(f"// Not inserted: {label}, which needs a row of {', '.join(missing)}.")
                changed = True
    if asked:
        named = ", ".join(label for label in order if label in asked or label not in before)
        comments.append(f'println!("smoke: skipped {named} (ORM_BRIDGE[\'SMOKE_SKIP\'] and what needs them)");')
    for label, entity in sorted(entities.items()):
        checks = entity.desc.get("check_constraints") or []
        if checks and label not in skipped and not any(f.get("sample") is not None for f in entity.desc["fields"]):
            comments.append(f"// {label} has check constraints ({', '.join(c['name'] for c in checks)}) and no sample "
                            "in ORM_BRIDGE['SAMPLES']: the invented values may break them (set SAMPLES, or SMOKE_SKIP "
                            "the model).")
    return skipped, comments


def _names(entities: dict, order: list[str]) -> dict[str, str]:
    """The Rust variable of each model's row."""
    names = {}
    for label in order:
        entity = entities[label]
        # `mod_` loses its underscore: `shapes_mod__values` would not be snake case
        base = f"{entity.app.removeprefix('r#').rstrip('_')}_{entity.module.removeprefix('r#').rstrip('_')}"
        name, n = base, 1
        while name in names.values():
            n += 1
            name = f"{base}_{n}"
        names[label] = name
    return names


def _pointed(entity, pointing: list) -> set[str]:
    """The fields of `entity` that a relation (`to_field`) points to."""
    return {writes.target_field(entity, r["to_field"])["name"] for _, r in pointing}


def _block(entity, entities: dict, row: dict[str, str], inserted: set[str], pointed: set[str]) -> list[str]:
    """Insert one row of `entity`, read it back and compare, update a column and compare. The column
    updated is none a later row could point to or another row could share: no key, no unique column,
    no column a relation points to."""
    label, module = entity.label, f"models::{entity.short}"
    var, values = row[label], f"{row[label]}_values"
    relations = {r["column"]: r for r in entity.desc["relations"]}
    pk = next(f for f in entity.desc["fields"] if f["name"] == entity.desc["pk"])
    sets, set_fields, left_out = [], [], False
    for n, f in enumerate(entity.desc["fields"], start=1):
        name = types.rust_name(f["name"], label)
        generated_key = f is pk and "auto_increment = false" not in types.column_attrs({**f, "model": label})
        if f["auto_now"] or f["auto_now_add"] or generated_key:
            left_out = True   # Django's write defaults (`before_save` overwrites these) or the database fill it in
            continue
        r = relations.get(f["column"])
        if f["column"] in _left_out_keys(entity):
            value = "None"   # a key left out: nullable, else the model is not inserted
        elif r is None:
            value = _sample(entity, f, n)
        elif r["to"] in inserted and r["to"] != label:
            parent = entities[r["to"]]
            target = writes.target_field(parent, r["to_field"])
            value = _value(parent, target, f"{row[r['to']]}.{types.rust_name(target['name'], parent.label)}")
            if f["null"] and not target["null"]:
                value = f"Some({value})"
            elif target["null"] and not f["null"]:
                value = f'{value}.expect("{label}.{f["name"]}: the parent row has the value")'
        else:
            value = "None"   # a nullable relation to itself, or to a row not inserted before it
        sets.append(f"        {name}: Set({value}),")
        set_fields.append(f)
    lines = [f"    // {label}", f"    let {values} = {module}::ActiveModel {{", *sets]
    if left_out:
        lines.append("        ..Default::default()")
    key = f"{var}.{types.rust_name(pk['name'], label)}"
    key = key if _rust(entity, pk) in _COPY else f"{key}.clone()"
    find = f"{module}::Entity::find_by_id({key}).one(&db).await?"
    lines += ["    };", f"    let {var} = {values}.clone().insert(&db).await?;",
              f'    let found = {find}.expect("{label}: the row reads back");']
    for f in set_fields:
        name = types.rust_name(f["name"], label)
        lines.append(f'    assert_eq!(&found.{name}, {values}.{name}.as_ref(), "{label}.{f["name"]}");')
    plain = [(n, f) for n, f in enumerate(entity.desc["fields"], start=1)
             if f is not pk and f["column"] not in relations and f["column"] not in _left_out_keys(entity)
             and not f["auto_now"] and not f["auto_now_add"]
             and not f["unique"] and f["name"] not in pointed and f.get("sample") is None]
    plain.sort(key=lambda p: _sample(entity, p[1], p[0]) == _sample(entity, p[1], p[0] + 1))
    if not plain:
        lines.append("    // no column but keys to update")
        return lines
    n, f = plain[0]
    name = types.rust_name(f["name"], label)
    lines += [f"    let mut changed: {module}::ActiveModel = found.into();",
              f"    changed.{name} = Set({_sample(entity, f, n + 1)});",
              "    changed.clone().update(&db).await?;",
              f'    let found = {find}.expect("{label}: the row reads back");',
              f'    assert_eq!(&found.{name}, changed.{name}.as_ref(), "{label}.{f["name"]} after the update");']
    return lines


def _delete(entity, row: dict[str, str]) -> list[str]:
    label, module = entity.label, f"models::{entity.short}"
    pk = next(f for f in entity.desc["fields"] if f["name"] == entity.desc["pk"])
    key = f"{row[label]}.{types.rust_name(pk['name'], label)}"
    key = key if _rust(entity, pk) in _COPY else f"{key}.clone()"
    return [f'    assert_eq!({module}::delete_cascade(&db, {key}).await?.total, 1, "{label}: only its own row");',
            f'    assert!({module}::Entity::find_by_id({key}).one(&db).await?.is_none(), "{label}: the row is gone");']


def blocks(entities: dict) -> tuple[list[str], list[str], list[str]]:
    """The comments on the models left out, the block of each model in insert order, and the deletes."""
    skipped, comments = _skipped(entities)
    order = _order(entities, skipped)
    row = _names(entities, order)
    pointing = writes.referrers(entities)
    inserted, inserts = set(), []
    for label in order:
        pointed = _pointed(entities[label], pointing[label])
        inserts.append("\n".join(_block(entities[label], entities, row, inserted, pointed)))
        inserted.add(label)
    deletes = ["\n".join(_delete(entities[label], row)) for label in reversed(order)]
    return [f"    {c}" for c in comments], inserts, deletes
