"""The shared interface: what a member of a `SharedModel` may call on the ORM, as data.

This is the only place the list exists in Python. `SharedModel.shared` (`models.py`) allows these
calls and nothing else, `manage.py orm_bridge interface` prints them, `docs/shared-model.md`
carries their table, and the translator of `@shared` members looks them up here. Not to be
confused with `targets/rust/interface.py`, which writes the generated Rust trait `<Model>Like`
of each model.

Each entry names its counterpart in the Rust support crate (`rust`, as `Type::name`: a method of
the type or trait, or a variant of the enum), which a test checks against the crate's source so
the two cannot drift; `None` when the counterpart is generated per model (a `@shared` member is a
method of the model's `<Model>Shared`).

The tables are keyed by the Python name a translator meets: a method of a queryset
(`QUERYSET_LAZY`, `QUERYSET_EVALUATING`, `WRITES`), a method or member of an instance (`INSTANCE`),
a lookup (`LOOKUPS`, with `Q`'s `&`, `|` and `~`), a kind of relation (`RELATIONS`), a geographic
lookup or ordering (`GEOGRAPHIC`). `REFUSED` gives the reason a known name is refused.
"""

from dataclasses import asdict, dataclass

# The kinds of entry, in the order the table shows them.
KINDS = ("lazy", "evaluating", "write", "instance", "lookup", "relation", "geographic")
KIND_TITLES = {
    "lazy": "Queryset, lazy",
    "evaluating": "Queryset, evaluating",
    "write": "Queryset writes",
    "instance": "Instance",
    "lookup": "Lookups",
    "relation": "Relations",
    "geographic": "Geographic",
}


@dataclass(frozen=True)
class Entry:
    """One call of the shared interface."""
    name: str            # the Python name the table is keyed by
    kind: str            # one of KINDS
    python: str          # how Django code writes it
    rust: str | None     # the support crate's counterpart, `Type::name`; None when generated per model
    note: str = ""
    translated: bool = True   # whether the translator of `@shared` members carries it (0.4: not the writes)


def _table(kind: str, rows, translated: bool = True) -> dict[str, Entry]:
    return {name: Entry(name, kind, python, rust, note, translated) for name, python, rust, note in rows}


# What the translator of 0.4 does not carry yet: inside a `@shared` member it refuses these with
# "<entry> is in the shared interface but not yet translated inside shared members".
NOT_YET = "not yet translated inside shared members"


QUERYSET_LAZY = _table("lazy", [
    ("all", "qs.all()", "QuerySet::all", ""),
    ("filter", "qs.filter(...)", "QuerySet::filter", "the lookups below, at most one relation deep"),
    ("exclude", "qs.exclude(...)", "QuerySet::exclude", "as filter"),
    ("order_by", "qs.order_by(...)", "QuerySet::order_by",
     "own fields, @expression members, Distance(field, point); no relation path, no '?'"),
    ("reverse", "qs.reverse()", "QuerySet::reverse", ""),
    ("distinct", "qs.distinct()", "QuerySet::distinct", "without fields"),
    ("__getitem__", "qs[a:b]", "QuerySet::slice", "a slice without a step; not an index"),
    ("none", "qs.none()", "QuerySet::none", ""),
])

QUERYSET_EVALUATING = _table("evaluating", [
    ("get", "qs.get(...)", "QuerySet::get", ""),
    ("first", "qs.first()", "QuerySet::first", ""),
    ("last", "qs.last()", "QuerySet::last", ""),
    ("count", "qs.count()", "QuerySet::count", ""),
    ("exists", "qs.exists()", "QuerySet::exists", ""),
    ("__iter__", "list(qs)", "QuerySet::to_vec", "the rows; a for loop over a queryset is not translated"),
    ("values_list", "qs.values_list(field, flat=True)", "QuerySet::values_list", "one own field, flat=True"),
])

WRITES = _table("write", [
    ("create", "Model.shared.create(**fields)", "QuerySet::create", "values, not expressions"),
    ("update", "qs.update(**fields)", "QuerySet::update", "own fields; values, not F expressions"),
    ("delete", "qs.delete()", "QuerySet::delete", ""),
], translated=False)

INSTANCE = _table("instance", [
    ("save", "instance.save()", "Store::save", "generated as `model.save(&store)`"),
    ("delete", "instance.delete()", "Store::delete", "generated as `model.delete(&store)`"),
    ("refresh_from_db", "instance.refresh_from_db()", "Store::get", "generated as `model.refresh_from_db(&store)`"),
], translated=False) | _table("instance", [
    ("@shared", "self.<member>, other.<member>", None,
     "another @shared member of a shared model, as a value: a method of `<Model>Shared`"),
    ("@expression", "self.<member>; filter(<member>__gt=v), order_by('<member>')", "Cond::Member",
     "an @expression member of a shared model, as a value, in a filter and in an ordering"),
])

LOOKUPS = _table("lookup", [
    ("exact", "f=v, f__exact=v", "Op::Exact", "the default lookup"),
    ("iexact", "f__iexact=v", "Op::Iexact", "text"),
    ("contains", "f__contains=v", "Op::Contains", "text"),
    ("icontains", "f__icontains=v", "Op::Icontains", "text"),
    ("startswith", "f__startswith=v", "Op::Startswith", "text"),
    ("istartswith", "f__istartswith=v", "Op::Istartswith", "text"),
    ("endswith", "f__endswith=v", "Op::Endswith", "text"),
    ("iendswith", "f__iendswith=v", "Op::Iendswith", "text"),
    ("gt", "f__gt=v", "Op::Gt", ""),
    ("gte", "f__gte=v", "Op::Gte", ""),
    ("lt", "f__lt=v", "Op::Lt", ""),
    ("lte", "f__lte=v", "Op::Lte", ""),
    ("in", "f__in=[...]", "Op::In", "None in the list as the Django that runs the export treats it (docs/queries.md)"),
    ("isnull", "f__isnull=True", "Op::Isnull", ""),
    ("range", "f__range=(a, b)", "Op::Range", ""),
    ("&", "Q(...) & Q(...)", "Cond::And", ""),
    ("|", "Q(...) | Q(...)", "Cond::Or", ""),
    ("~", "~Q(...)", "Cond::Not", ""),
])

RELATIONS = _table("relation", [
    ("forward", "self.<foreign key>", "RelationKind::ForeignKey", "the related row"),
    ("one_to_one", "self.<one-to-one field>", "RelationKind::OneToOne", "the related row"),
    ("reverse", "self.<related name>.<queryset method>", "RelationKind::Reverse", "a queryset"),
    ("reverse_one_to_one", "self.<related name>", "RelationKind::ReverseOneToOne", "the related row"),
    ("many_to_many", "self.<many-to-many field>.<queryset method>", "RelationKind::ManyToMany", "a queryset"),
    ("across", "filter(<relation>__<field>__<lookup>=v)", "Cond::Via", "one relation deep"),
])

GEOGRAPHIC = _table("geographic", [
    ("dwithin", "f__dwithin=(point, D(m=...))", "Op::Dwithin",
     "a geography field (Django refuses a distance in metres on a geometry field)"),
    ("distance_lte", "f__distance_lte=(point, D(m=...))", "Op::DistanceLte", ""),
    ("Distance", "order_by(Distance('f', point))", "Order::Distance", "ordering by the distance to a point"),
], translated=False)

_EXPRESSION = "use @expression"
_RELATED = "a store reads related rows when they are asked for; follow the relation"
_SQL = "raw SQL is not shared"
_TRANSACTION = "transactions are not in the shared interface"

# Names refused with a reason: what to do instead.
REFUSED = {
    "annotate": _EXPRESSION,
    "aggregate": _EXPRESSION,
    "alias": _EXPRESSION,
    "F": "F expressions are not shared; give the value",
    "select_related": _RELATED,
    "prefetch_related": _RELATED,
    "raw": _SQL,
    "extra": _SQL,
    "RawSQL": _SQL,
    "atomic": _TRANSACTION,
    "select_for_update": _TRANSACTION,
    "signals": "signals are not sent by the stores",
    "values": "use values_list(field, flat=True)",
    "only": "rows are read whole",
    "defer": "rows are read whole",
    "in_bulk": "use filter(pk__in=...)",
    "iterator": "iterate the queryset",
    "earliest": "use order_by(...).first()",
    "latest": "use order_by(...).last()",
    "get_or_create": "use get() and create()",
    "update_or_create": "use get() and save(), or create()",
    "bulk_create": "use create() for each row",
    "bulk_update": "use save() or update()",
    "union": "combined querysets are not shared; use Q objects",
    "intersection": "combined querysets are not shared; use Q objects",
    "difference": "combined querysets are not shared; use Q objects",
    "dates": "use values_list(field, flat=True)",
    "datetimes": "use values_list(field, flat=True)",
    "using": "the store decides the database",
    "add": "related managers are read through a queryset; create or save the row instead",
    "remove": "related managers are read through a queryset; delete or save the row instead",
    "set": "related managers are read through a queryset; create, save or delete the rows instead",
    "clear": "related managers are read through a queryset; delete or save the rows instead",
}

TABLES = {"lazy": QUERYSET_LAZY, "evaluating": QUERYSET_EVALUATING, "write": WRITES, "instance": INSTANCE,
          "lookup": LOOKUPS, "relation": RELATIONS, "geographic": GEOGRAPHIC}

# The methods a queryset of the interface has, by name.
QUERYSET = {**QUERYSET_LAZY, **QUERYSET_EVALUATING, **WRITES}


def entries() -> list[Entry]:
    """Every entry, in the table's order."""
    return [entry for kind in KINDS for entry in TABLES[kind].values()]


def queryset_method(name: str) -> Entry | None:
    """The entry of a queryset (or manager) method; None when it is not in the interface."""
    return QUERYSET.get(name)


def instance_method(name: str) -> Entry | None:
    """The entry of an instance method (`save`, `delete`, `refresh_from_db`); None when it is not
    in the interface."""
    entry = INSTANCE.get(name)
    return entry if entry is not None and not name.startswith("@") else None


def lookup(name: str) -> Entry | None:
    """The entry of a lookup name (`icontains`, `dwithin`); None when it is not in the interface."""
    entry = LOOKUPS.get(name) or GEOGRAPHIC.get(name)
    return entry if entry is not None and name.isidentifier() and name != "Distance" else None


def reason(name: str) -> str:
    """Why `name` is refused, or "" when there is no particular reason."""
    return REFUSED.get(name, "")


def message(owner: str | None, name: str, package: bool = True) -> str:
    """The refusal of `owner.name`: `QuerySet.annotate is not in the shared interface
    (django_orm_bridge): use @expression` (without the package's name for the translator, whose
    refusals name the file and line; without an owner for a name such as `F`)."""
    why = reason(name)
    where = f"{owner}.{name}" if owner else name
    return (f"{where} is not in the shared interface" + (" (django_orm_bridge)" if package else "")
            + (f": {why}" if why else ""))


# --- the table, for the command and the docs ------------------------------------------------------


def as_json() -> dict:
    """The interface as JSON: the entries by kind, and the refused names with their reasons."""
    return {"entries": {kind: [asdict(e) for e in TABLES[kind].values()] for kind in KINDS},
            "refused": dict(sorted(REFUSED.items()))}


def _cell(text: str) -> str:
    return text.replace("|", "\\|")


def markdown() -> str:
    """The table of the interface as Markdown, as docs/shared-model.md carries it."""
    lines = ["| Kind | Django | Rust (support crate) | Note |", "| --- | --- | --- | --- |"]
    for entry in entries():
        rust = f"`{entry.rust}`" if entry.rust else "generated"
        note = "; ".join(n for n in (entry.note, "" if entry.translated else NOT_YET) if n)
        lines.append(f"| {KIND_TITLES[entry.kind]} | `{_cell(entry.python)}` | {rust} | {_cell(note)} |")
    lines += ["", "| Refused | Instead |", "| --- | --- |"]
    lines += [f"| `{name}` | {_cell(why)} |" for name, why in sorted(REFUSED.items())]
    return "\n".join(lines) + "\n"
