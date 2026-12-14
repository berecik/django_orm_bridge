"""The plain items that make a model usable the same way everywhere, with no database: its interface
trait `<Model>Like` (one accessor per field) implemented for `Model`, `impl BridgeModel for Model`
(label, table, key, fields, relations) and the module `fields` of typed handles.

The shared members are written against the interface, not the struct, so any type implementing
it (a remote handle, a cached row, a test double) runs the same members."""

import re

from .. import TargetError
from . import types, writes
from .names import snake, upper_camel

SUPPORT = "django_orm_bridge"
# The longest line of a metadata entry before it is broken over lines.
_WIDTH = 100
# Prefixes of a method name for which clippy's `wrong_self_convention` expects another receiver.
_CONVENTIONS = ("from_", "into_", "to_")


def like_trait(entity) -> str:
    return f"{upper_camel(entity.desc['name'])}Like"


def _field_desc(entity, f: dict) -> dict:
    return {**f, "model": entity.label}


def accessor(entity, f: dict) -> tuple[str, str]:
    """An accessor of the interface: its return type and its body on `Model`. A `Copy` value is
    returned as it is, text as `&str`, bytes as `&[u8]`, anything else borrowed; `Option` of those
    for a nullable field."""
    rust = types.entry(_field_desc(entity, f)).rust
    place = f"self.{types.rust_name(f['name'], entity.label)}"
    if rust in types.COPY_TYPES:
        return (f"Option<{rust}>" if f["null"] else rust), place
    borrowed = {"String": "str", "Vec<u8>": "[u8]"}.get(rust)
    if f["null"]:
        if borrowed:
            return f"Option<&{borrowed}>", f"{place}.as_deref()"
        return f"Option<&{rust}>", f"{place}.as_ref()"
    return f"&{borrowed or rust}", f"&{place}"


def _method(name: str, returns: str, body: str) -> str:
    return f"    fn {name}(&self) -> {returns} {{\n        {body}\n    }}"


def interface(entity) -> list[str]:
    """The trait `<Model>Like` and its implementation for `Model`."""
    trait = like_trait(entity)
    declared, methods = [], []
    for f in entity.desc["fields"]:
        name = types.method_name(f["name"], entity.label)
        returns, body = accessor(entity, f)
        if name != types.rust_name(f["name"], entity.label):
            declared.append(f"    /// Reads the field `{f['name']}`: `Model` has a method `{f['name']}` already.")
        declared.append(f"    fn {name}(&self) -> {returns};")
        methods.append(_method(name, returns, body))
    doc = (f"/// The interface of {entity.label}: one accessor per field, named as the struct's field. `Model`\n"
           "/// implements it, and so may any other type that offers the same data (a remote handle, a cached\n"
           f"/// row, a test double): with `impl {entity.trait} for <type> {{}}`, the shared members run on it.\n")
    if any(f["name"].startswith(_CONVENTIONS) for f in entity.desc["fields"]):
        doc += "#[allow(clippy::wrong_self_convention)]\n"
    return [
        doc + f"pub trait {trait} {{\n" + "\n".join(declared) + "\n}",
        f"impl {trait} for Model {{\n" + "\n\n".join(methods) + "\n}",
    ]


def generated_delegation(entity) -> str:
    """`<Model>Like` for the `Generated` wrapper: each accessor asks the wrapped implementation."""
    trait = like_trait(entity)
    methods = [_method(types.method_name(f["name"], entity.label), accessor(entity, f)[0],
                       f"self.0.{types.method_name(f['name'], entity.label)}()")
               for f in entity.desc["fields"]]
    return f"impl<T: {trait}> {trait} for Generated<'_, T> {{\n" + "\n\n".join(methods) + "\n}"


# --- metadata -------------------------------------------------------------------------------------


def _field_by_column(entity, column: str) -> dict:
    return next(f for f in entity.desc["fields"] if f["column"] == column)


def _relation_named(entity, name: str) -> dict:
    found = next((r for r in entity.desc["relations"] if r["name"] == name), None)
    if found is None:
        raise TargetError(f"{entity.label}: no relation {name}")
    return found


def _through_fields(entity, m: dict, entities) -> tuple[dict, dict]:
    """The through model's relation to the model of `m` (`entity`) and the one to its target."""
    through = entities[m["through"]]
    names = m.get("through_fields")
    if not names:   # `render` refuses a description of an older format first
        raise TargetError(f"{entity.label}.{m['name']}: the description does not name the relations of the "
                          f"through model {m['through']} (through_fields): it was written by a version before 0.3; "
                          "run `manage.py orm_bridge export` again")
    return _relation_named(through, names[0]), _relation_named(through, names[1])


def _rel(name, kind, target, here: dict, there: dict, through=None) -> dict:
    return {"name": name, "kind": kind, "target": target, "field": here["name"], "column": here["column"],
            "target_field": there["name"], "target_column": there["column"], "through": through}


def _through(through_entity, source: dict, target: dict) -> dict:
    source_f = _field_by_column(through_entity, source["column"])
    target_f = _field_by_column(through_entity, target["column"])
    return {"label": through_entity.label, "table": through_entity.desc["table"],
            "source_field": source_f["name"], "source_column": source_f["column"],
            "target_field": target_f["name"], "target_column": target_f["column"]}


def relations(entity, entities) -> list[dict]:
    """Every relation of the model, as `RelationMeta` will hold it: forward, reverse, many-to-many
    (its own, then those of other models that reach it by a related name)."""
    found = []
    for r in entity.desc["relations"]:
        target = entities[r["to"]]
        kind = "OneToOne" if r["kind"] == "one_to_one" else "ForeignKey"
        found.append(_rel(r["name"], kind, r["to"], _field_by_column(entity, r["column"]),
                          writes.target_field(target, r["to_field"])))
    for r in entity.desc["reverse"]:
        source = entities[r["from"]]
        via = _relation_named(source, r["via"])
        kind = "ReverseOneToOne" if r["kind"] == "one_to_one" else "Reverse"
        found.append(_rel(r["name"], kind, r["from"], writes.target_field(entity, via["to_field"]),
                          _field_by_column(source, via["column"])))
    for m in entity.desc["many_to_many"]:
        to_here, to_target = _through_fields(entity, m, entities)
        found.append(_rel(m["name"], "ManyToMany", m["to"], writes.target_field(entity, to_here["to_field"]),
                          writes.target_field(entities[m["to"]], to_target["to_field"]),
                          _through(entities[m["through"]], to_here, to_target)))
    for other in entities.values():
        for m in other.desc["many_to_many"]:
            if m["to"] != entity.label or not m["related_name"]:
                continue
            to_source, to_here = _through_fields(other, m, entities)
            found.append(_rel(m["related_name"], "ManyToMany", other.label,
                              writes.target_field(entity, to_here["to_field"]),
                              writes.target_field(other, to_source["to_field"]),
                              _through(entities[m["through"]], to_here, to_source)))
    return found


def _call(function: str, args: list[str], indent: str, tail: str = ",") -> str:
    """A call on one line when it fits, else one argument per line, as rustfmt writes it."""
    one = f"{indent}{function}({', '.join(args)}){tail}"
    if len(one) <= _WIDTH:
        return one
    inner = "".join(f"{indent}    {a},\n" for a in args)
    return f"{indent}{function}(\n{inner}{indent}){tail}"


def _string(text: str) -> str:
    return types.rust_string(text)


def _relation_meta(rel: dict, entities) -> str:
    indent = "        "
    head = _call(f"{SUPPORT}::RelationMeta::new", [
        _string(rel["name"]), f"{SUPPORT}::RelationKind::{rel['kind']}", _string(rel["target"]),
        f"<{entities[rel['target']].path}::Model as {SUPPORT}::BridgeModel>::FIELDS"], indent, "")
    lines = [head, _call(".on", [_string(rel[k]) for k in ("field", "column", "target_field", "target_column")],
                         indent + "    ", "")]
    if rel["through"]:
        t = rel["through"]
        through = _call(f"{SUPPORT}::Through::new", [
            _string(t["label"]), _string(t["table"]),
            f"({_string(t['source_field'])}, {_string(t['source_column'])})",
            f"({_string(t['target_field'])}, {_string(t['target_column'])})"], indent + "        ", "")
        lines.append(f"{indent}    .through(\n{through},\n{indent}    )")
    return "\n".join(lines) + ","


def _slice(entries: list[str]) -> str:
    return "&[]" if not entries else "&[\n" + "\n".join(entries) + "\n    ]"


_EXPRESSION_KINDS = {"int": "Int { bits: 64 }", "float": "Float", "bool": "Bool", "str": "Text"}
# The Rust value type of an expression member of each kind, for its typed handle.
_EXPRESSION_TYPES = {"int": "i64", "float": "f64", "bool": "bool", "str": "String"}


def _expression_scalar(returns: str) -> tuple[str | None, bool]:
    """The scalar (`int`, `float`, `bool`, `str`) of an `@expression` member's annotation, None for
    another one, and whether it allows None."""
    parts = [p.strip() for p in returns.split("|")]
    m = re.fullmatch(r"(?:typing\.)?Optional\[(\w+)\]", returns.strip())
    if m:
        parts = [m.group(1), "None"]
    rest = [p for p in parts if p != "None"]
    scalar = rest[0] if len(rest) == 1 and rest[0] in _EXPRESSION_KINDS else None
    return scalar, "None" in parts


def expression_kind(returns: str) -> tuple[str, bool]:
    """The `FieldKind` and nullability of an `@expression` member's annotation (`int`, `str | None`);
    `Other` for an annotation outside the scalars."""
    scalar, nullable = _expression_scalar(returns)
    return (_EXPRESSION_KINDS[scalar] if scalar else "Other"), nullable


def expression_handles(entity) -> str | None:
    """The module `expressions`: an `Expression<Model, T>` per `@expression` member whose
    annotation is a scalar; None when there is none."""
    members = []
    for member in entity.desc["members"]:
        scalar, nullable = _expression_scalar(member["returns"])
        if member["kind"] == "expression" and scalar:
            rust = _EXPRESSION_TYPES[scalar]
            members.append((member["name"], f"Option<{rust}>" if nullable else rust))
    if not members:
        return None
    names = handle_names([name for name, _ in members])
    lines = [f"    pub const {const}: Expression<Model, {rust}> = Expression::new({_string(name)});"
             for const, (name, rust) in zip(names, members)]
    return (f"/// Typed handles on the `@expression` members of {entity.label}, for queries: "
            f"`expressions::{names[0]}`.\n"
            f"pub mod expressions {{\n    use {SUPPORT}::Expression;\n\n    use super::Model;\n\n"
            + "\n".join(lines) + "\n}")


def ordering(entity) -> str:
    """`Meta.ordering` as the description carries it."""
    found = entity.desc.get("ordering") or {"keys": []}
    if "not_carried" in found:
        return f"{SUPPORT}::DefaultOrdering::NotCarried({_string(found['not_carried'])})"
    keys = ", ".join(f"{SUPPORT}::OrderMeta::new({_string(name)}, {'true' if desc else 'false'})"
                     for name, desc in found["keys"])
    return f"{SUPPORT}::DefaultOrdering::Keys(&[{keys}])"


def expressions(entity) -> list[str]:
    found = []
    for member in entity.desc["members"]:
        if member["kind"] != "expression":
            continue
        kind, nullable = expression_kind(member["returns"])
        found.append(_call(f"{SUPPORT}::ExpressionMeta::new", [
            _string(member["name"]), types.FIELD_KIND + kind, "true" if nullable else "false"], "        "))
    return found


def column_kind(entity, f: dict, entities) -> str:
    """The `FieldKind` of a column; for a foreign key's column, that of the field it points to,
    read from the target model's own field (followed through a key that is itself a relation)."""
    relation = next((r for r in entity.desc["relations"] if r["column"] == f["column"]), None)
    if relation is None or relation["to"] not in entities:
        return types.field_kind(_field_desc(entity, f))
    target = entities[relation["to"]]
    return column_kind(target, writes.target_field(target, relation["to_field"]), entities)


def bridge_model(entity, entities) -> str:
    """`impl BridgeModel for Model`."""
    desc = entity.desc
    pk = next((f for f in desc["fields"] if f["name"] == desc["pk"]), None)
    if pk is None:
        raise TargetError(f"{entity.label}: the primary key {desc['pk']} is not one of its own fields")
    pk_type = types.entry(_field_desc(entity, pk)).rust
    pk_value = f"self.{types.rust_name(pk['name'], entity.label)}"
    if pk_type not in types.COPY_TYPES:
        pk_value += ".clone()"
    fields = [_call(f"{SUPPORT}::FieldMeta::new", [
        _string(f["name"]), _string(f["column"]), column_kind(entity, f, entities), "true" if f["null"] else "false",
    ], "        ") for f in desc["fields"]]
    return (
        f"impl {SUPPORT}::BridgeModel for Model {{\n"
        f"    type Pk = {pk_type};\n"
        f"    const LABEL: &'static str = {_string(entity.label)};\n"
        f"    const TABLE: &'static str = {_string(desc['table'])};\n"
        f"    const PK: &'static str = {_string(pk['name'])};\n"
        f"    const FIELDS: &'static [{SUPPORT}::FieldMeta] = {_slice(fields)};\n"
        f"    const RELATIONS: &'static [{SUPPORT}::RelationMeta] = "
        f"{_slice([_relation_meta(r, entities) for r in relations(entity, entities)])};\n"
        f"    const EXPRESSIONS: &'static [{SUPPORT}::ExpressionMeta] = {_slice(expressions(entity))};\n"
        f"    const ORDERING: {SUPPORT}::DefaultOrdering = {ordering(entity)};\n\n"
        f"    fn pk(&self) -> {pk_type} {{\n        {pk_value}\n    }}\n}}"
    )


# --- handles --------------------------------------------------------------------------------------


def handle_names(names: list[str]) -> list[str]:
    """The constant of each name, in order: its words in upper snake case (`price_cents` ->
    `PRICE_CENTS`, `logoUrl` -> `LOGO_URL`). A name whose constant an earlier one took gets `_`
    appended until it is free; the fields come first, so a relation yields to a field."""
    taken, found = set(), []
    for name in names:
        const = snake(name).upper()
        while const in taken:
            const += "_"
        taken.add(const)
        found.append(const)
    return found


def handles(entity, entities) -> str:
    """The module `fields`: a `Field<Model, T>` per field, `T` the struct field's type, and a
    `Rel<Model, Target>` per relation."""
    rels = relations(entity, entities)
    fields = entity.desc["fields"]
    names = handle_names([f["name"] for f in fields] + [r["name"] for r in rels])
    lines = [f"    pub const {const}: Field<Model, {types.rust_type(_field_desc(entity, f))}> = "
             f"Field::new({_string(f['name'])});" for const, f in zip(names, fields)]
    lines += [f"    pub const {const}: Rel<Model, {entities[r['target']].path}::Model> = Rel::new({_string(r['name'])});"
              for const, r in zip(names[len(fields):], rels)]
    imports = f"{SUPPORT}::{{Field, Rel}}" if rels else f"{SUPPORT}::Field"
    return (f"/// Typed handles on the fields and relations of {entity.label}, for queries: `fields::{names[0]}`.\n"
            f"pub mod fields {{\n    use {imports};\n\n    use super::Model;\n\n" + "\n".join(lines) + "\n}")
