"""The system checks of `manage.py check` (and of every `runserver` reload): the members of the
models, read from their source, without a database.

- `orm_bridge.E001`: a generated `@shared` member of a `SharedModel` cannot be translated; the
  message is the translator's, with its file and line.
- `orm_bridge.E002`: a generated `@shared` member of a `SharedModel` reaches a model that is not a
  `SharedModel`.
- `orm_bridge.E004`: an `@expression` member reads a secret field (directly, across a relation, in
  a subquery): its value, or a condition or an ordering on it, would tell about the secret.
- `orm_bridge.W001`: a generated `@shared` member that uses the database, on a model that is not a
  `SharedModel`.

E002 and W001 come from the translator (0.4): it follows every relation, manager, lookup across a
relation and member read, and refuses the first one that reaches a model that is not a
`SharedModel` (E002), or that uses the database on a model that is not one (W001). A member the
translator refuses for another reason is E001 on a `SharedModel`; on another model W001 then falls
back to reading the source (`database_use`), which sees relations followed from `self`, the
managers named and the instance writes called.
"""

import ast
import inspect
from dataclasses import dataclass

from django.apps import apps
from django.core import checks
from django.core.exceptions import FieldDoesNotExist

from .decorators import members_of
from .export import secret_reads
from .models import SharedManager, is_shared_model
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


def _generated_shared(model):
    return [m for m in members_of(model) if m.kind == "shared" and m.rust == "generated"]


def _e002(where: str, error: TranslationError, model) -> checks.CheckMessage:
    return checks.Error(
        f"{where} reaches {error.target}, which is not a SharedModel ({error.path}:{error.line}: {error.what})",
        hint=f"make {error.target} a SharedModel (django_orm_bridge.models), or do not reach it from a shared member",
        obj=model, id="orm_bridge.E002")


def _w001(where: str, label: str, path: str, line: int, what: str, model) -> checks.CheckMessage:
    return checks.Warning(
        f"{where} uses the database ({path}:{line}: {what}) but {label} is not a SharedModel",
        hint="adopt django_orm_bridge.models.SharedModel, whose `shared` interface is what Rust has too",
        obj=model, id="orm_bridge.W001")


def check_model(model) -> list[checks.CheckMessage]:
    """The checks of one model."""
    found = []
    label = model._meta.label
    if is_shared_model(model) and not isinstance(inspect.getattr_static(model, "shared", None), SharedManager):
        found.append(checks.Error(
            f"{label}.shared is not the shared interface (django_orm_bridge): a field, a relation or an "
            "attribute of the model replaces it; rename it",
            hint="`shared` on a SharedModel is the interface (Model.shared)", obj=model, id="orm_bridge.E003"))
    # a proxy shares its concrete model's members, which are reported there
    for member in [] if model._meta.proxy else members_of(model):
        if member.kind != "expression":
            continue
        try:
            read = secret_reads(model, member)
        except Exception:
            continue   # an expression that does not resolve: the export says why
        if read:
            found.append(checks.Error(
                f"{label}.{member.name}: an @expression may not read a secret field ({', '.join(read)})",
                hint="compute it in the service, or leave the secret out of the expression",
                obj=model, id="orm_bridge.E004"))
    for member in _generated_shared(model):
        where = f"{label}.{member.name}"
        try:
            translate(member, model)
            continue
        except TranslationError as error:
            refused = error
        if refused.check == "orm_bridge.E002":
            found.append(_e002(refused.where, refused, model))
        elif refused.check == "orm_bridge.W001":
            found.append(_w001(where, label, refused.path, refused.line, refused.what, model))
        elif is_shared_model(model):
            found.append(checks.Error(
                f"{where} cannot be translated: {refused}",
                hint="rewrite the member inside the shared interface and the translated subset "
                     '(docs/shared-model.md, docs/decorators.md), or mark it rust="native"',
                obj=model, id="orm_bridge.E001"))
        else:   # untranslatable anyway (the export says why); whether it uses the database, from its source
            uses = database_use(member, model)
            if uses:
                found.append(_w001(where, label, uses[0].path, uses[0].line, uses[0].what, model))
    return found


def check_members(app_configs=None, **kwargs) -> list[checks.CheckMessage]:
    """`manage.py check`: every model of the given apps (all when none are given)."""
    if app_configs is None:
        models = apps.get_models()
    else:
        models = [m for config in app_configs for m in config.get_models()]
    return [message for model in models for message in check_model(model)]
