"""The system checks of `manage.py check` (and of every `runserver` reload): the members of the
models, read from their source, without a database.

- `orm_bridge.E001`: a generated `@shared` member of a `SharedModel` cannot be translated; the
  message is the translator's, with its file and line.
- `orm_bridge.E002`: a generated `@shared` member of a `SharedModel` reaches a model that is not a
  `SharedModel`.
- `orm_bridge.W001`: a generated `@shared` member that uses the database, on a model that is not a
  `SharedModel`.

What a member reaches is read from its source by `database_use`: the relations it follows from
`self`, the managers it names, the instance writes it calls. The translator of 0.4 (which carries
ORM calls) will report what it reached itself; `reached_models` is the hook it replaces.
"""

import ast
from dataclasses import dataclass

from django.apps import apps
from django.core import checks
from django.core.exceptions import FieldDoesNotExist

from .decorators import members_of
from .models import is_shared_model
from .translate import TranslationError, _Translator, translate

TAG = "orm_bridge"
_MANAGERS = frozenset(["objects", "shared", "_default_manager", "_base_manager"])
_WRITES = frozenset(["save", "delete", "refresh_from_db"])


@dataclass(frozen=True)
class Use:
    """One place a member uses the database: its file and line, what it does, the model it reaches."""
    path: str
    line: int
    what: str
    model: type


def _relation_target(model, name: str):
    """The model `self.<name>` reaches when `name` is a relation (not a key's own column)."""
    meta = model._meta
    rel = next((r for r in meta.related_objects if r.get_accessor_name() == name), None)
    if rel is not None:
        return rel.related_model
    try:
        field = meta.get_field(name)
    except FieldDoesNotExist:
        return None
    if field.is_relation and (field.many_to_many or not field.concrete or field.attname != name):
        return field.related_model
    return None


def database_use(member, model) -> list[Use]:
    """Where the source of `member` uses the database: a relation followed from `self`, a manager
    of a model (`Shop.objects`, `type(self).objects`), an instance write on `self`."""
    try:
        path, first, source = _Translator.read(member.func)
    except TranslationError:
        return []
    fn = source.body[0]
    if not isinstance(fn, ast.FunctionDef) or not fn.args.args:
        return []
    me = fn.args.args[0].arg
    names = getattr(member.func, "__globals__", {})
    found = []

    def at(node) -> int:
        return node.lineno + first - 1

    def is_self(node) -> bool:
        return isinstance(node, ast.Name) and node.id == me

    def model_of(node):
        """The model class an expression names: `Shop`, `type(self)`, `self.__class__`."""
        if isinstance(node, ast.Name):
            value = names.get(node.id)
            return value if isinstance(value, type) and hasattr(value, "_meta") else None
        if isinstance(node, ast.Call) and isinstance(node.func, ast.Name) and node.func.id == "type" \
                and len(node.args) == 1 and is_self(node.args[0]):
            return model
        if isinstance(node, ast.Attribute) and node.attr == "__class__" and is_self(node.value):
            return model
        return None

    for node in ast.walk(fn):
        if not isinstance(node, ast.Attribute):
            continue
        if is_self(node.value):
            target = _relation_target(model, node.attr)
            if target is not None:
                found.append(Use(path, at(node), f"self.{node.attr}", target))
            elif node.attr in _WRITES:
                found.append(Use(path, at(node), f"self.{node.attr}()", model))
        elif node.attr in _MANAGERS:
            target = model_of(node.value)
            if target is not None:
                found.append(Use(path, at(node), f"{ast.unparse(node)}", target))
    return sorted(found, key=lambda u: (u.line, u.what))


def reached_models(member, model) -> list[Use]:
    """The models a member reaches, for `orm_bridge.E002`. Today from its source (`database_use`);
    the 0.4 translator, which follows relations and querysets, will give its own list here."""
    return database_use(member, model)


def _generated_shared(model):
    return [m for m in members_of(model) if m.kind == "shared" and m.rust == "generated"]


def check_model(model) -> list[checks.CheckMessage]:
    """The checks of one model."""
    found = []
    label = model._meta.label
    for member in _generated_shared(model):
        where = f"{label}.{member.name}"
        if is_shared_model(model):
            try:
                translate(member, model)
            except TranslationError as error:
                found.append(checks.Error(
                    f"{where} cannot be translated: {error}",
                    hint="rewrite the member inside the shared interface and the translated subset "
                         '(docs/shared-model.md, docs/decorators.md), or mark it rust="native"',
                    obj=model, id="orm_bridge.E001"))
            for use in reached_models(member, model):
                if not is_shared_model(use.model):
                    found.append(checks.Error(
                        f"{where} reaches {use.model._meta.label}, which is not a SharedModel "
                        f"({use.path}:{use.line}: {use.what})",
                        hint=f"make {use.model._meta.label} a SharedModel (django_orm_bridge.models), or do not "
                             "reach it from a shared member",
                        obj=model, id="orm_bridge.E002"))
        else:
            uses = database_use(member, model)
            if uses:
                first = uses[0]
                found.append(checks.Warning(
                    f"{where} uses the database ({first.path}:{first.line}: {first.what}) but {label} is "
                    "not a SharedModel",
                    hint="adopt django_orm_bridge.models.SharedModel, whose `shared` interface is what Rust "
                         "has too",
                    obj=model, id="orm_bridge.W001"))
    return found


def check_members(app_configs=None, **kwargs) -> list[checks.CheckMessage]:
    """`manage.py check`: every model of the given apps (all when none are given)."""
    if app_configs is None:
        models = apps.get_models()
    else:
        models = [m for config in app_configs for m in config.get_models()]
    return [message for model in models for message in check_model(model)]
