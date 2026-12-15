"""Describe every installed Django model as one JSON-able dict: the only input of the generators."""

import datetime
import decimal
import hashlib
import json
import types
import typing
import uuid

from django.apps import apps
from django.conf import settings
from django.db import connections, models
from django.db.models import OuterRef, Subquery
from django.db.migrations.loader import MigrationLoader
from django.db.models.fields import NOT_PROVIDED

from .decorators import members_of
from .fields import class_path
from .models import is_shared_model
from .translate import database, declared_plain, TranslationError, returns_of, translate

# The version of the description's shape; a generator refuses a description of another one.
# 2 (0.3): many-to-many entries name their through model's relations (`through_fields`).
FORMAT = 2


class ExportError(Exception):
    pass


def require_postgresql(using: str = "default") -> None:
    """Refuse a connection that is not PostgreSQL: the expressions are compiled for it, the column
    types are read from it, and the generated code runs on it."""
    vendor = connections[using].vendor
    if vendor != "postgresql":
        raise ExportError(f"django_orm_bridge needs a PostgreSQL database (the connection {using!r} is {vendor})")


def describe(using: str = "default") -> dict:
    require_postgresql(using)
    connection = connections[using]
    exported = _exported_models()
    labels = {m._meta.label for m in exported}
    # checked even when no exported model has one
    _samples()
    model_entries("SMOKE_SKIP")
    try:
        declared_plain()
    except ValueError as error:
        raise ExportError(str(error)) from error
    both = {_column_of(_model_named(label), name) for label, name in field_entries("SECRET_FIELDS")} & \
        {_column_of(_model_named(label), name) for label, name in field_entries("NOT_SECRET_FIELDS")}
    for label, name in sorted(both):
        raise ExportError(f"{_model_named(label)._meta.label}.{name} is in both ORM_BRIDGE['SECRET_FIELDS'] and "
                          "ORM_BRIDGE['NOT_SECRET_FIELDS']")
    secrets = secret_columns()
    excluded_fields()
    loader = MigrationLoader(None)
    migrated = loader.project_state().apps
    return {
        "format": FORMAT,
        "schema": _schema(loader, [m._meta.app_label for m in exported]),
        "models": [_model(m, connection, labels, migrated, secrets) for m in exported],
    }


def dumps(description: dict) -> str:
    return json.dumps(description, sort_keys=True, indent=2, ensure_ascii=False) + "\n"


def _matches(model, entries) -> bool:
    meta = model._meta
    return meta.app_label.lower() in entries or meta.label_lower in entries


def _entries(config, key) -> set:
    known = {m._meta.app_label.lower() for m in apps.get_models(include_auto_created=True)}
    known |= {m._meta.label_lower for m in apps.get_models(include_auto_created=True)}
    known |= {c.label.lower() for c in apps.get_app_configs()}
    entries = set()
    for entry in config.get(key, []):
        if entry.lower() not in known:
            raise ExportError(f"ORM_BRIDGE['{key}'] names '{entry}', which is not an installed app or model")
        entries.add(entry.lower())
    return entries


# The keys of the `ORM_BRIDGE` setting; another one stops, so a misspelt key is not ignored.
SETTING_KEYS = ("INCLUDE", "EXCLUDE", "EXCLUDE_FIELDS", "SECRET_FIELDS", "NOT_SECRET_FIELDS", "TYPES", "SAMPLES",
                "SMOKE_SKIP", "PLAIN_MANAGERS")


def config() -> dict:
    """The `ORM_BRIDGE` setting, its keys checked."""
    found = getattr(settings, "ORM_BRIDGE", {})
    for key in found:
        if key not in SETTING_KEYS:
            raise ExportError(f"ORM_BRIDGE has the key {key!r}, which is not one of: {', '.join(SETTING_KEYS)}")
    return found


def _model_named(label: str):
    """The model of a label, in any case (`SHOP.product`); None when there is none."""
    app, _, name = label.partition(".")
    config_ = next((c for c in apps.get_app_configs() if c.label.lower() == app.lower()), None)
    try:
        return config_.get_model(name) if config_ is not None and name else None
    except LookupError:
        return None


def _relation_named(model, name: str):
    """The relation `name` of `model`: a forward key, a many-to-many field or a reverse relation by
    its accessor name; None when there is none."""
    meta = model._meta
    rel = next((r for r in meta.related_objects if r.get_accessor_name() == name), None)
    if rel is not None:
        return rel
    field = next((f for f in meta.get_fields() if getattr(f, "name", None) == name and f.is_relation
                  and not f.auto_created), None)
    return field if field is not None and (field.many_to_many or field.remote_field) else None


def field_entries(key: str, relations: bool = False) -> dict[tuple[str, str], str]:
    """The `<app>.<Model>.<field>` entries of a setting by (model label in lower case, field name):
    a concrete field, or with `relations` a relation (forward, many-to-many or reverse accessor);
    an entry that names none stops."""
    found = {}
    for entry in config().get(key, []):
        parts = entry.split(".") if isinstance(entry, str) else []
        if len(parts) != 3:
            raise ExportError(f"ORM_BRIDGE['{key}'] names '{entry}', which is not <app>.<Model>.<field>")
        model = _model_named(f"{parts[0]}.{parts[1]}")
        what = "relation" if relations else "field"
        if model is not None and relations:
            known = _relation_named(model, parts[2]) is not None
        else:
            known = model is not None and any(f.name == parts[2] for f in model._meta.concrete_fields)
        if not known:
            raise ExportError(f"ORM_BRIDGE['{key}'] names '{entry}', which is not a {what} of an installed model")
        found[(model._meta.label_lower, parts[2])] = entry
    return found


def model_entries(key: str) -> set[str]:
    """The `<app>.<Model>` entries of a setting, as model labels in lower case."""
    found = set()
    for entry in config().get(key, []):
        model = _model_named(entry) if isinstance(entry, str) and entry.count(".") == 1 else None
        if model is None:
            raise ExportError(f"ORM_BRIDGE['{key}'] names '{entry}', which is not an installed model")
        found.add(model._meta.label_lower)
    return found


def _samples() -> dict[tuple[str, str], object]:
    """`ORM_BRIDGE['SAMPLES']` by (model label in lower case, field name). A relation has none:
    its value in the smoke test is the row the test makes."""
    given = config().get("SAMPLES", {})
    if not isinstance(given, dict):
        raise ExportError(f"ORM_BRIDGE['SAMPLES'] must be a dict of '<app>.<Model>.<field>': value, not "
                          f"{type(given).__name__}")
    found = {key: given[entry] for key, entry in field_entries("SAMPLES").items()}
    for (label, name), _ in found.items():
        field = apps.get_model(label)._meta.get_field(name)
        if field.is_relation:
            entry = next(e for (lab, n), e in field_entries("SAMPLES").items() if (lab, n) == (label, name))
            raise ExportError(f"ORM_BRIDGE['SAMPLES'] names '{entry}', a relation: its value in the smoke test is "
                              "the row the test makes")
    return found


SECRET_ATTRIBUTE = "ORM_BRIDGE_SECRET_FIELDS"


def _column_of(model, name: str):
    """The model that owns the column of `model`'s concrete field `name` (the concrete model a
    proxy stands for, the multi-table parent that declared it, the child an abstract base's field
    was copied into) and the field's name; None when `model` has no such concrete field."""
    field = next((f for f in model._meta.concrete_fields if f.name == name), None)
    if field is None:
        return None
    return field.model._meta.concrete_model._meta.label_lower, field.name


def secret_columns() -> set[tuple[str, str]]:
    """Every secret column, as (owning model's label in lower case, field name): each installed
    model's `ORM_BRIDGE_SECRET_FIELDS` (by default `password` on a model of `AbstractBaseUser`),
    plus `ORM_BRIDGE['SECRET_FIELDS']`, minus `ORM_BRIDGE['NOT_SECRET_FIELDS']`, each resolved to
    the model whose table holds the column. A marking that resolves to no column stops."""
    from django.contrib.auth.base_user import AbstractBaseUser

    found = set()
    for model in apps.get_models(include_auto_created=True):
        # the markings of the model and of every class it inherits from: a child's own list adds
        # to its bases', it does not replace them
        own = []
        for klass in model.__mro__:
            listed = vars(klass).get(SECRET_ATTRIBUTE)
            if listed is None:
                continue
            if isinstance(listed, (str, bytes)) or not isinstance(listed, (list, tuple, set, frozenset)):
                raise ExportError(f"{model._meta.label}.{SECRET_ATTRIBUTE} must be a list of field names, not "
                                  f"{type(listed).__name__}")
            own += [name for name in listed if name not in own]
        # the attribute adds to the default: un-marking is ORM_BRIDGE['NOT_SECRET_FIELDS'] only
        default = {"password"} if issubclass(model, AbstractBaseUser) else set()
        for name in sorted(default | set(own)):
            column = _column_of(model, name)
            if column is None:
                if name not in own:
                    continue   # a user model without a password column: nothing to mark
                raise ExportError(f"{model._meta.label}.{SECRET_ATTRIBUTE} names '{name}', which is not a field of "
                                  "the model")
            found.add(column)

    def resolved(key):
        return {_column_of(_model_named(label), name) for label, name in field_entries(key)}

    return (found | resolved("SECRET_FIELDS")) - resolved("NOT_SECRET_FIELDS")


def secret_fields(model) -> set[str]:
    """The names of the model's secret fields (of its own table)."""
    label = model._meta.concrete_model._meta.label_lower
    return {name for owner, name in secret_columns() if owner == label}


def _exported_models() -> list:
    config_ = config()
    include = _entries(config_, "INCLUDE")
    exclude = _entries(config_, "EXCLUDE")
    found = [
        m
        for m in apps.get_models(include_auto_created=True)
        if not m._meta.proxy and (not include or _matches(m, include)) and not _matches(m, exclude)
    ]
    # an automatic through table goes with its many-to-many: when that is left out
    # (EXCLUDE_FIELDS) or one of its two models is not exported, so is the table
    labels = {m._meta.label_lower for m in found}
    excluded = excluded_fields() if config().get("EXCLUDE_FIELDS") else set()

    def through_kept(m) -> bool:
        owner = m._meta.auto_created
        if not owner:
            return True
        field = next((f for f in owner._meta.local_many_to_many if f.remote_field.through is m), None)
        if field is None:
            return True
        target = field.remote_field.model._meta.concrete_model._meta.label_lower
        here = owner._meta.concrete_model._meta.label_lower
        return here in labels and target in labels and (here, field.name) not in excluded

    return sorted((m for m in found if through_kept(m)), key=lambda m: (m._meta.app_label, m._meta.model_name))


def _schema(loader, app_labels) -> dict:
    graph = loader.graph
    migrations, replaced = {}, {}
    for app in sorted(set(app_labels)):
        names = []
        for leaf in graph.leaf_nodes(app):
            names += [n for a, n in graph.forwards_plan(leaf) if a == app and n not in names]
        if names:
            migrations[app] = names
        # the loader keeps a squash and drops what it replaces (nothing counts as applied);
        # Django records both, so the generated crate must know which names a squash stands for,
        # and, for a squash that replaces a squash, what the inner one stands for too
        squashes = [(app, name) for name in names if (app, name) in loader.replacements]
        while squashes:
            squash_app, squash = squashes.pop(0)
            migration = loader.replacements[(squash_app, squash)]
            replaced.setdefault(squash_app, {})[squash] = [
                name if a == squash_app else f"{a}.{name}" for a, name in migration.replaces
            ]
            squashes += [key for key in migration.replaces if key in loader.replacements]
    lines = "".join(f"{app}.{name}\n" for app, names in migrations.items() for name in names)
    return {"hash": hashlib.sha256(lines.encode()).hexdigest(), "migrations": migrations, "replaced": replaced}


def _column_class(field) -> str | None:
    """For a relation, the class of the column it points to (followed through relations)."""
    if not field.is_relation:
        return None
    target = field.target_field
    while target.is_relation:
        target = target.target_field
    return class_path(type(target))


def _geometry_default(field, value) -> dict:
    """A GEOS constant: a 2D point as its coordinates and SRID (Django saves a point without an
    SRID in the field's); any other geometry as opaque, by its EWKT."""
    from django.contrib.gis.geos import Point

    if isinstance(value, Point) and not value.hasz:
        srid = value.srid if value.srid is not None else getattr(field, "srid", None)
        return {"kind": "constant", "type": "point", "value": {"x": value.x, "y": value.y, "srid": srid}}
    return {"kind": "opaque", "repr": f"GEOSGeometry({value.ewkt!r})"}


def _typed(field, value) -> dict | None:
    """A constant JSON has no value for, as text with its type; None for an unknown one."""
    if isinstance(value, decimal.Decimal):
        return {"kind": "constant", "type": "decimal", "value": str(value)}
    if isinstance(value, uuid.UUID):
        return {"kind": "constant", "type": "uuid", "value": str(value)}
    for kind in (datetime.datetime, datetime.date, datetime.time):   # a datetime is a date too
        if isinstance(value, kind):
            return {"kind": "constant", "type": kind.__name__, "value": value.isoformat()}
    if type(value).__module__.startswith("django.contrib.gis.geos."):
        return _geometry_default(field, value)
    return None


def _default(field, where: str) -> dict:
    """A field's default: none, a constant (JSON, or text with a type tag), a callable by its dotted
    path (`path` None when it has none, e.g. a `functools.partial`), or opaque (by its repr)."""
    if not field.has_default():
        return {"kind": "none"}
    value = field.default
    if callable(value):
        qualname, module = getattr(value, "__qualname__", None), getattr(value, "__module__", None)
        if not (isinstance(qualname, str) and isinstance(module, str)):
            kind = type(value)
            return {"kind": "callable", "path": None, "of": f"{kind.__module__}.{kind.__qualname__}"}
        if "<" in qualname:
            raise ExportError(f"{where} has a default that is a lambda or local function; use a named function")
        return {"kind": "callable", "path": f"{module}.{qualname}"}
    typed = _typed(field, value)
    if typed is not None:
        return typed
    try:
        json.dumps(value)
    except (TypeError, ValueError):
        return {"kind": "opaque", "repr": repr(value)}
    return {"kind": "constant", "value": value}


def _field(field, connection, where: str, secret: bool = False) -> dict:
    return {
        "name": field.attname,
        "column": field.column,
        "class": class_path(type(field)),
        "target_class": _column_class(field),
        "db_type": field.db_type(connection),
        "null": field.null,
        "pk": field.primary_key,
        "unique": field.unique,
        "max_length": field.max_length,
        "auto_now": getattr(field, "auto_now", False),
        "auto_now_add": getattr(field, "auto_now_add", False),
        "default": _default(field, where),
        # left out of the JSON form, never printed (a description without the key: False)
        "secret": secret,
    }


def _accessor(rel) -> str | None:
    """The reverse accessor name; None when the relation is hidden (`related_name="+"`)."""
    return None if rel.hidden else rel.get_accessor_name()


def _on_delete_table() -> dict:
    """Known `on_delete` objects -> (name, database level); `DB_*` exist from Django 6.1 on."""
    table = {}
    for name in ("CASCADE", "PROTECT", "RESTRICT", "SET_NULL", "SET_DEFAULT", "DO_NOTHING"):
        table[getattr(models, name)] = (name, False)
        if db_variant := getattr(models, f"DB_{name}", None):
            table[db_variant] = (name, True)
    return table


def _on_delete(field, where: str) -> tuple[str, bool]:
    try:
        return _on_delete_table()[field.remote_field.on_delete]
    except KeyError:
        name = getattr(field.remote_field.on_delete, "__name__", repr(field.remote_field.on_delete))
        raise ExportError(
            f"{where}: on_delete {name} cannot be exported; only CASCADE, PROTECT, RESTRICT, "
            "SET_NULL, SET_DEFAULT, DO_NOTHING and their database-level forms are supported"
        ) from None


def _target(model, field, labels, to=None) -> str:
    """The label of the model a relation points to; a proxy's rows are those of its concrete model."""
    target = (to or field.remote_field.model)._meta.concrete_model._meta.label
    if target not in labels:
        entry = f"{model._meta.label}.{field.name}"
        raise ExportError(f"{entry} points to {target}, which is excluded; export {target}, or leave the relation "
                          f"out: ORM_BRIDGE['EXCLUDE_FIELDS'] = ['{entry}']")
    return target


def _relation(model, field, labels) -> dict:
    on_delete, db_on_delete = _on_delete(field, f"{model._meta.label}.{field.name}")
    return {
        "name": field.name,
        "kind": "one_to_one" if field.one_to_one else "foreign_key",
        "column": field.column,
        "to": _target(model, field, labels),
        "to_field": field.target_field.name,
        "null": field.null,
        "on_delete": on_delete,
        "db_on_delete": db_on_delete,
        "related_name": _accessor(field.remote_field),
    }


def _many_to_many(model, field, labels, excluded=frozenset()) -> dict:
    target = field.remote_field.model._meta.concrete_model._meta.label_lower
    related_name = _accessor(field.remote_field)
    return {
        "name": field.name,
        "to": _target(model, field, labels),
        "through": _target(model, field, labels, to=field.remote_field.through),
        # the through model's relations to this model and to the target
        "through_fields": [field.m2m_field_name(), field.m2m_reverse_field_name()],
        # a symmetrical relation to itself stores both directions
        "symmetrical": bool(field.remote_field.symmetrical),
        # the other side's relation, unless ORM_BRIDGE['EXCLUDE_FIELDS'] leaves it out
        "related_name": None if (target, related_name) in excluded else related_name,
    }


def _reverse(model, labels, excluded=frozenset()) -> list:
    """The reverse relations from exported models, but those left out (by their accessor here, or
    their forward side there, in ORM_BRIDGE['EXCLUDE_FIELDS'])."""
    here = model._meta.label_lower
    found = [
        {
            "name": rel.get_accessor_name(),
            "from": rel.related_model._meta.label,
            "via": rel.field.name,
            "kind": "one_to_one" if rel.one_to_one else "foreign_key",
        }
        for rel in model._meta.related_objects
        if (rel.one_to_many or rel.one_to_one) and rel.related_model._meta.label in labels
        and (here, rel.get_accessor_name()) not in excluded
        and (rel.related_model._meta.label_lower, rel.field.name) not in excluded
    ]
    return sorted(found, key=lambda r: r["name"])


def _returns(annotation) -> str:
    """An annotation as text, the same on every Python version: a union is written `X | Y`
    (`Optional[str]` is `str | None`), which Python's own text of it is only from 3.14 on."""
    if annotation is None or annotation is type(None):
        return "None"
    if typing.get_origin(annotation) in (types.UnionType, typing.Union):
        return " | ".join(_returns(a) for a in typing.get_args(annotation))
    if isinstance(annotation, type):
        return annotation.__qualname__
    return str(annotation)


def _migrated_pk(model, migrated):
    """The primary key of an automatic many-to-many table as the migration state builds it.

    Django gives the model the key of its app's `default_auto_field`, but a migration builds the
    table from a historical model, which takes `DEFAULT_AUTO_FIELD`: `auth_user_groups.id` is a
    bigint when the project's default is `BigAutoField`, though `User.groups.through` says
    `AutoField`. This is the key a migration creates under the current `DEFAULT_AUTO_FIELD`; a
    table created before that setting changed keeps its older type, which only the database
    shows (the generated smoke test fails on it), not the export."""
    if not model._meta.auto_created:
        return None
    try:
        return migrated.get_model(model._meta.label)._meta.pk
    except LookupError:   # an app without migrations: its tables are made from the models
        return None


def _check_constraints(model) -> list[dict]:
    """The model's `CheckConstraint`s: name, and the fields its condition names (sorted; every
    field of the model when the condition is not a `Q`)."""
    found = []
    for constraint in model._meta.constraints:
        if not isinstance(constraint, models.CheckConstraint):
            continue
        condition = getattr(constraint, "condition", None) or getattr(constraint, "check", None)
        if isinstance(condition, models.Q):
            fields = sorted(condition.referenced_base_fields)
        else:
            fields = sorted(f.name for f in model._meta.concrete_fields)
        found.append({"name": constraint.name, "fields": fields})
    return found


def _sample(field, value, where: str) -> dict:
    """A sample of `ORM_BRIDGE['SAMPLES']`, as a constant (the target checks it against the type)."""
    typed = _typed(field, value)
    if typed is not None:
        return typed
    try:
        json.dumps(value)
    except (TypeError, ValueError):
        raise ExportError(f"{where}: the sample {value!r} of ORM_BRIDGE['SAMPLES'] has no JSON form") from None
    return {"kind": "constant", "value": value}


def _left_out(model, own, excluded) -> list[dict]:
    meta = model._meta
    found = []
    for f in [*own, *meta.local_many_to_many]:
        if f.is_relation and f.remote_field and (meta.label_lower, f.name) in excluded:
            kind = "many_to_many" if f.many_to_many else "one_to_one" if f.one_to_one else "foreign_key"
            found.append({"name": f.name, "kind": kind, "to": f.remote_field.model._meta.concrete_model._meta.label,
                          "column": None if f.many_to_many else f.column})
    for rel in meta.related_objects:
        if (meta.label_lower, rel.get_accessor_name()) in excluded:
            found.append({"name": rel.get_accessor_name(), "kind": "reverse", "to": rel.related_model._meta.label,
                          "column": None})
    return found


def excluded_fields() -> set[tuple[str, str]]:
    """`ORM_BRIDGE['EXCLUDE_FIELDS']` as (model label in lower case, relation name)."""
    return {(_model_named(label)._meta.concrete_model._meta.label_lower, name)
            for label, name in field_entries("EXCLUDE_FIELDS", relations=True)}


def _not_exported(model, own, labels, excluded):
    """Stop when relations of the model point to models that are not exported and are not left
    out (EXCLUDE_FIELDS): all of them in one message, the setting ready to paste."""
    meta = model._meta
    here = meta.concrete_model._meta.label_lower
    found = [(f.name, f.remote_field.model._meta.concrete_model._meta.label)
             for f in [*own, *meta.local_many_to_many]
             if f.is_relation and f.remote_field and (here, f.name) not in excluded
             and f.remote_field.model._meta.concrete_model._meta.label not in labels]
    if found:
        listed = ", ".join(f"{name} -> {target}" for name, target in found)
        entries = ", ".join(f"'{meta.label}.{name}'" for name, _ in found)
        raise ExportError(f"{meta.label} has relations to models that are not exported: {listed}; export them, or "
                          f"leave the relations out: ORM_BRIDGE['EXCLUDE_FIELDS'] = [{entries}]")


def _model(model, connection, labels, migrated, secret_columns_) -> dict:
    meta = model._meta
    excluded = excluded_fields()
    pk = _migrated_pk(model, migrated)
    own = [pk if pk is not None and f.primary_key else f for f in meta.local_fields]
    _not_exported(model, own, labels, excluded)
    secrets = {name for owner, name in secret_columns_ if owner == meta.label_lower}
    if meta.pk is not None and (meta.label_lower, meta.pk.name) in secret_columns_:
        raise ExportError(f"{meta.label}.{meta.pk.name} is the primary key, which cannot be secret: it names the row "
                          "in every answer, relation and URL; mark another field")
    samples = {name: value for (label, name), value in _samples().items() if label == meta.label_lower}
    return {
        "app": meta.app_label,
        "name": meta.object_name,
        # adopts django_orm_bridge.models.SharedModel; a description without the key: False
        "shared": is_shared_model(model),
        "table": meta.db_table,
        "managed": meta.managed,
        # a many-to-many's link table that Django created (not an explicit `through=` model)
        "auto_created": bool(meta.auto_created),
        "pk": meta.pk.attname,
        "fields": [{**_field(f, connection, f"{meta.label}.{f.name}", f.name in secrets),
                    # the smoke test's sample of ORM_BRIDGE['SAMPLES'], None for the invented one
                    "sample": _sample(f, samples[f.name], f"{meta.label}.{f.name}") if f.name in samples else None}
                   for f in own],
        # the smoke test leaves the model out (ORM_BRIDGE['SMOKE_SKIP'])
        "smoke_skip": meta.label_lower in model_entries("SMOKE_SKIP"),
        "check_constraints": _check_constraints(model),
        "relations": [_relation(model, f, labels) for f in own
                      if f.is_relation and f.remote_field and (meta.label_lower, f.name) not in excluded],
        "many_to_many": [_many_to_many(model, f, labels, excluded) for f in meta.local_many_to_many
                         if (meta.label_lower, f.name) not in excluded],
        "reverse": _reverse(model, labels, excluded),
        # the relations ORM_BRIDGE['EXCLUDE_FIELDS'] leaves out (a forward key keeps its column)
        "left_out": _left_out(model, own, excluded),
        "members": [_member(model, m, connection) for m in members_of(model)],
        "ordering": _ordering(model, own),
    }


def _ordering(model, own) -> dict:
    """`Meta.ordering`: `{"keys": [[attname, descending], ...]}` when every entry names one of the
    model's own plain fields (or `pk`), else `{"not_carried": <why>}`: a relation path, a relation
    (Django orders by the related model's ordering), an expression, `"?"`, a parent's field."""
    keys = []
    for entry in model._meta.ordering:
        if not isinstance(entry, str):
            return {"not_carried": f"{entry!r}: an expression"}
        desc = entry.startswith("-")
        name = entry.removeprefix("-")
        if name == "?":
            return {"not_carried": "'?': a random order"}
        if "__" in name:
            return {"not_carried": f"{entry}: a relation path"}
        field = model._meta.pk if name == "pk" else next((f for f in own if f.name == name), None)
        if field is None or field not in own:
            return {"not_carried": f"{entry}: not a field of the model's own table"}
        if field.is_relation and not field.primary_key:
            return {"not_carried": f"{entry}: a relation, which Django orders by its model's ordering"}
        keys.append([field.attname, desc])
    return {"keys": keys}


def _expression_query(model, member, manager):
    """The query of the expression, correlated to the model's own row."""
    inner = manager.filter(pk=OuterRef("pk")).annotate(_v=member.expr).values("_v")
    return manager.annotate(_v=Subquery(inner)).query


class Unchecked(Exception):
    """A part of an expression the secret check cannot see into (raw SQL, `extra`)."""


def _columns(node):
    """The fields whose columns a resolved query or expression reads: its selections, conditions,
    annotations, orderings (resolved by name too) and grouping, through joins, subqueries and
    combined queries (`union`). A part it cannot see into raises `Unchecked`: the check fails
    closed."""
    from django.db.models import Value
    from django.db.models.expressions import Col, RawSQL
    from django.db.models.sql.query import Query
    from django.db.models.sql.where import ExtraWhere, WhereNode

    # `seen` maps id -> the object and so keeps every visited object alive for the whole walk: a
    # transient one (a resolved ordering, `clone().resolve_ref(...)`) freed early would let its id
    # be reused by a later, different node, which would then be skipped as seen (fail-open)
    stack, seen = [node], {}
    while stack:
        found = stack.pop()
        if found is None or isinstance(found, (str, bytes, int, float, bool)):
            continue
        if seen.get(id(found)) is found:
            continue
        seen[id(found)] = found
        if isinstance(found, Col):
            yield found.target
            continue
        if isinstance(found, (RawSQL, ExtraWhere)):
            raise Unchecked("raw SQL")
        if isinstance(found, (list, tuple, set, frozenset)):
            stack += list(found)
            continue
        if isinstance(found, Query):
            if found.extra or found.extra_select or found.extra_tables or found.extra_order_by:
                raise Unchecked("extra()")
            stack += [*found.select, found.where, *found.annotations.values(), *found.combined_queries]
            if isinstance(found.group_by, (list, tuple)):
                stack += list(found.group_by)
            for order in found.order_by:
                if isinstance(order, str):
                    name = order.lstrip("-")
                    if name in ("?", ""):
                        continue
                    if name in found.annotations:
                        continue   # an annotation's own expression is walked above
                    # a name across relations: resolved on a copy, so joins are set up there
                    stack.append(found.clone().resolve_ref(name, allow_joins=True))
                else:
                    stack.append(order)
            continue
        if isinstance(found, WhereNode):
            stack += list(found.children)
            continue
        if isinstance(found, Value):
            continue
        query = getattr(found, "query", None)
        if query is not None and query is not found:
            stack.append(query)
        if hasattr(found, "get_source_expressions"):
            stack += list(found.get_source_expressions())
            for side in ("lhs", "rhs"):
                stack.append(getattr(found, side, None))
            continue
        if isinstance(found, Query) or query is not None:
            continue
        raise Unchecked(f"a {type(found).__name__}")


def _secret_label(owner) -> str:
    return f"{apps.get_model(owner[0])._meta.label}.{owner[1]}"


def _walked(query, secrets) -> set[str]:
    found = set()
    for target in _columns(query):
        owner = _column_of(target.model, target.name) if getattr(target, "model", None) else None
        if owner in secrets:
            found.add(_secret_label(owner))
    return found


def _in_sql(query, secrets) -> set[str]:
    """The second net: the compiled SQL names a secret column (`"column"`) and its table
    (`"table"`) is in it. Coarse on purpose (a column of another table with the same name counts):
    it catches what a gap in the walk would let through."""
    from django.db import DEFAULT_DB_ALIAS

    connection = connections[DEFAULT_DB_ALIAS]
    sql, _ = query.get_compiler(connection=connection).compile(query.annotations["_v"])
    found = set()
    for owner in secrets:
        model = apps.get_model(owner[0])
        column = model._meta.get_field(owner[1]).column
        if f'"{column}"' in sql and f'"{model._meta.db_table}"' in sql:
            found.add(_secret_label(owner))
    return found


def secret_reads(model, member) -> list[str]:
    """The secret fields (`app.Model.field`) an `@expression` member reads: directly, across
    relations, in a subquery, an ordering, an aggregate's filter or a combined query. An expression
    over one would be an oracle on the secret (its value, a condition or an ordering on it), so
    none may. Two nets: the resolved query walked, and its compiled SQL searched; either one
    finding a secret refuses. Raises `Unchecked` for what cannot be checked (the caller refuses)."""
    secrets = secret_columns()
    if not secrets:
        return []
    query = _expression_query(model, member, model._base_manager.all())
    return sorted(_walked(query, secrets) | _in_sql(query, secrets))


def checked_secret_reads(model, member) -> list[str]:
    """`secret_reads`, failing closed: an expression the check cannot analyse is refused."""
    label = f"{model._meta.label}.{member.name}"
    try:
        read = secret_reads(model, member)
    except Unchecked as error:
        raise ExportError(f"{label}: the expression cannot be checked for secret fields ({error}); an @expression "
                          "may use the ORM's expressions only") from error
    except Exception as error:
        raise ExportError(f"{label}: the expression cannot be checked for secret fields ({error})") from error
    if read:
        raise ExportError(f"{label}: an @expression may not read a secret field ({', '.join(read)})")
    return read


def _expression_sql(model, member, connection) -> str:
    """The expression as one scalar SQL text, correlated to the model's own unaliased table."""
    query = _expression_query(model, member, model._base_manager.using(connection.alias))
    sql, params = query.get_compiler(connection=connection).compile(query.annotations["_v"])
    return connection.ops.compose_sql(sql, params)


def _member(model, member, connection) -> dict:
    try:
        returns = returns_of(member)
    except TranslationError as error:
        raise ExportError(str(error)) from error
    found = {"name": member.name, "kind": member.kind, "rust": member.rust, "returns": _returns(returns)}
    if member.kind == "shared" and member.rust == "generated":
        try:
            found["tree"] = translate(member, model)
        except TranslationError as error:
            raise ExportError(str(error)) from error
        # how it uses the store: "none" (pure), "queryset" (builds one), "async" (awaits it)
        found["database"] = database(found["tree"])
    if member.kind == "expression":
        checked_secret_reads(model, member)
        try:
            found["sql"] = _expression_sql(model, member, connection)
        except Exception as error:
            if member.rust == "generated":
                raise ExportError(
                    f"{model._meta.label}.{member.name}: cannot compile the expression to SQL: {error}"
                ) from error
    return found
