"""Render a whole Rust crate from a description.

Every model gets a generated file (rewritten on every run) and a custom file (created once). The
generated file holds `Model`, one struct that always derives serde and is a SeaORM entity with the
crate's `seaorm` feature; its interface `<Model>Like`, metadata (`BridgeModel`) and field handles
(`fields`, see `interface.py`); and `<Model>Shared: <Model>Like`, a trait whose default methods are
the generated bodies of the `@shared` members, written against the interface, so they run on any
implementation of it; with the feature, also the relations, the write and delete
functions and a `<name>_expr()` function per `@expression` member. The custom file implements the
trait and, with the feature, `ActiveModelBehavior`, so overriding a member there survives every
regeneration. The crate's `tests/` gets a serde test, which needs no database, and a smoke test and
a parity test, which need the feature.

All the decisions are made here; the templates only place ready strings.
"""

import hashlib
import json
import re
import tomllib
from collections import defaultdict
from dataclasses import dataclass, field
from functools import cache
from pathlib import Path

from django.template import Context, Engine, TemplateDoesNotExist, engines
from django.template.backends.django import DjangoTemplates

from ...export import FORMAT, dumps
from ...generate import CUSTOM_DIR, GENERATED_DIR, GENERATED_HEADER, TESTS_DIR, Rendered
from .. import TargetError
from . import interface, parity, serde, smoke, types, writes
from .names import snake, upper_camel
from ...translate import database
from .printer import print_expr, print_member
from .upgrade import SUPPORT_MINOR

HEADER_GENERATED = GENERATED_HEADER
HEADER_ONCE = "// Created once by django_orm_bridge. This file is yours; it is never overwritten."

# The oldest Rust release the generated crate builds on, as the support crate's `rust-version`:
# two releases before the newest one in use (see the supported versions in the README).
RUST_VERSION = "1.94"
# The SeaORM line and features of the support crate (`rust/Cargo.toml`), plus decimals.
SEA_ORM_VERSION = "1.1.20"
SEA_ORM_FEATURES = ["sqlx-postgres", "runtime-tokio-rustls", "macros", "with-chrono", "with-json", "with-uuid",
                    "with-ipnetwork", "postgres-array", "with-rust_decimal"]

# The crate's own top-level modules, which an app module must not shadow.
_CRATE_MODULES = (GENERATED_DIR.removeprefix("src/"), CUSTOM_DIR.removeprefix("src/"))
_SCALARS = {"int": "i64", "float": "f64", "bool": "bool", "str": "String"}
_OPTIONAL = [re.compile(p) for p in (r"(\w+) \| None", r"None \| (\w+)", r"(?:typing\.)?Optional\[(\w+)\]")]


# --- templates ------------------------------------------------------------------------------------


@cache
def _fallback_engine() -> Engine:
    return Engine(app_dirs=True)


# The package's own templates, which a project's template of the same name overrides.
_OWN_TEMPLATES = Path(__file__).resolve().parents[2] / "templates"
# The templates found under the target's former folder name during one `render`.
_legacy_used: list[str] = []


def _template(name: str):
    """`orm_bridge/rust/<name>.tmpl` from the project's Django template engine, so a project overrides
    one by name. A project's override under the former folder, `orm_bridge/seaorm/`, is used where
    the project has none under `orm_bridge/rust/` (and reported, as that name goes away in 0.4)."""
    engine = next((e.engine for e in engines.all() if isinstance(e, DjangoTemplates)), None) or _fallback_engine()
    found = engine.get_template(f"orm_bridge/rust/{name}.tmpl")
    if Path(found.origin.name).resolve().is_relative_to(_OWN_TEMPLATES):
        try:
            legacy = engine.get_template(f"orm_bridge/seaorm/{name}.tmpl")
        except TemplateDoesNotExist:
            return found
        _legacy_used.append(f"orm_bridge/seaorm/{name}.tmpl")
        return legacy
    return found


def _render(name: str, context: dict) -> str:
    """The rendered template, ending in exactly one newline."""
    return _template(name).render(Context(context, autoescape=False)).rstrip("\n") + "\n"


# --- names ----------------------------------------------------------------------------------------


@dataclass
class _Entity:
    desc: dict
    label: str
    app: str        # the module of the app
    module: str     # the module of the model inside the app
    columns: dict = field(default_factory=dict)   # field name -> Column variant

    @property
    def path(self) -> str:
        return f"crate::{GENERATED_DIR.removeprefix('src/')}::{self.app}::{self.module}"

    @property
    def short(self) -> str:
        return f"{self.app}::{self.module}"

    @property
    def trait(self) -> str:
        return f"{upper_camel(self.desc['name'])}Shared"


def _file_name(module: str) -> str:
    return module.removeprefix("r#")


def _module(name: str, label: str) -> str:
    """The Rust module of an app or a model. `mod` (as `r#mod`) would be in the file `mod.rs`, which
    is the file of the enclosing module, so it becomes `mod_` (which no snake-cased name is)."""
    module = types.rust_name(snake(name), label)
    return "mod_" if module == "r#mod" else module


def _entities(description: dict) -> dict[str, _Entity]:
    found, modules = {}, {}
    for desc in description["models"]:
        label = f"{desc['app']}.{desc['name']}"
        entity = _Entity(desc, label, _module(desc["app"], label), _module(desc["name"], label))
        if entity.app in _CRATE_MODULES:
            raise TargetError(f"the app {entity.app} would become the crate's own module {entity.app}; "
                              "give the app another label or leave it out of ORM_BRIDGE")
        other = modules.setdefault((entity.app, entity.module), label)
        if other != label:
            raise TargetError(f"{other} and {label} both become the module {entity.short}; rename one of the models")
        variants = {}
        for f in desc["fields"]:
            variant = upper_camel(f["name"])
            if variant in variants:
                raise TargetError(f"{label}: the fields {variants[variant]} and {f['name']} both become Column::{variant}")
            variants[variant] = f["name"]
            entity.columns[f["name"]] = variant
        found[label] = entity
    return found


# --- entity ---------------------------------------------------------------------------------------


def _not_snake(name: str) -> bool:
    """Whether rustc's `non_snake_case` lint fires on a field of this name."""
    return any(c.isupper() for c in name) or "__" in name.strip("_")


# The longest line of a field attribute before it is broken over lines, as rustfmt breaks it.
_ATTRIBUTE_WIDTH = 100
SEAORM = 'feature = "seaorm"'
CFG_SEAORM = f"#[cfg({SEAORM})]"


def _column(entity: _Entity, f: dict) -> str:
    field_desc = {**f, "model": entity.label}
    attrs = types.column_attrs(field_desc)
    name = f["name"]
    rust = types.rust_name(name, entity.label)
    if f["column"] == name and snake(upper_camel(name)) != name:
        # SeaORM would derive the column name from the snake-cased field name: name it as it is
        attrs.insert(0, f"column_name = {types.rust_string(f['column'])}")
    lines = []
    if attrs:
        inner = f"sea_orm({', '.join(attrs)})"
        line = f"    #[cfg_attr({SEAORM}, {inner})]"
        lines.append(line if len(line) <= _ATTRIBUTE_WIDTH else f"    #[cfg_attr(\n        {SEAORM},\n        {inner}\n    )]")
    serde_attrs = types.serde_attrs(field_desc, rust)
    if serde_attrs:
        lines.append(f"    #[serde({', '.join(serde_attrs)})]")
    return "\n".join([*lines, f"    pub {rust}: {types.rust_type(field_desc)},"])


def seaorm_only(item: str) -> str:
    """The item compiled only with the `seaorm` feature: the attribute goes after its doc comment."""
    lines = item.split("\n")
    at = next(i for i, line in enumerate(lines) if not line.startswith("///"))
    return "\n".join([*lines[:at], CFG_SEAORM, *lines[at:]])


# --- relations ------------------------------------------------------------------------------------


@dataclass(frozen=True)
class _Link:
    """One way a model reaches another: a forward relation, a reverse one or a many-to-many."""
    kind: str       # "forward", "reverse" or "many_to_many"
    name: str
    target: str     # the label of the model it reaches
    item: dict      # the relation, reverse or many-to-many of the description


class _Relations:
    def __init__(self, entities: dict[str, _Entity]):
        self.entities = entities
        self.links: dict[str, dict[str, list[_Link]]] = {label: defaultdict(list) for label in entities}
        for label, entity in entities.items():
            for r in entity.desc["relations"]:
                self.links[label][r["to"]].append(_Link("forward", r["name"], r["to"], r))
            for r in entity.desc["reverse"]:
                self.links[label][r["from"]].append(_Link("reverse", r["name"], r["from"], r))
            for m in entity.desc["many_to_many"]:
                self.links[label][m["to"]].append(_Link("many_to_many", m["name"], m["to"], m))
                if m["to"] != label and m["related_name"]:
                    self.links[m["to"]][label].append(_Link("many_to_many", m["related_name"], label, m))

    def related(self, label: str, target: str) -> bool:
        """Whether `label` gets `Related<target>`: one link only, and SeaORM can express it."""
        links = self.links[label].get(target, [])
        if label == target or len(links) != 1:
            return False
        link = links[0]
        if link.kind == "reverse":   # has_many / has_one need the other side's Related impl
            return self.related(target, label)
        if link.kind == "many_to_many":
            return self.through(link, label) is not None
        return True

    def through(self, link: _Link, here: str) -> tuple[str, str] | None:
        """The through table's relation to `here` (whose file this is) and the one to the link's target."""
        through = self.entities[link.item["through"]].desc["relations"]
        to_here = [r["name"] for r in through if r["to"] == here]
        to_target = [r["name"] for r in through if r["to"] == link.target]
        if here == link.target or len(to_here) != 1 or len(to_target) != 1:
            return None
        return to_here[0], to_target[0]


def _variant(name: str) -> str:
    return upper_camel(name)


def _target_column(target: _Entity, to_field: str) -> str:
    """The Column variant of the field a relation points to (a relation's own column when it is one)."""
    return target.columns[writes.target_field(target, to_field)["name"]]


def _belongs_to(entity: _Entity, r: dict, target: _Entity) -> str:
    own = next(f["name"] for f in entity.desc["fields"] if f["column"] == r["column"])
    from_col = f"Column::{entity.columns[own]}"
    if target is entity:
        to_col = f"Column::{_target_column(target, r['to_field'])}"
        return f'    #[sea_orm(belongs_to = "Entity", from = "{from_col}", to = "{to_col}")]\n    {_variant(r["name"])},'
    to_col = f"{target.path}::Column::{_target_column(target, r['to_field'])}"
    return (f"    #[sea_orm(\n        belongs_to = \"{target.path}::Entity\",\n        from = \"{from_col}\",\n"
            f"        to = \"{to_col}\"\n    )]\n    {_variant(r['name'])},")


def _related(target: _Entity, to: str, via: str | None = None) -> str:
    lines = [f"impl Related<{target.path}::Entity> for Entity {{",
             f"    fn to() -> RelationDef {{\n        {to}\n    }}"]
    if via:
        lines.append(f"    fn via() -> Option<RelationDef> {{\n        Some({via})\n    }}")
    return "\n".join(lines) + "\n}"


def _relations(entity: _Entity, relations: _Relations) -> tuple[str, list[str], list[str]]:
    """The Relation enum, the comments about what SeaORM cannot express, and the Related impls."""
    variants, comments, impls = [], [], []
    names: dict[str, str] = {}
    entities = relations.entities

    def add(variant_text: str, name: str):
        variant = _variant(name)
        if variant in names:
            raise TargetError(f"{entity.label}: the relations {names[variant]} and {name} both become Relation::{variant}")
        names[variant] = name
        variants.append(variant_text)

    for r in entity.desc["relations"]:
        target = entities[r["to"]]
        add(_belongs_to(entity, r, target), r["name"])
        if target is entity:
            v = _variant(r["name"])
            others = f"the {r['related_name']}" if r["related_name"] else "the rows that point here"
            comments.append(f"// {r['name']} points back to this entity (SeaORM has no Related<Entity> for Entity): "
                            f"join Relation::{v}.def() to reach the {r['name']}, "
                            f"Relation::{v}.def().rev() to reach {others}.")
    skipped: dict[str, list[dict]] = defaultdict(list)
    for r in entity.desc["reverse"]:
        if r["from"] == entity.label:
            continue   # told in the comment of the forward relation
        if not relations.related(r["from"], entity.label):
            skipped[r["from"]].append(r)
            continue
        kind = "has_one" if r["kind"] == "one_to_one" else "has_many"
        add(f'    #[sea_orm({kind} = "{entities[r["from"]].path}::Entity")]\n    {_variant(r["name"])},', r["name"])

    for target_label, links in relations.links[entity.label].items():
        target = entities[target_label]
        if relations.related(entity.label, target_label):
            link = links[0]
            if link.kind == "many_to_many":
                to_here, to_target = relations.through(link, entity.label)
                through = entities[link.item["through"]].path
                impls.append(_related(target, f"{through}::Relation::{_variant(to_target)}.def()",
                                      f"{through}::Relation::{_variant(to_here)}.def().rev()"))
            else:
                impls.append(_related(target, f"Relation::{_variant(link.name)}.def()"))
            continue
        if target is entity:
            for link in links:
                if link.kind == "many_to_many":
                    comments.append(f"// {link.name} links this entity to itself through "
                                    f"{entities[link.item['through']].short}: SeaORM has no Related<Entity> for "
                                    "Entity; join the through table's relations.")
            continue
        names_ = ", ".join(link.name for link in links)
        joins = [f"Relation::{_variant(link.name)}.def()" for link in links
                 if link.kind == "forward" or (link.kind == "reverse" and link.item not in skipped[target_label])]
        if len(links) > 1 and (joins or any(link.kind == "many_to_many" for link in links)):
            text = (f"// {names_} all lead to {target.short}: SeaORM allows one Related impl per pair, "
                    "so there is none")
            comments.append(text + (f"; join {', '.join(joins)}." if joins else "."))
        if skipped[target_label]:
            reverse = skipped[target_label]
            comments.append(f"// {', '.join(r['name'] for r in reverse)} lead to {target.short}, which has no "
                            f"Related impl for this entity: join its relations reversed, e.g. "
                            f"{target.path}::Relation::{_variant(reverse[0]['via'])}.def().rev().")
        elif len(links) == 1 and links[0].kind == "many_to_many":
            comments.append(f"// {names_}: the through table {entities[links[0].item['through']].short} does not "
                            f"name one relation to each side, so there is no Related impl; join its relations.")
    relation_enum = "pub enum Relation {}" if not variants else "pub enum Relation {\n" + "\n".join(variants) + "\n}"
    return relation_enum, comments, impls


# --- shared members -------------------------------------------------------------------------------


def _annotation(member: dict, label: str) -> tuple[str, bool]:
    """The Rust type of a member's return annotation, and whether it is optional."""
    returns = member["returns"]
    if returns in _SCALARS:
        return _SCALARS[returns], False
    for pattern in _OPTIONAL:
        m = pattern.fullmatch(returns)
        if m and m.group(1) in _SCALARS:
            return f"Option<{_SCALARS[m.group(1)]}>", True
    raise TargetError(f"{label}.{member['name']}: no Rust type for the annotation {returns}")


def _tree_type(t, where: str) -> str:
    if isinstance(t, dict):
        return f"Option<{_tree_type(t['optional'], where)}>"
    if t not in _SCALARS:
        raise TargetError(f"{where}: no Rust type for the result type {t}")
    return _SCALARS[t]


def sql_constant(member_name: str) -> str:
    """The name of the constant holding an `@expression` member's SQL: `PRODUCT_COUNT_SQL`."""
    return f"{member_name.upper()}_SQL"


def _expression(entity: _Entity, member: dict) -> tuple[str | None, str | None, str]:
    """The trait's declaration of an `@expression` member (native only), the constant of its SQL
    (not native; plain), and its free function (SeaORM)."""
    name = types.rust_name(f"{member['name']}_expr", entity.label)
    returns = "sea_orm::sea_query::SimpleExpr"
    where = f"{entity.label}.{member['name']}"
    if member["rust"] == "native":
        function = (f"/// {where}: written natively in the custom file.\n"
                    f"pub fn {name}() -> {returns} {{\n    <Model as {entity.trait}>::{name}()\n}}")
        return f"    {CFG_SEAORM}\n    fn {name}() -> {returns};", None, function
    const = sql_constant(member["name"])
    constant = (f"/// {where}: the SQL of the Django expression, a subquery correlated to this model's table\n"
                f"/// by its own name ({types.rust_string(entity.desc['table'])}): select it from that table, not "
                f"aliased.\n"
                f"pub const {const}: &str = {types.rust_string(member['sql'])};")
    function = (f"/// {where}: [`{const}`] as a SeaORM expression, on this entity's table.\n"
                f"pub fn {name}() -> {returns} {{\n    Expr::cust({const})\n}}")
    return None, constant, function


class Paths:
    """Where the generated API of each model is, for the members that use the database: the module
    of a model, its `<Model>Like` and `<Model>Shared`, the handles of its fields, relations and
    `@expression` members. A member that reaches a model, a relation or a member the export left
    out stops here, naming it. `label` is the model whose member is being printed."""

    def __init__(self, entities: dict, label: str | None = None, member: str | None = None):
        self.entities = entities
        self.label = label
        self.member = member

    def at(self, label: str, member: str | None = None) -> "Paths":
        return Paths(self.entities, label, member)

    @property
    def where(self) -> str:
        return f"{self.label}.{self.member}" if self.member else str(self.label)

    def entity(self, label: str) -> _Entity:
        found = self.entities.get(label)
        if found is None:
            raise TargetError(f"{self.where} reaches {label}, which is not exported")
        return found

    def path(self, label: str) -> str:
        return self.entity(label).path

    def like(self, label: str) -> str:
        entity = self.entity(label)
        return f"{entity.path}::{interface.like_trait(entity)}"

    def shared(self, label: str) -> str:
        entity = self.entity(label)
        return f"{entity.path}::{entity.trait}"

    def _field(self, label: str, name: str) -> dict:
        found = next((f for f in self.entity(label).desc["fields"] if f["name"] == name), None)
        if found is None:
            raise TargetError(f"{label}.{name} is not a field of the exported model")
        return found

    def field_handle(self, label: str, name: str) -> str:
        self._field(label, name)
        return interface.field_handle(self.entity(label), name)

    def value_type(self, label: str, name: str) -> str:
        """The Rust type a lookup on the field takes (the field's own, without `Option`)."""
        return types.entry({**self._field(label, name), "model": label}).rust

    def rel_handle(self, label: str, name: str) -> str:
        entity = self.entity(label)
        self.relation(label, name)
        return interface.rel_handle(entity, self.entities, name)

    def relation(self, label: str, name: str):
        """Stop when the export left the relation out: listed in EXCLUDE_FIELDS, or leading to a
        model that is not exported (INCLUDE, EXCLUDE)."""
        entity = self.entity(label)
        if name not in [r["name"] for r in interface.relations(entity, self.entities)]:
            listed = any(r["name"] == name for r in entity.desc.get("left_out", []))
            why = ("ORM_BRIDGE['EXCLUDE_FIELDS']" if listed
                   else "it leads to a model that is not exported: ORM_BRIDGE['INCLUDE'] or ['EXCLUDE']")
            raise TargetError(f"{self.where} follows {label}.{name}, which the export leaves out ({why})")

    def expression_handle(self, label: str, name: str) -> str:
        found = interface.expression_handle(self.entity(label), name)
        if found is None:
            raise TargetError(f"{label}.{name}: an @expression member without a typed handle")
        return found


def paths(description: dict) -> Paths:
    """The `Paths` of the crate of a description."""
    return Paths(_entities(_withheld(description)))


def _optional_annotation(returns: str) -> bool:
    return "None" in [p.strip() for p in returns.split("|")] or returns.startswith(("Optional[", "typing.Optional["))


def _member_type(t, ctx: Paths, where: str) -> str:
    """The Rust type of a result type of the tree (a member that uses the database)."""
    if isinstance(t, dict):
        if "optional" in t:
            return f"Option<{_member_type(t['optional'], ctx, where)}>"
        if "queryset" in t:
            return f"django_orm_bridge::QuerySet<'s, {ctx.path(t['queryset'])}::Model, S>"
        if "model" in t:
            return f"{ctx.path(t['model'])}::Model"
        if "list" in t:
            return f"Vec<{_member_type(t['list'], ctx, where)}>"
    return _tree_type(t, where)


_STORE = "django_orm_bridge::Store"


def _signature(name: str, returns: str, db: str) -> str:
    """The head of a member's method: without a store, with one, or a future of the result."""
    if db == "none":
        return f"fn {name}(&self) -> {returns}"
    store = f"<'s, S: {_STORE}>(&self, store: &'s S)" if "'s" in returns else f"<S: {_STORE}>(&self, store: &S)"
    if db == "queryset":
        return f"fn {name}{store} -> {returns}"
    return (f"fn {name}{store} -> impl std::future::Future<Output = Result<{returns}, django_orm_bridge::StoreError>>"
            " + django_orm_bridge::MaybeSend")


def _generated_method(label: str, member: dict, paths: Paths | None = None):
    """A generated `@shared` member's method name, how it uses the store, its return type, and its
    body (`printer.Body`)."""
    name = types.method_name(member["name"], label)
    tree = member["tree"]
    db = database(tree)
    where = f"{label}.{member['name']}"
    if db == "none":
        _, optional = _annotation(member, label)
        body = print_member(tree, paths.at(label, member["name"]) if paths else None)
        returns = _tree_type(tree["type"], where)
    else:
        if paths is None:
            raise TargetError(f"{where}: a member that uses the database is printed with the crate's paths")
        optional = _optional_annotation(member["returns"])
        ctx = paths.at(label, member["name"])
        body = print_member(tree, ctx)
        returns = _member_type(tree["type"], ctx, where)
    if optional and not (isinstance(tree["type"], dict) and "optional" in tree["type"]):
        body.expr, body.binds, returns = f"Some({body.expr})", 10, f"Option<{returns}>"
        body.wrapped = True
    return name, db, returns, body


def shared_method(label: str, member: dict, paths: Paths | None = None) -> str:
    """The default method a generated `@shared` member becomes in `<Model>Shared`."""
    name, db, returns, body = _generated_method(label, member, paths)
    head = _signature(name, returns, db)
    # the narrowing of a local by a None test is the Python's structure: Rust unwraps it there
    allow = "#[allow(clippy::unnecessary_unwrap)]\n" if body.unwraps else ""
    if db != "async":
        return f"{allow}{head} {{\n" + "".join(f"    {line}\n" for line in body.lets) + f"    {body.expr}\n}}"
    # one awaited call is the result as it is (not `Ok(call.await?)`)
    single = body.binds >= 10 and body.expr.endswith(".await?") and not getattr(body, "wrapped", False)
    result = body.expr[:-1] if single else f"Ok({body.expr})"
    return (f"{allow}{head}\nwhere\n    Self: django_orm_bridge::MaybeSync,\n{{\n    async move {{\n"
            + "".join(f"        {line}\n" for line in body.lets) + f"        {result}\n    }}\n}}")


def _indent(text: str, by: str = "    ") -> str:
    return "\n".join(by + line if line else line for line in text.split("\n"))


def _wrapper_method(label: str, member: dict, trait: str, paths: Paths) -> str:
    """The method of `Generated` that calls the generated body of a member."""
    name, db, returns, _ = _generated_method(label, member, paths)
    head = _signature(name, returns, db)
    if db == "none":
        return f"    pub {head} {{\n        <Self as {trait}>::{name}(self)\n    }}"
    where = "\n    where\n        T: django_orm_bridge::MaybeSync,\n    {" if db == "async" else " {"
    return f"    pub {head}{where}\n        <Self as {trait}>::{name}(self, store)\n    }}"


def _shared(entity: _Entity, paths: Paths) -> tuple[list[str], list[str]]:
    """The trait of the shared members, whose default methods are the generated bodies, written
    against the model's interface; the `Generated` wrapper when there are some; the SQL constants of
    the `@expression` members. And the members' functions, which name SeaORM."""
    methods, generated, natives, constants, expressions = [], [], [], [], []
    for member in entity.desc["members"]:
        if member["kind"] == "expression":
            declared, constant, function = _expression(entity, member)
            if declared:
                methods.append(declared)
                name = types.rust_name(f"{member['name']}_expr", entity.label)
                natives.append(f"    {CFG_SEAORM}\n    fn {name}() -> sea_orm::sea_query::SimpleExpr {{\n"
                               f"        T::{name}()\n    }}")
            constants += [constant] if constant else []
            expressions.append(function)
            continue
        name = types.method_name(member["name"], entity.label)
        if member["rust"] == "native":
            declared, _ = _annotation(member, entity.label)
            methods.append(f"    fn {name}(&self) -> {declared};")
            natives.append(f"    fn {name}(&self) -> {declared} {{\n        self.0.{name}()\n    }}")
            continue
        methods.append(_indent(shared_method(entity.label, member, paths)))
        generated.append(_wrapper_method(entity.label, member, entity.trait, paths))
    like = interface.like_trait(entity)
    doc = (f"/// The shared members of {entity.label}: generated from the Python source as default methods written\n"
           f"/// against [`{like}`], or written natively. `impl {entity.trait} for <type> {{}}` gives them to an\n"
           "/// implementation of the interface, which may override any of them (`Model`'s is in the custom file).\n")
    head = f"pub trait {entity.trait}: {like}"
    trait = doc + (f"{head} {{}}" if not methods else f"{head} {{\n" + "\n\n".join(methods) + "\n}")
    if not generated:
        return [trait, *constants], expressions
    shared_impl = f"impl<T: {entity.trait}> {entity.trait} for Generated<'_, T>"
    return [
        trait,
        f"/// The generated bodies of the shared members on an implementation of [`{like}`] (`Model` when\n"
        "/// not named), whatever that implementation overrides: `Generated(self).tier()`. Native members are\n"
        "/// passed to the wrapped value: do not call a native member from itself through `Generated`.\n"
        "pub struct Generated<'a, T = Model>(pub &'a T);",
        "impl<T> std::ops::Deref for Generated<'_, T> {\n    type Target = T;\n\n"
        "    fn deref(&self) -> &T {\n        self.0\n    }\n}",
        interface.generated_delegation(entity),
        (f"{shared_impl} {{}}" if not natives else f"{shared_impl} {{\n" + "\n\n".join(natives) + "\n}"),
        f"impl<T: {entity.trait}> Generated<'_, T> {{\n" + "\n\n".join(generated) + "\n}",
        *constants,
    ], expressions


# --- the crate ------------------------------------------------------------------------------------


def _generated_model(entity: _Entity, relations: _Relations, pointing: list, custom: str) -> str:
    relation_enum, comments, impls = _relations(entity, relations)
    shared, expressions = _shared(entity, Paths(relations.entities))
    plain = [*interface.interface(entity, relations.entities), *shared,
             interface.bridge_model(entity, relations.entities), interface.handles(entity, relations.entities),
             interface.manager(entity), *interface.write_structs(entity)]
    members = interface.expression_handles(entity)
    if members:
        plain.append(members)
    secret = interface.has_secrets(entity)
    if secret:
        plain.insert(0, interface.debug_impl(entity, "Model"))
    return _render("generated_model.rs", {
        "header": HEADER_GENERATED,
        # a model with a secret field prints `<secret>` in its place: its Debug is written out
        "derive": f"#[derive(Clone, {'' if secret else 'Debug, '}PartialEq, serde::Serialize, serde::Deserialize)]",
        "label": entity.label,
        "table": types.rust_string(entity.desc["table"]),
        "columns": "\n".join(_column(entity, f) for f in entity.desc["fields"]),
        "plain": plain,
        "comments": comments,
        "relation_enum": relation_enum,
        "seaorm": [seaorm_only(item) for item in impls + expressions + writes.items(entity, pointing)
                   + [interface.seaorm_model(entity, _pk_type(entity))]],
        "custom": custom,
        # the Rust fields keep the Django names, which the shared members' code uses; the lint
        # fires on the derive's copies of the field too, so only the module can silence it
        "allow": "#![allow(non_snake_case)]" if any(_not_snake(f["name"]) for f in entity.desc["fields"]) else "",
    })


def _pk_type(entity: _Entity) -> str:
    pk = next(f for f in entity.desc["fields"] if f["name"] == entity.desc["pk"])
    return types.entry({**pk, "model": entity.label}).rust


def _mod(modules) -> str:
    return _render("app_mod.rs", {"header": HEADER_GENERATED, "modules": modules})


def _lib(apps: dict[str, list[_Entity]]) -> str:
    metas = [f"    <{e.path}::Model as django_orm_bridge::BridgeModel>::META,\n" for models in apps.values() for e in models]
    registry = ("/// The metadata of every model, for code that handles them by label (a `MemoryStore`).\n"
                "pub fn registry() -> &'static [django_orm_bridge::ModelMeta] {\n    REGISTRY\n}\n\n"
                "static REGISTRY: &[django_orm_bridge::ModelMeta] = &[\n" + "".join(metas) + "];")
    blocks = [registry]
    for app, models in apps.items():
        inner = "".join(f"    pub mod {e.module} {{\n        pub use {e.path}::*;\n    }}\n" for e in models)
        blocks.append(f"pub mod {app} {{\n{inner}}}")
    return _render("lib.rs", {"header": HEADER_GENERATED, "apps": blocks})


def description_hash(description: dict) -> str:
    """The data API's schema hash: a sha256 of the description the crate is generated from, in its
    canonical JSON form (models, fields, relations, members with their trees and SQL, secret
    markings, ordering, the migrations; its format number included), and of the support crate's
    minor version the code is generated for. Two crates whose generated code means anything
    different have different hashes, so their front and service refuse each other."""
    text = dumps(description) + f"support crate {SUPPORT_MINOR}\n"
    return hashlib.sha256(text.encode()).hexdigest()


def _remote(apps: dict[str, list[_Entity]], schema: str) -> str:
    """`src/remote.rs`: the dispatcher of the data API, by label (the feature `remote`)."""
    models = [e for models in apps.values() for e in models]
    metas = "".join(f"    &<{e.path}::Model as django_orm_bridge::BridgeModel>::META,\n" for e in models)
    arms = "".join(f"            {types.rust_string(e.label)} => Ok(visitor.visit::<{e.path}::Model>()),\n"
                   for e in models)
    return _render("remote.rs", {"header": HEADER_GENERATED, "metas": metas, "arms": arms,
                                 "schema": types.rust_string(schema)})


def _schema_version(schema: dict) -> str:
    migrations = "".join(
        f"        ({types.rust_string(app)}, &[{', '.join(types.rust_string(n) for n in names)}]),\n"
        for app, names in sorted(schema["migrations"].items())
    )
    replaced = "".join(
        f"        ({types.rust_string(app)}, {types.rust_string(squash)}, "
        f"&[{', '.join(types.rust_string(n) for n in names)}]),\n"
        for app, squashes in sorted(schema["replaced"].items())
        for squash, names in sorted(squashes.items())
    )
    return _render("schema_version.rs", {
        "header": HEADER_GENERATED, "hash": types.rust_string(schema["hash"]),
        "migrations": migrations, "replaced": replaced,
    })


class _Paths(dict):
    """Files by path, rewritten or created once, of one crate: a path given twice (in either) stops,
    as one file would silently replace the other."""

    def __init__(self, files: "_Files"):
        super().__init__()
        self.files = files

    def __setitem__(self, path, text):
        if path in self.files.always or path in self.files.once:
            raise TargetError(f"two files of the crate would be written to {path}")
        super().__setitem__(path, text)


class _Files:
    def __init__(self):
        self.always, self.once = _Paths(self), _Paths(self)


def _bridge_crate(bridge_crate: str) -> tuple[str, list[str]]:
    """The support crate's dependency as given, once it reads as one TOML value: an inline table or a
    version string. It is written as it is: the crate's own `seaorm` feature turns on the support
    crate's. Also the warnings about it: a value that enables `seaorm` itself."""
    value = bridge_crate.strip()
    parsed = None
    if "\n" not in bridge_crate and "\r" not in bridge_crate:
        try:
            parsed = tomllib.loads(f"django_orm_bridge = {value}")
        except tomllib.TOMLDecodeError:
            pass
    table = parsed and parsed.get("django_orm_bridge")
    if parsed is None or list(parsed) != ["django_orm_bridge"] or not isinstance(table, (dict, str)) \
            or (isinstance(table, dict) and not isinstance(table.get("features", []), list)):
        raise TargetError(f"--bridge-crate must be one line holding a TOML inline table or a version string, "
                          f"e.g. '{{ path = \"../rust\" }}'; got {bridge_crate!r}")
    warnings = []
    if isinstance(table, dict) and "seaorm" in table.get("features", []):
        warnings.append("--bridge-crate enables the support crate's feature seaorm: the crate's default build "
                        "is then not database-free (its own feature seaorm turns it on when needed)")
    return value, warnings


def _check_format(description: dict):
    found = description.get("format")
    if found != FORMAT:
        raise TargetError(f"the description has format {found}, written by another version of django_orm_bridge "
                          f"(this one reads format {FORMAT}: many-to-many entries name their through model's "
                          "relations since 0.3); run `manage.py orm_bridge export` again with this version")


def _withheld(description: dict) -> dict:
    """The description with every secret field as Rust holds it (`types.withheld`)."""
    models = []
    for desc in description["models"]:
        label = f"{desc['app']}.{desc['name']}"
        fields = [{k: v for k, v in types.withheld({**f, "model": label}).items() if k != "model"}
                  for f in desc["fields"]]
        models.append({**desc, "fields": fields})
    return {**description, "models": models}


def render(description: dict, crate_name: str, bridge_crate: str) -> Rendered:
    _check_format(description)
    schema = description_hash(description)
    description = _withheld(description)
    entities = _entities(description)
    relations = _Relations(entities)
    pointing = writes.referrers(entities)
    apps: dict[str, list[_Entity]] = defaultdict(list)
    for entity in entities.values():
        apps[entity.app].append(entity)
    apps = {app: sorted(models, key=lambda e: e.module) for app, models in sorted(apps.items())}

    bridge, warnings = _bridge_crate(bridge_crate)
    _legacy_used.clear()
    rendered = _Files()
    # `FieldMeta::auto_now` and `auto_now_add` are the support crate's since 0.5.1
    support = None
    if any(f.get("auto_now") or f.get("auto_now_add") for m in description["models"] for f in m["fields"]):
        support = ("0.5.1", "a model has an auto_now or auto_now_add field")
    rendered.once["Cargo.toml"] = _render("Cargo.toml", {
        "header": "#" + HEADER_ONCE.removeprefix("//"),
        "name": json.dumps(crate_name),
        "rust_version": json.dumps(RUST_VERSION),
        "bridge_crate": bridge,
        "sea_orm_version": json.dumps(SEA_ORM_VERSION),
        "sea_orm_features": json.dumps(SEA_ORM_FEATURES, separators=(", ", ": ")),
    })
    rendered.once["AGENTS.md"] = _render("AGENTS.md", {
        "header": f"<!-- {HEADER_ONCE.removeprefix('// ')} -->", "crate": json.dumps(crate_name),
        # the crate as Rust names it in a path
        "crate_path": crate_name.replace("-", "_"),
    })
    rendered.always["src/lib.rs"] = _lib(apps)
    rendered.always["src/schema_version.rs"] = _schema_version(description["schema"])
    rendered.always["src/remote.rs"] = _remote(apps, schema)
    rendered.always[f"{GENERATED_DIR}/mod.rs"] = _mod(apps)
    rendered.once[f"{CUSTOM_DIR}/mod.rs"] = _render("custom_mod.rs", {"header": HEADER_ONCE})
    for app, models in apps.items():
        directory = _file_name(app)
        modules = [e.module for e in models]
        rendered.always[f"{GENERATED_DIR}/{directory}/mod.rs"] = _mod(modules)
        for entity in models:
            file = f"{directory}/{_file_name(entity.module)}.rs"
            # the generated file pulls in its custom file: a path from src/generated/<app>/
            custom = f"../../{CUSTOM_DIR.removeprefix('src/')}/{file}"
            rendered.always[f"{GENERATED_DIR}/{file}"] = _generated_model(entity, relations, pointing[entity.label], custom)
            rendered.once[f"{CUSTOM_DIR}/{file}"] = _render("custom_model.rs", {
                "header": HEADER_ONCE, "model": entity.label, "trait": entity.trait,
            })
    crate = crate_name.replace("-", "_")   # the name Rust code uses for the package
    comments, inserts, deletes = smoke.blocks(entities)
    rendered.always[f"{TESTS_DIR}/smoke.rs"] = _render("smoke.rs", {
        "header": HEADER_GENERATED, "crate": crate, "comments": comments, "inserts": inserts, "deletes": deletes,
    })
    rendered.always[f"{TESTS_DIR}/parity.rs"] = _render("parity.rs", {
        "header": HEADER_GENERATED, "crate": crate, **parity.blocks(entities),
    })
    rendered.always[f"{TESTS_DIR}/serde.rs"] = _render("serde.rs", {
        "header": HEADER_GENERATED, "crate": crate, "arms": serde.arms(entities),
    })
    warnings += [f"the template {legacy} overrides the target's own; move it to orm_bridge/rust/ "
                 "(the folder orm_bridge/seaorm/ is read until 0.4)" for legacy in dict.fromkeys(_legacy_used)]
    return Rendered(always=dict(rendered.always), once=dict(rendered.once), warnings=warnings, support=support)
