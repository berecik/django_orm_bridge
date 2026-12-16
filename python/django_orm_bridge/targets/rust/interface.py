"""The plain items that make a model usable the same way everywhere, with no database: its interface
trait `<Model>Like` (one accessor per field) implemented for `Model`, `impl BridgeModel for Model`
(label, table, key, fields, relations) and the module `fields` of typed handles.

The shared members are written against the interface, not the struct, so any type implementing
it (a remote handle, a cached row, a test double) runs the same members."""

import json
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


def interface(entity, entities) -> list[str]:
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
    accessors = relation_accessors(entity, entities) + expression_accessors(entity)
    body = "\n".join(declared) + ("\n\n" + "\n\n".join(accessors) if accessors else "")
    return [
        doc + f"pub trait {trait} {{\n" + body + "\n}",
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


def _rel(name, kind, target, here: dict, there: dict, through=None, **more) -> dict:
    return {"name": name, "kind": kind, "target": target, "field": here["name"], "column": here["column"],
            "target_field": there["name"], "target_column": there["column"], "through": through,
            "nullable": here["null"], **more}


def _through(through_entity, source: dict, target: dict) -> dict:
    source_f = _field_by_column(through_entity, source["column"])
    target_f = _field_by_column(through_entity, target["column"])
    return {"label": through_entity.label, "table": through_entity.desc["table"],
            "source_field": source_f["name"], "source_column": source_f["column"],
            "target_field": target_f["name"], "target_column": target_f["column"],
            # a description without the key (before 0.5): not created by Django, so its rows
            # need a delete rule of their own in a remote delete (the safe side)
            "auto_created": bool(through_entity.desc.get("auto_created", False))}


def relations(entity, entities) -> list[dict]:
    """Every relation of the model, as `RelationMeta` will hold it: forward, reverse, many-to-many
    (its own, then those of other models that reach it by a related name)."""
    found = []
    for r in entity.desc["relations"]:
        target = entities[r["to"]]
        kind = "OneToOne" if r["kind"] == "one_to_one" else "ForeignKey"
        here = _field_by_column(entity, r["column"])
        found.append(_rel(r["name"], kind, r["to"], here, writes.target_field(target, r["to_field"]),
                          on_delete=r["on_delete"], default=here.get("default")))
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
                          _through(entities[m["through"]], to_here, to_target), symmetrical=m.get("symmetrical", False)))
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


_ON_DELETE = {"CASCADE": "Cascade", "PROTECT": "Protect", "RESTRICT": "Restrict", "SET_NULL": "SetNull",
              "DO_NOTHING": "DoNothing"}


def _on_delete(rel: dict) -> str:
    """The `OnDelete` of a forward relation; SET_DEFAULT carries the key's default as JSON text when
    it is a constant."""
    if rel["on_delete"] == "SET_DEFAULT":
        default = rel.get("default") or {}
        if default.get("kind") == "constant":
            return f"{SUPPORT}::OnDelete::SetDefault(Some({_string(json.dumps(default['value']))}))"
        return f"{SUPPORT}::OnDelete::SetDefault(None)"
    return f"{SUPPORT}::OnDelete::{_ON_DELETE[rel['on_delete']]}"


def _relation_meta(rel: dict, entities) -> str:
    indent = "        "
    head = _call(f"{SUPPORT}::RelationMeta::new", [
        _string(rel["name"]), f"{SUPPORT}::RelationKind::{rel['kind']}", _string(rel["target"]),
        f"<{entities[rel['target']].path}::Model as {SUPPORT}::BridgeModel>::FIELDS"], indent, "")
    lines = [head, _call(".on", [_string(rel[k]) for k in ("field", "column", "target_field", "target_column")],
                         indent + "    ", ""),
             f"{indent}    .target_table(<{entities[rel['target']].path}::Model as {SUPPORT}::BridgeModel>::TABLE)",
             f"{indent}    .target_relations(|| <{entities[rel['target']].path}::Model as {SUPPORT}::BridgeModel>::RELATIONS)"]
    if "on_delete" in rel:
        lines.append(f"{indent}    .on_delete({_on_delete(rel)})")
    if rel["through"]:
        t = rel["through"]
        through = _call(f"{SUPPORT}::Through::new", [
            _string(t["label"]), _string(t["table"]),
            f"({_string(t['source_field'])}, {_string(t['source_column'])})",
            f"({_string(t['target_field'])}, {_string(t['target_column'])})"], indent + "        ", "")
        if t.get("auto_created"):
            through += f"\n{indent}        .auto_created()"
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
    members = _expression_members(entity)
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
        args = [_string(member["name"]), types.FIELD_KIND + kind, "true" if nullable else "false"]
        if not reads_secret(entity, member):
            found.append(_call(f"{SUPPORT}::ExpressionMeta::new", args, "        "))
            continue
        one = _call(f"{SUPPORT}::ExpressionMeta::new", args, "        ", ".secret(),")
        found.append(one if "\n" not in one
                     else _call(f"{SUPPORT}::ExpressionMeta::new", args, "        ", "") + "\n        .secret(),")
    return found


def reads_secret(entity, member) -> bool:
    """Whether an `@expression` member's SQL names a secret column of its model. The export refuses
    such a member; a description that carries one anyway (written by hand, or by an older
    version) gets it marked secret, so no query read from data and no remote request uses it."""
    sql = member.get("sql") or ""
    return any(f'"{f["column"]}"' in sql for f in entity.desc["fields"] if f.get("secret"))


def column_kind(entity, f: dict, entities) -> str:
    """The `FieldKind` of a column; for a foreign key's column, that of the field it points to,
    read from the target model's own field (followed through a key that is itself a relation)."""
    relation = next((r for r in entity.desc["relations"] if r["column"] == f["column"]), None)
    if relation is None or relation["to"] not in entities:
        return types.field_kind(_field_desc(entity, f))
    target = entities[relation["to"]]
    return column_kind(target, writes.target_field(target, relation["to_field"]), entities)


def _field_meta(entity, f: dict, entities) -> str:
    """A field's `FieldMeta`, then `.max_length(n)` when Django gives one, `.secret()` for a
    secret field, `.generated()` for a key the database assigns and `.auto_now()` or
    `.auto_now_add()` for a field Django sets on a write (each on a line of its own after a call
    broken over lines, as rustfmt writes a chain)."""
    args = [_string(f["name"]), _string(f["column"]), column_kind(entity, f, entities),
            "true" if types.column_null(f) else "false"]
    chain = []
    if f.get("max_length") is not None:
        chain.append(f".max_length({int(f['max_length'])})")
    if types.is_secret(_field_desc(entity, f)):
        chain.append(".secret()")
    if types.is_generated_key(_field_desc(entity, f)):
        chain.append(".generated()")
    # what the store sets itself: under a policy that makes it read-only, a `save` ignores it
    if f.get("auto_now"):
        chain.append(".auto_now()")
    elif f.get("auto_now_add"):
        chain.append(".auto_now_add()")
    if not chain:
        return _call(f"{SUPPORT}::FieldMeta::new", args, "        ")
    one = _call(f"{SUPPORT}::FieldMeta::new", args, "        ", "".join(chain) + ",")
    if "\n" not in one:
        return one
    return _call(f"{SUPPORT}::FieldMeta::new", args, "        ", "") + "".join(f"\n        {c}" for c in chain) + ","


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
    fields = [_field_meta(entity, f, entities) for f in desc["fields"]]
    return (
        f"impl {SUPPORT}::BridgeModel for Model {{\n"
        f"    type Pk = {pk_type};\n"
        "    type New = New;\n"
        "    type Changes = Changes;\n"
        f"    const LABEL: &'static str = {_string(entity.label)};\n"
        f"    const TABLE: &'static str = {_string(desc['table'])};\n"
        f"    const PK: &'static str = {_string(pk['name'])};\n"
        f"    const FIELDS: &'static [{SUPPORT}::FieldMeta] = {_slice(fields)};\n"
        f"    const RELATIONS: &'static [{SUPPORT}::RelationMeta] = "
        f"{_slice([_relation_meta(r, entities) for r in relations(entity, entities)])};\n"
        f"    const EXPRESSIONS: &'static [{SUPPORT}::ExpressionMeta] = {_slice(expressions(entity))};\n"
        f"    const ORDERING: {SUPPORT}::DefaultOrdering = {ordering(entity)};\n"
        "    #[cfg(feature = \"seaorm\")]\n"
        f"    const SEA_ORM: Option<{SUPPORT}::SeaOrmOps<Self>> = Some({SUPPORT}::SeaOrmOps::of());\n\n"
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


# --- the Django-like API --------------------------------------------------------------------------

_STORE = f"{SUPPORT}::Store"
_FUTURE = "impl std::future::Future<Output = Result<{}, " + SUPPORT + "::StoreError>> + " + SUPPORT + "::MaybeSend"


def _field_named(entity, name: str) -> dict:
    return next(f for f in entity.desc["fields"] if f["name"] == name)


def _field_handle(entity, name: str) -> str:
    """The path of a field's handle: `crate::generated::shop::shop::fields::ID`."""
    names = [f["name"] for f in entity.desc["fields"]]
    return f"{entity.path}::fields::{handle_names(names)[names.index(name)]}"


def _rel_handle(entity, entities, name: str) -> str:
    fields = [f["name"] for f in entity.desc["fields"]]
    rels = [r["name"] for r in relations(entity, entities)]
    return f"{entity.path}::fields::{handle_names(fields + rels)[len(fields) + rels.index(name)]}"


field_handle = _field_handle
rel_handle = _rel_handle


def _expression_members(entity) -> list[tuple[str, str]]:
    """The `@expression` members with a typed handle: (name, Rust type)."""
    found = []
    for member in entity.desc["members"]:
        scalar, nullable = _expression_scalar(member["returns"])
        if member["kind"] == "expression" and scalar:
            rust = _EXPRESSION_TYPES[scalar]
            found.append((member["name"], f"Option<{rust}>" if nullable else rust))
    return found


def expression_handle(entity, name: str) -> str | None:
    """The path of an `@expression` member's typed handle; None when it has none."""
    members = _expression_members(entity)
    names = [n for n, _ in members]
    if name not in names:
        return None
    return f"{entity.path}::expressions::{handle_names(names)[names.index(name)]}"


def expression_accessors(entity) -> list[str]:
    """The default methods of `<Model>Like` that read an `@expression` member's value from the
    store (Django's `self.<member>`, one query), by the row's key: on every implementation."""
    found = []
    pk = _field_named(entity, entity.desc["pk"])
    key = f"self.{types.method_name(pk['name'], entity.label)}()"
    if types.entry({**pk, "model": entity.label}).rust not in types.COPY_TYPES:
        key += ".to_owned()"
    missing = f"{SUPPORT}::StoreError::DoesNotExist {{ model: {_string(entity.label)}.to_owned() }}"
    for name, rust in _expression_members(entity):
        handle = expression_handle(entity, name)
        found.append(
            f"    /// The value of the `@expression` member `{name}`, from the store (Django's `self.{name}`).\n"
            f"    fn {types.method_name(name, entity.label)}<S: {_STORE}>(&self, store: &S) -> {_FUTURE.format(rust)} {{\n"
            f"        let key = {key};\n"
            f"        async move {{\n"
            f"            let mut found = {handle}.values(store, vec![key]).await?;\n"
            f"            found.pop().map(|(_, value)| value).ok_or_else(|| {missing})\n"
            "        }\n    }")
    return found


def _back_relation(entity, rel: dict, entities) -> str | None:
    """The target's many-to-many relation that comes back through the same table, if it has one."""
    target = entities[rel["target"]]
    if rel.get("symmetrical"):
        return rel["name"]
    for back in relations(target, entities):
        if (back["kind"] == "ManyToMany" and back["target"] == entity.label and back["through"]
                and back["through"]["label"] == rel["through"]["label"]
                and back["through"]["source_field"] == rel["through"]["target_field"]):
            return back["name"]
    return None


def _keyed(entity, rel: dict, body: str, empty: str) -> str:
    """`body` with `key`, this row's value of the relation's field; `empty` when it is NULL."""
    key = f"self.{types.method_name(rel['field'], entity.label)}()"
    if not _field_named(entity, rel["field"])["null"]:
        return f"let key = {key};\n        {body}"
    return f"match {key} {{\n            Some(key) => {body},\n            None => {empty},\n        }}"


def relation_accessors(entity, entities) -> list[str]:
    """The default methods of `<Model>Like` that follow a relation through a store: a forward or
    reverse one-to-one relation as a future of the related row, a reverse or many-to-many one as a
    queryset. They read only the interface's accessors, so every implementation has them."""
    found = []
    for rel in relations(entity, entities):
        target = entities[rel["target"]]
        model = f"{target.path}::Model"
        name = types.method_name(rel["name"], entity.label)
        kind = rel["kind"]
        if kind in ("ForeignKey", "OneToOne", "ReverseOneToOne"):
            nullable = kind != "ReverseOneToOne" and rel["nullable"]
            if kind != "ReverseOneToOne" and rel["target_field"] == target.desc["pk"]:
                # the target's key: the store's `get`, which needs no query (nor its Meta.ordering)
                missing = (f"{SUPPORT}::StoreError::DoesNotExist {{ model: {_string(rel['target'])}.to_owned() }}")
                get = (f"{SUPPORT}::Store::get::<{model}>(store, key.to_owned())\n                .await?\n"
                       f"                .ok_or_else(|| {missing})")
            else:
                get = f"{model}::objects(store).get({_field_handle(target, rel['target_field'])}.exact(key)).await"
            if nullable:
                body = (f"let key = self.{types.method_name(rel['field'], entity.label)}();\n"
                        f"        async move {{\n            match key {{\n                Some(key) => {get}.map(Some),\n"
                        "                None => Ok(None),\n            }\n        }")
                returns = _FUTURE.format(f"Option<{model}>")
            else:
                body = _keyed(entity, rel, f"async move {{ {get} }}", "")
                returns = _FUTURE.format(model)
            what = f"The {rel['target']} of `{rel['name']}`, from the store (Django's `self.{rel['name']}`)."
            found.append(f"    /// {what}\n    fn {name}<S: {_STORE}>(&self, store: &S) -> {returns} {{\n        {body}\n    }}")
            continue
        queryset = f"{SUPPORT}::QuerySet<'s, {model}, S>"
        if kind == "Reverse":
            filtered = f"{model}::objects(store).filter({_field_handle(target, rel['target_field'])}.exact(key))"
        else:
            back = _back_relation(entity, rel, entities)
            if back is None:
                why = (f"{entity.label}.{rel['name']}: the related model has no relation back through the table, "
                       "so the rows cannot be asked for")
                body = f"{SUPPORT}::QuerySet::failed(store, {SUPPORT}::StoreError::Refused({_string(why)}.into()))"
                found.append(f"    /// The {rel['target']} rows of `{rel['name']}` (Django's `self.{rel['name']}`): not available, see the error.\n"
                             f"    fn {name}<'s, S: {_STORE}>(&self, store: &'s S) -> {queryset} {{\n        {body}\n    }}")
                continue
            here = _field_handle(entity, rel["field"])
            filtered = f"{model}::objects(store).filter({_rel_handle(target, entities, back)}.via({here}.exact(key)))"
        if _field_named(entity, rel["field"])["null"]:
            body = _keyed(entity, rel, filtered, f"{model}::objects(store).none()")
        else:
            body = f"let key = self.{types.method_name(rel['field'], entity.label)}();\n        {filtered}"
        found.append(f"    /// The {rel['target']} rows of `{rel['name']}`, as a queryset (Django's `self.{rel['name']}`).\n"
                     f"    fn {name}<'s, S: {_STORE}>(&self, store: &'s S) -> {queryset} {{\n        {body}\n    }}")
    return found


def manager(entity) -> str:
    """`Model::objects`, `save`, `delete` and `refresh_from_db`."""
    s = f"S: {_STORE}"
    error = f"{SUPPORT}::StoreError"
    return (
        "impl Model {\n"
        f"    /// `{entity.label.split('.')[1]}.objects` in `store`.\n"
        f"    pub fn objects<{s}>(store: &S) -> {SUPPORT}::QuerySet<'_, Model, S> {{\n"
        f"        {SUPPORT}::QuerySet::new(store)\n    }}\n\n"
        "    /// `save()`: writes the whole row, inserting it when its key is not in the store yet.\n"
        f"    pub async fn save<{s}>(&self, store: &S) -> Result<Model, {error}> {{\n"
        "        store.save(self.clone()).await\n    }\n\n"
        "    /// `delete()`: as Django deletes, following `on_delete`; what went, in all and per model.\n"
        f"    pub async fn delete<{s}>(self, store: &S) -> Result<{SUPPORT}::Deleted, {error}> {{\n"
        f"        store.delete::<Model>({SUPPORT}::BridgeModel::pk(&self)).await\n    }}\n\n"
        "    /// `refresh_from_db()`: the row as the store holds it now.\n"
        f"    pub async fn refresh_from_db<{s}>(&mut self, store: &S) -> Result<(), {error}> {{\n"
        f"        let pk = {SUPPORT}::BridgeModel::pk(self);\n"
        f"        *self = store.get::<Model>(pk).await?.ok_or_else(|| {error}::DoesNotExist {{\n"
        f"            model: {_string(entity.label)}.to_owned(),\n        }})?;\n        Ok(())\n    }}\n}}"
    )


def _serde_line(items: list[str]) -> str:
    return f"    #[serde({', '.join(items)})]\n" if items else ""


def _new_required(entity, f: dict) -> bool:
    """Whether `New` has the field plain (it has no default, its column is not null, not set by
    Django): a secret too, as a row is inserted with its value."""
    return not (types.column_null(f) or f["default"]["kind"] != "none" or f["auto_now"] or f["auto_now_add"]
                or types.is_generated_key(_field_desc(entity, f)))


def seaorm_model(entity, pk_type: str) -> str:
    """`impl SeaOrmModel for Model`: what `SeaOrmStore` needs (seaorm only)."""
    set_, not_set = "sea_orm::ActiveValue::Set", "sea_orm::ActiveValue::NotSet"
    new, changes = [], []
    for f in entity.desc["fields"]:
        rust = types.rust_name(f["name"], entity.label)
        secret = types.is_secret(f)
        if _new_required(entity, f):
            new.append(f"            {rust}: {set_}({'Some(' if secret else ''}new.{rust}{')' if secret else ''}),")
        elif f["null"]:
            new.append(f"            {rust}: new.{rust}.map_or({not_set}, |v| {set_}(Some(v))),")
        else:
            new.append(f"            {rust}: new.{rust}.map_or({not_set}, {set_}),")
        if f["name"] == entity.desc["pk"]:   # `Changes` has no key: a key is not changed
            changes.append(f"            {rust}: {not_set},")
        elif secret:   # `Changes` has `Option<T>`, the entity `Option<T>` (None: not read)
            changes.append(f"            {rust}: changes.{rust}.map_or({not_set}, |v| {set_}(Some(v))),")
        else:
            changes.append(f"            {rust}: changes.{rust}.map_or({not_set}, {set_}),")
    arms = [f"            {_string(m['name'])} => Some({types.rust_name(m['name'] + '_expr', entity.label)}()),"
            for m in entity.desc["members"] if m["kind"] == "expression"]
    if arms:
        expression = "        match name {\n" + "\n".join(arms) + "\n            _ => None,\n        }"
    else:
        expression = "        let _ = name;\n        None"
    lines = [
        "/// What `SeaOrmStore` needs of the model: its entity, `New` and `Changes` as active models,",
        "/// Django's write-time values, the SQL of its `@expression` members and its delete.",
        f"impl {SUPPORT}::SeaOrmModel for Model {{",
        "    type Entity = Entity;",
        "    type ActiveModel = ActiveModel;",
        "",
        "    fn active_new(new: New) -> ActiveModel {",
        "        ActiveModel {",
        *new,
        "        }",
        "    }",
        "",
        f"    fn active_changes({'changes' if len(entity.desc['fields']) > 1 else '_changes'}: Changes) -> ActiveModel {{",
        "        ActiveModel {",
        *changes,
        "        }",
        "    }",
        "",
        "    fn write_defaults(model: &mut ActiveModel, insert: bool) {",
        "        apply_write_defaults(model, insert);",
        "    }",
        "",
        "    fn expression(name: &str) -> Option<sea_orm::sea_query::SimpleExpr> {",
        expression,
        "    }",
        "",
        "    fn delete_cascade(",
        "        db: &sea_orm::DatabaseTransaction,",
        f"        pks: Vec<{pk_type}>,",
        f"    ) -> impl std::future::Future<Output = Result<{SUPPORT}::Deleted, {SUPPORT}::BridgeError>> + Send {{",
        "        delete_cascade_many(db, pks)",
        "    }",
        "}",
    ]
    return "\n".join(lines)


_SECRET_DEBUG = f"{SUPPORT}::__private::SecretDebug"


def has_secrets(entity) -> bool:
    return any(types.is_secret(_field_desc(entity, f)) for f in entity.desc["fields"])


def debug_impl(entity, struct: str) -> str:
    """`Debug` for `Model`, `New` or `Changes` of a model with a secret field: `<secret>` in place
    of its value (for `New` and `Changes`, `Some(<secret>)` when given)."""
    lines = []
    for f in entity.desc["fields"]:
        if struct == "Changes" and f["name"] == entity.desc["pk"]:
            continue
        place = f"self.{types.rust_name(f['name'], entity.label)}"
        optional = struct == "Changes" or (struct == "New" and not _new_required(entity, f))
        if types.is_secret(_field_desc(entity, f)):
            value = f"&{place}.as_ref().map(|_| {_SECRET_DEBUG})" if optional else f"&{_SECRET_DEBUG}"
        else:
            value = f"&{place}"
        lines.append(f"            .field({_string(f['name'])}, {value})")
    return (f"impl std::fmt::Debug for {struct} {{\n"
            "    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n"
            f"        f.debug_struct({_string(struct)})\n" + "\n".join(lines) + "\n            .finish()\n    }\n}")


def write_structs(entity) -> list[str]:
    """`New` and `Changes`, in the JSON form of the model, and the serde helpers of `Changes`'
    nullable fields."""
    new, changes, helpers = [], [], []
    for f in entity.desc["fields"]:
        fd = _field_desc(entity, f)
        rust = types.rust_name(f["name"], entity.label)
        inner = types.entry(fd).rust
        secret = types.is_secret(fd)
        optional = types.serde_attrs({**fd, "null": True, "secret": False}, rust)
        # an optional secret is left out of the JSON form when absent and always outside the stores
        skip = types.SECRET_ABSENT if secret else "Option::is_none"
        absent = ["default", f"skip_serializing_if = {_string(skip)}"]
        if _new_required(entity, f):
            # a required secret has no default: a JSON form without it does not read as a `New`
            # (an empty value would be inserted otherwise)
            attrs = [a for a in types.serde_attrs({**fd, "null": False}, rust) if not (secret and a == "default")]
            new.append(_serde_line(attrs) + f"    pub {rust}: {inner},")
        else:
            new.append(_serde_line(absent + optional) + f"    pub {rust}: Option<{inner}>,")
        if f["name"] == entity.desc["pk"]:
            continue   # the key of a row is not changed (insert a new row, delete the old one)
        if not f["null"] or secret:   # a secret is set or left as it is, never NULL
            changes.append(_serde_line(absent + optional) + f"    pub {rust}: Option<{inner}>,")
            continue
        plain = f["name"].lower()
        rename = [a for a in optional if a.startswith("rename")]
        changes.append(_serde_line(absent + rename + [f'serialize_with = "changes_serde::{plain}_ser"',
                                                      f'deserialize_with = "changes_serde::{plain}_de"'])
                       + f"    pub {rust}: Option<Option<{inner}>>,")
        with_ = types.entry(fd).serde_with
        if with_ == types.SERDE_DECIMAL:
            ser = f"{with_}::option::serialize::<{types.decimal_places(fd)}, S>(inner, s)"
            de = f"{with_}::option::deserialize(d)"
        elif with_:
            ser, de = f"{with_}::option::serialize(inner, s)", f"{with_}::option::deserialize(d)"
        else:
            ser = "serde::Serialize::serialize(inner, s)"
            de = f"<Option<{inner}> as serde::Deserialize>::deserialize(d)"
        helpers.append(
            f"    pub fn {plain}_ser<S: serde::Serializer>(value: &Option<Option<{inner}>>, s: S) -> Result<S::Ok, S::Error> {{\n"
            f"        match value {{\n            Some(inner) => {ser},\n            None => s.serialize_none(),\n        }}\n    }}\n\n"
            f"    pub fn {plain}_de<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<{inner}>>, D::Error> {{\n"
            f"        {de}.map(Some)\n    }}")
    secret = has_secrets(entity)
    debug = "" if secret else "Debug, "
    derive = f"#[derive(Clone, {debug}PartialEq, serde::Serialize, serde::Deserialize)]"
    found = [
        f"/// A row of {entity.label} to insert (`Model::objects(&store).create(new)`): the fields without a\n"
        "/// default plain, the others `Option` (None: not given, left out of the JSON form).\n"
        f"{derive}\npub struct New {{\n" + "\n".join(new) + "\n}",
        f"/// The fields of {entity.label} to change (`queryset.update(changes)`): None leaves a field as it is;\n"
        "/// a nullable field is `Option<Option<T>>`, `Some(None)` setting it NULL.\n"
        "/// It has no field for the primary key: a row's key is not changed (an unknown key in JSON is an\n"
        "/// error).\n"
        f"#[derive(Clone, {debug}Default, PartialEq, serde::Serialize, serde::Deserialize)]\n"
        f"#[serde(deny_unknown_fields)]\npub struct Changes {{\n"
        + "\n".join(changes) + "\n}",
    ]
    if secret:
        found += [debug_impl(entity, "New"), debug_impl(entity, "Changes")]
    if helpers:
        found.append("/// The JSON form of `Changes`' nullable fields: absent, `null`, or the value.\n"
                     "mod changes_serde {\n" + "\n\n".join(helpers) + "\n}")
    return found
