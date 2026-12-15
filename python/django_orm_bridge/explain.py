"""`manage.py orm_bridge explain <app.Model>[.<member>]`: what the tool makes of a model or of one
of its members, without generating a crate. A member: its kind (`shared`, `expression`, `native`)
and, for `@shared`, the Rust method as it would be generated, for `@expression` its SQL, or the
refusal exactly as `export` reports it. A model: its fields with their Rust types and JSON kinds,
its relations and its members, one line each. The same as JSON (stable keys) for tools."""

from django.apps import apps
from django.db import connections

from django_orm_bridge import members_of
from django_orm_bridge.models import is_shared_model
from django_orm_bridge.export import (ExportError, describe, excluded_fields, require_postgresql, secret_fields,
                                     _exported_models, _field, _many_to_many, _member, _relation, _reverse)
from django_orm_bridge.targets import TargetError
from django_orm_bridge.translate import declared_plain, plain_reason
from django_orm_bridge.targets.rust import crate, types

class ExplainError(Exception):
    pass


def _model_class(label: str):
    try:
        return apps.get_model(label)
    except (LookupError, ValueError) as error:
        raise ExplainError(f"{label}: no such model ({error})") from error


def _kind(member) -> str:
    return "native" if member.rust == "native" else member.kind


def member(label: str, name: str, database: str = "default") -> dict:
    """What the tool makes of the member `name` of the model `label`."""
    model = _model_class(label)
    found = next((m for m in members_of(model) if m.name == name), None)
    if found is None:
        raise ExplainError(f"{label}.{name}: not a @shared or @expression member of the model")
    result = {"model": model._meta.label, "member": name, "kind": _kind(found), "decorator": found.kind,
              "rust": None, "sql": None, "refused": None}
    try:
        desc = _member(model, found, connections[database])
        if found.kind == "shared" and found.rust != "native":
            # a member that uses the database names the generated API of the models it reaches
            paths = crate.paths(describe(database)) if desc["database"] != "none" else None
            result["rust"] = crate.shared_method(model._meta.label, desc, paths)
        if found.kind == "expression":
            result["sql"] = desc.get("sql")
    except (ExportError, TargetError) as error:
        result["refused"] = str(error)
    return result


def model(label: str, database: str = "default") -> dict:
    """The fields, relations and members of the model `label`."""
    cls = _model_class(label)
    meta = cls._meta
    connection = connections[database]
    labels = {m._meta.label for m in _exported_models()}
    fields = []
    try:
        secrets = secret_fields(cls)
    except ExportError as error:
        raise ExplainError(str(error)) from error
    for f in meta.local_fields:
        desc = {**_field(f, connection, f"{meta.label}.{f.name}", f.name in secrets), "model": meta.label}
        try:
            rust, kind = types.rust_type(types.withheld(desc)), types.kind_name(desc)
        except TargetError as error:
            rust, kind = None, f"refused: {error}"
        fields.append({"name": f.attname, "column": f.column, "rust": rust, "json_kind": kind, "null": f.null,
                       "secret": f.name in secrets})
    relations = []
    excluded = excluded_fields()
    left = "ORM_BRIDGE['EXCLUDE_FIELDS']"
    here = meta.concrete_model._meta.label_lower
    try:
        for f in meta.local_fields:
            if f.is_relation and f.remote_field:
                if (here, f.name) in excluded:
                    kind = "one_to_one" if f.one_to_one else "foreign_key"
                    relations.append({"name": f.name, "kind": kind, "left_out": f"{left}; the column {f.column} stays, "
                                      "without a relation accessor",
                                      "target": f.remote_field.model._meta.concrete_model._meta.label})
                    continue
                r = _relation(cls, f, labels)
                relations.append({"name": r["name"], "kind": r["kind"], "target": r["to"], "left_out": None})
        for f in meta.local_many_to_many:
            if (here, f.name) in excluded:
                relations.append({"name": f.name, "kind": "many_to_many", "left_out": left,
                                  "target": f.remote_field.model._meta.concrete_model._meta.label})
                continue
            r = _many_to_many(cls, f, labels, excluded)
            relations.append({"name": r["name"], "kind": "many_to_many", "target": r["to"], "left_out": None})
        for r in _reverse(cls, labels, excluded):
            relations.append({"name": r["name"], "kind": f"reverse_{r['kind']}", "target": r["from"], "left_out": None})
        for rel in meta.related_objects:
            if rel.one_to_many or rel.one_to_one:
                name, source = rel.get_accessor_name(), rel.related_model._meta.label
                kind = f"reverse_{'one_to_one' if rel.one_to_one else 'foreign_key'}"
                if (here, name) in excluded or (rel.related_model._meta.label_lower, rel.field.name) in excluded:
                    relations.append({"name": name, "kind": kind, "target": source, "left_out": left})
                elif source not in labels:
                    relations.append({"name": name, "kind": kind, "target": source,
                                      "left_out": f"{source} is not exported"})
    except ExportError as error:
        relations.append({"name": None, "kind": "refused", "target": str(error), "left_out": None})
    members = []
    for m in members_of(cls):
        explained = member(meta.label, m.name, database)
        members.append({"name": m.name, "kind": explained["kind"], "refused": explained["refused"]})
    manager = cls._default_manager
    dotted = f"{type(manager).__module__}.{type(manager).__qualname__}"
    try:
        reason = plain_reason(manager)
    except ValueError as error:
        raise ExplainError(str(error)) from error
    declared = reason is None and type(manager) in declared_plain()
    plain = "declared" if declared else ("plain" if reason is None else reason)
    return {"model": meta.label, "table": meta.db_table, "exported": meta.label in labels,
            "shared": is_shared_model(cls),
            "manager": {"name": manager.name, "class": dotted, "plain": plain},
            "fields": fields, "relations": relations, "members": members}


def explain(target: str, database: str = "default") -> dict:
    try:
        require_postgresql(database)
    except ExportError as error:
        raise ExplainError(str(error)) from error
    parts = target.split(".")
    if len(parts) == 2:
        return model(target, database)
    if len(parts) == 3:
        return member(".".join(parts[:2]), parts[2], database)
    raise ExplainError(f"{target}: expected <app.Model> or <app.Model>.<member>")


def text(found: dict) -> str:
    """The text form."""
    if "member" in found:
        head = f"{found['model']}.{found['member']}: {found['kind']}"
        if found["refused"]:
            return f"{head}\nrefused: {found['refused']}"
        if found["rust"]:
            return f"{head}\n{found['rust']}"
        if found["sql"]:
            return f"{head}\nSQL: {found['sql']}"
        return f"{head}\nwritten in the custom file (rust=\"native\")"
    lines = [f"{found['model']} (table {found['table']}{'' if found['exported'] else ', not exported'})"]
    for f in found["fields"]:
        null = ", null" if f["null"] else ""
        secret = ", secret" if f["secret"] else ""
        lines.append(f"field {f['name']}: {f['rust']} ({f['json_kind']}{null}{secret})")
    for r in found["relations"]:
        out = f" (left out: {r['left_out']})" if r.get("left_out") else ""
        lines.append(f"relation {r['name']}: {r['kind']} -> {r['target']}{out}")
    for m in found["members"]:
        lines.append(f"member {m['name']}: {m['kind']}" + (f" (refused: {m['refused']})" if m["refused"] else ""))
    manager = found.get("manager")
    if manager and (manager["class"] != "django.db.models.manager.Manager" or manager["plain"] != "plain"):
        verdict = {"plain": "plain", "declared": "declared plain: ORM_BRIDGE['PLAIN_MANAGERS']"}.get(
            manager["plain"], f"not plain: {manager['plain']}")
        lines.append(f"manager {manager['name']}: {manager['class']} ({verdict})")
    return "\n".join(lines)
