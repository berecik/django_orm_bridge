"""Translate the Python source of a `@shared` member into a small language-neutral expression tree.

Every node is `{"op": ..., "type": T}`. A result type T is `int`, `float`, `bool`, `str`,
`{"optional": T}`, a queryset `{"queryset": "<app.Model>"}`, a row `{"model": "<app.Model>"}` or a
list `{"list": T}`; a `field` node may also carry an opaque type (`point`, `file`, `datetime`, ...)
that only an `attr` node, a None test or (for `file`) truthiness can consume. A `field` node
also names its Django field class, as the export writes it. Anything outside the supported
subset stops with a `TranslationError` naming file and line: nothing is ever approximated.

The pure subset reads the row's own fields. On a `SharedModel` a member may also use the shared
interface (`interface.py`), every call checked against it:

- `queryset`: the source of a queryset, `self.<reverse or many-to-many relation>` or
  `<SharedModel>.shared` / `.objects`; `qs_call`, a lazy method of a queryset (`filter`, `exclude`,
  `order_by`, `reverse`, `distinct`, `all`, `none`, `slice`); `qs_eval`, an evaluating one
  (`count`, `exists`, `first`, `last`, `get`, `list`, `values_list`).
- `related`: a forward (or reverse one-to-one) relation read, `self.shop`, whose fields and members
  are then read (a `field` or `member` node with `"of"`).
- `member`: another `@shared` or `@expression` member, of `self` or of a related row.
- `let` / `local`: `name = <expr>` statements, each name assigned once before its use.

The condition of `filter`, `exclude` and `get` is a tree of `{"cond": ...}` (`lookup`, `member`,
`via`, `exists`, `empty`, `and`, `or`, `not`), built as the table "Django's lookups across a
relation" of docs/queries.md says. `database(tree)` tells how a member uses the store.
"""

import ast
import inspect
import textwrap
import types
import typing

import django
from django.apps import apps
from django.core.exceptions import FieldDoesNotExist
from django.core.files.storage import FileSystemStorage
from django.db import models as dj
from django.db.models import ForeignObjectRel
from django.db.models.manager import BaseManager
from django.utils.functional import LazyObject, empty

from . import interface
from .decorators import members_of
from .fields import class_path
from .models import is_shared_model


class TranslationError(Exception):
    """A member that cannot be translated. `check` names the system check it stands for when it
    is one (`orm_bridge.E002`: a model that is not a `SharedModel` is reached; `orm_bridge.W001`:
    the database is used on a model that is not one), with `where`, `what` and `target`."""

    def __init__(self, path: str, line: int, message: str, check=None, where=None, what=None, target=None):
        super().__init__(f"{path}:{line}: {message}")
        self.path = path
        self.line = line
        self.message = message
        self.check = check
        self.where = where
        self.what = what
        self.target = target


class _NoneType:
    """The type of a bare `None` until the context (a branch or the annotation) gives it one."""

    def __repr__(self):
        return "None"


NONE = _NoneType()

_ANNOTATIONS = {int: "int", float: "float", bool: "bool", str: "str"}
_SCALARS = ("int", "float", "bool", "str")
_NUMBERS = ("int", "float")
_FORMATTABLE = ("int", "float", "bool", "str")
# field types whose truthiness Python defines simply: 0, 0.0, False, "" and an empty file are falsy
_TRUTHY = ("int", "float", "bool", "str", "file")

_FIELD_TYPES = {
    **dict.fromkeys(
        ["AutoField", "BigAutoField", "SmallAutoField", "IntegerField", "BigIntegerField",
         "SmallIntegerField", "PositiveIntegerField", "PositiveBigIntegerField",
         "PositiveSmallIntegerField"],
        "int",
    ),
    "FloatField": "float",
    "BooleanField": "bool",
    **dict.fromkeys(
        ["CharField", "TextField", "SlugField", "EmailField", "URLField", "FilePathField",
         "GenericIPAddressField"],
        "str",
    ),
}
# the values a lookup may compare with: the plain kinds (an address is text in Python but not a
# `String` in Rust)
_VALUE_KINDS = {k: v for k, v in _FIELD_TYPES.items() if k != "GenericIPAddressField"}
_TEXT = frozenset(["CharField", "TextField", "SlugField", "EmailField", "URLField", "FilePathField",
                   "FileField", "ImageField", "GenericIPAddressField"])
_TEXT_LOOKUPS = frozenset(["iexact", "contains", "icontains", "startswith", "istartswith", "endswith",
                           "iendswith"])
_ORDERING_LOOKUPS = frozenset(["gt", "gte", "lt", "lte", "range"])
_NOT_ORDERED = frozenset(["BooleanField", "JSONField", "BinaryField", "GenericIPAddressField"])

_BIN = {ast.Add: "+", ast.Sub: "-", ast.Mult: "*", ast.Div: "/", ast.FloorDiv: "//", ast.Mod: "%"}
_CMP = {ast.Eq: "==", ast.NotEq: "!=", ast.Lt: "<", ast.LtE: "<=", ast.Gt: ">", ast.GtE: ">="}
# str method -> (result type, number of str arguments)
_METHODS = {"lower": ("str", 0), "upper": ("str", 0), "strip": ("str", 0),
            "startswith": ("bool", 1), "endswith": ("bool", 1)}
# (opaque type, Python attribute) -> (attr fn, result type)
_ATTRS = {("point", "x"): ("point_x", "float"), ("point", "y"): ("point_y", "float"),
          ("file", "url"): ("file_url", "str")}
_LAZY = ("all", "filter", "exclude", "order_by", "reverse", "distinct", "none")
# What the translator knows of a queryset value: one record of facts, carried through chains,
# locals, conditionals and member calls, each with the rule that joins it over the branches of a
# conditional and the returns of a member ("any": the value has it when some branch has it, "all":
# only when every branch has it). A fact without a rule here is a test failure.
FACTS = {
    "repeats": "any",        # a filter that can repeat rows, not resolved by distinct()
    "distinct": "all",       # distinct() taken (resolves repeats only when every branch took it)
    "any_distinct": "any",   # distinct() taken on some branch (values_list then removes duplicates)
    "back": "any",           # the many-to-many manager whose join the next filter reuses
    "ordered": "all",        # an order: order_by(...) or Meta.ordering
    "sliced": "any",         # a slice taken
    "manager": "any",        # a bare manager (self.<relation>, Model.objects): its description
}


class Facts(dict):
    """The facts of a queryset value, by the names of `FACTS`: a name without a join rule cannot be
    stored, by any spelling (a fact that the join of branches did not know would be lost)."""

    def __init__(self, *args, **kwargs):
        super().__init__()
        self.update(*args, **kwargs)

    def __setitem__(self, key, value):
        if key not in FACTS:
            raise KeyError(f"{key} is not a fact of translate.FACTS (it has no join rule)")
        super().__setitem__(key, value)

    def update(self, *args, **kwargs):
        for key, value in dict(*args, **kwargs).items():
            self[key] = value

    def setdefault(self, key, default=None):
        if key not in self:
            self[key] = default
        return self[key]

    def __ior__(self, other):
        self.update(other)
        return self


def F(node, write: bool = False) -> Facts:
    """The facts of a node (held under its one working key, `_facts`); `write` attaches them."""
    found = node.get("_facts")
    if found is None:
        found = Facts()
        if write:
            node["_facts"] = found
    return found
# Django's own refusals after a slice (QuerySet._not_support_combined_queries aside).
_SLICED = {"filter": "Cannot filter a query once a slice has been taken.",
           "exclude": "Cannot filter a query once a slice has been taken.",
           "get": "Cannot filter a query once a slice has been taken.",
           "order_by": "Cannot reorder a query once a slice has been taken.",
           "reverse": "Cannot reverse a query once a slice has been taken.",
           "last": "Cannot reverse a query once a slice has been taken.",
           "distinct": "Cannot create distinct fields once a slice has been taken."}
_INSTANCE_WRITES = ("save", "delete", "refresh_from_db")
# Django drops a None from `f__in=[None, ...]` in a filter; under exclude, 6.1 keeps it as
# `OR f IS NULL`, 5.2 and 6.0 drop it there too (the table of docs/queries.md).
NONE_KEPT_UNDER_EXCLUDE = django.VERSION >= (6, 1)
DJANGO = f"{django.VERSION[0]}.{django.VERSION[1]}"


def translate(member, model) -> dict:
    """The expression tree of `member` (a `@shared` Member), its fields resolved on `model`."""
    return _Translator(member, model).run()


def _nodes(tree):
    """Every dict of a tree: its nodes, conditions, ordering keys and types."""
    stack = [tree]
    while stack:
        x = stack.pop()
        if isinstance(x, dict):
            yield x
            stack.extend(x.values())
        elif isinstance(x, list):
            stack.extend(x)


def database(tree) -> str:
    """How a member's tree uses the store: `"async"` when it evaluates a queryset, reads a related
    row or a member that does (an `@expression` one too), `"queryset"` when it only builds a
    queryset, `"none"` for a pure member."""
    found = "none"
    for node in _nodes(tree):
        op = node.get("op")
        if op in ("qs_eval", "related") or (op == "member" and node.get("database") == "async"):
            return "async"
        if op == "queryset" or (op == "member" and node.get("database") == "queryset"):
            found = "queryset"
    return found


def _strip(tree):
    """The tree without the translator's working key `_facts`; any other `_` key on a node is a fact
    stored outside `Facts` (without a join rule), which is an error."""
    nodes = [n for n in _nodes(tree) if not isinstance(n, Facts)]
    for node in nodes:
        stray = [k for k in node if isinstance(k, str) and k.startswith("_") and k != "_facts"]
        assert not stray, f"a fact outside translate.Facts: {stray}"
        node.pop("_facts", None)
    return tree


def _where(func) -> tuple[str, int]:
    """The file and first line of a function, as well as they are known."""
    code = getattr(func, "__code__", None)
    path, line = (code.co_filename, code.co_firstlineno) if code else ("<unknown>", 0)
    try:
        return inspect.getsourcefile(func) or path, line
    except TypeError:
        return path, line


def returns_of(member):
    """The return annotation of a member, evaluated when it is a string (a module with
    `from __future__ import annotations`, or a quoted annotation); a TranslationError naming the
    member's file and line when it cannot be evaluated."""
    annotation = member.returns
    if not isinstance(annotation, str):
        return annotation
    try:
        return inspect.get_annotations(member.func, eval_str=True)["return"]
    except Exception as error:
        path, line = _where(member.func)
        raise TranslationError(path, line, f"the return annotation {annotation!r} cannot be resolved: "
                                           f"{type(error).__name__}: {error}") from error


def _optional(t):
    return {"optional": t}


def _is_optional(t) -> bool:
    return isinstance(t, dict) and "optional" in t


def _base(t):
    return t["optional"] if _is_optional(t) else t


def _is_queryset(t) -> bool:
    return isinstance(t, dict) and "queryset" in t


def _is_row(t) -> bool:
    return isinstance(t, dict) and "model" in t


def _show(t) -> str:
    if t is NONE:
        return "None"
    if _is_optional(t):
        return f"{_show(t['optional'])} | None"
    if _is_queryset(t):
        return f"QuerySet[{t['queryset']}]"
    if _is_row(t):
        return t["model"]
    if isinstance(t, dict) and "list" in t:
        return f"list[{_show(t['list'])}]"
    return t


def _unify(a, b):
    """The type of a value that is `a` on one path and `b` on the other; None if there is none."""
    if a == b:
        return a
    if a is NONE or b is NONE:
        other = b if a is NONE else a
        if _is_queryset(other) or (isinstance(other, dict) and "list" in other):
            return None
        return other if _is_optional(other) else _optional(other)
    if _is_optional(a) and a["optional"] == b:
        return a
    if _is_optional(b) and b["optional"] == a:
        return b
    return None


def _settle(node, t):
    """Give a bare `None` (or an `if` of bare `None`s) the optional type its context has chosen."""
    if node["type"] is NONE:
        node["type"] = t
        if node["op"] == "if":
            _settle(node["then"], t)
            _settle(node["else"], t)
        elif node["op"] == "let":
            _settle(node["body"], t)


def _scalar_of(annotation):
    """The tree type of a scalar annotation (`int`, `str | None`); None for another one."""
    if isinstance(annotation, type) and annotation in _ANNOTATIONS:
        return _ANNOTATIONS[annotation]
    args = typing.get_args(annotation)
    if typing.get_origin(annotation) in (types.UnionType, typing.Union) and len(args) == 2 and type(None) in args:
        (inner,) = [x for x in args if x is not type(None)]
        if inner in _ANNOTATIONS:
            return _optional(_ANNOTATIONS[inner])
    return None


def _value_kind(field):
    """The kind of the values a lookup on `field` compares with: that of its column (a key's
    target column for a foreign key); None for a kind no value is translated for."""
    column = field
    while column.is_relation:
        column = column.target_field
    return _VALUE_KINDS.get(column.get_internal_type())


def _is_relation_name(field, name: str) -> bool:
    """Whether `name` reaches related rows through `field`, rather than naming a column of the
    model's own table (`shop_id`, the key of `shop`, is a column)."""
    if not field.is_relation:
        return False
    return field.many_to_many or field.one_to_many or not field.concrete or field.attname != name


# A manager is plain (the rows of its querysets are every row, as the stores have them) only when
# that is positively known. Django's own classes count only from this allowlist, read in Django's
# source (6.1 and 5.2): `Manager`, the class it is built from, `BaseManager`, `QuerySet`, the auth
# managers, which add methods of their own only (`get_by_natural_key` reads through `get`), and
# `typing.Generic` (a typed manager). Any other class of the manager's, or of its QuerySet class's,
# may define nothing a plain one has (every name of Django's Manager and QuerySet, `__init__`,
# `__new__`, `__getattr__`, the iterable class...): only methods and attributes of its own,
# `use_in_migrations`, and `_queryset_class`, whose QuerySet class is judged by the same rule. No name
# is exempt for looking generated: `Manager.from_queryset` and `as_manager` generate no name of the
# interface (Django skips the names the manager class has), while `BaseManager.from_queryset`
# generates all of them and is refused.
_PYTHON_ADDS = frozenset(["__module__", "__qualname__", "__doc__", "__dict__", "__weakref__", "__slots__",
                          "__annotations__", "__annotate__", "__firstlineno__", "__static_attributes__",
                          "__orig_bases__", "__classcell__", "__type_params__", "__parameters__",
                          "__class_getitem__",   # typing: a typed manager
                          "__repr__", "__str__",  # how a manager is shown, not what it reads
                          "__slotnames__"])   # copyreg's cache, as Django copies managers
_OWN_ALLOWED = frozenset(["use_in_migrations", "_queryset_class"])   # the QuerySet class is judged itself
# What Django itself sets on a manager instance (`__new__`, `__init__`, `_set_creation_counter`,
# `contribute_to_class`, `db_manager`, `as_manager`, `Options.managers` / `base_manager` /
# `default_manager`), on 6.1 and 5.2
_DJANGO_INSTANCE = frozenset(["model", "name", "_db", "_hints", "creation_counter", "_constructor_args",
                              "auto_created", "_built_with_as_manager"])


def _plain_django():
    # Manager, the class it is built from, BaseManager, QuerySet and their own bases (AltersData);
    # typing.Generic, whose `__init_subclass__` is typing's own (a class that defines one is refused)
    found = set(dj.Manager.__mro__) | set(dj.QuerySet.__mro__) | {typing.Generic}
    try:
        from django.contrib.auth.base_user import BaseUserManager
        from django.contrib.auth.models import UserManager
    except (ImportError, RuntimeError):   # django.contrib.auth not installed
        return found
    return found | {BaseUserManager, UserManager}


def _taken() -> frozenset:
    return (frozenset(dir(dj.Manager)) | frozenset(dir(dj.QuerySet))
            | {"__init__", "__new__", "__getattr__", "__getattribute__", "_iterable_class", "_fetch_all"}) \
        - _PYTHON_ADDS - _OWN_ALLOWED


def declared_plain() -> set:
    """The manager classes `ORM_BRIDGE["PLAIN_MANAGERS"]` declares plain (the project asserts that they
    return every row); a ValueError for an entry that does not import or is no manager class."""
    from django.conf import settings
    from django.utils.module_loading import import_string

    found = set()
    for entry in (getattr(settings, "ORM_BRIDGE", None) or {}).get("PLAIN_MANAGERS", []):
        try:
            cls = import_string(entry)
        except ImportError as error:
            raise ValueError(f"ORM_BRIDGE['PLAIN_MANAGERS'] names '{entry}', which does not import: {error}") from error
        if not (isinstance(cls, type) and issubclass(cls, BaseManager)):
            raise ValueError(f"ORM_BRIDGE['PLAIN_MANAGERS'] names '{entry}', which is not a manager class")
        found.add(cls)
    return found


def plain_reason(manager) -> str | None:
    """None when the manager is plain; else what disqualifies it: `<Class>.<name>` for a class,
    `<Class>().<name>` for an attribute set on the manager instance."""
    if type(manager) in declared_plain():
        return None
    plain, taken = _plain_django(), _taken()

    def judge(cls):
        for klass in cls.__mro__:
            if klass in plain:
                continue
            found = next((n for n in vars(klass) if n in taken), None)
            if found:
                return f"{klass.__name__}.{found}"
            # a class of Django off the allowlist; a `from_queryset` class is made in Django's module
            if klass.__module__.startswith("django.") and "_queryset_class" not in vars(klass):
                return f"{klass.__module__}.{klass.__qualname__}: a manager of Django not known to return every row"
        return None

    own = next((n for n in vars(manager) if n in taken | {"_queryset_class"} and n not in _DJANGO_INSTANCE), None)
    if own:
        return f"{type(manager).__name__}().{own}"
    # `db_manager()` binds the manager to a database, or to hints Django hands its routers
    # (`router.db_for_read(model, **hints)`); a store reads the one database it was given
    if getattr(manager, "_db", None) is not None:
        return f'{type(manager).__name__}()._db = "{manager._db}"'
    if getattr(manager, "_hints", None):
        return f"{type(manager).__name__}()._hints = {manager._hints!r}"
    # the effective QuerySet class, as Django resolves it (the instance first, then the class)
    return judge(type(manager)) or judge(getattr(manager, "_queryset_class", dj.QuerySet))


def _dotted(cls) -> str:
    return f"{cls.__module__}.{cls.__qualname__}"


_PLAIN_HINT = "or declare the manager in ORM_BRIDGE['PLAIN_MANAGERS'] if it returns every row"


def _unresolved(facts: Facts):
    """The repeat a queryset value still has (none once `distinct()` is taken)."""
    return None if facts.get("distinct") else facts.get("repeats")


def _joined(*all_facts: Facts) -> Facts:
    """The facts of a value that is one of several (the branches of a conditional, the returns of a
    member), by the rules of `FACTS`."""
    found = Facts()
    for fact, rule in FACTS.items():
        values = [_unresolved(f) if fact == "repeats" else f.get(fact) for f in all_facts]
        value = next((v for v in values if v), None) if rule == "any" else all(values)
        if value:
            found[fact] = value
    return found


class _Atom:
    """One keyword lookup of a filter, resolved: on the model itself (`cond`), or across the
    relation `relation` (`inner` on the target, or None for a lookup on the relation itself)."""

    def __init__(self, key, at, cond=None, relation=None, target=None, model=None, multi=False, inner=None,
                 itself=None, nullok=False):
        self.key, self.at, self.cond = key, at, cond
        self.relation, self.target, self.model, self.multi = relation, target, model, multi
        self.inner, self.itself, self.nullok = inner, itself, nullok


class _Translator:
    def __init__(self, member, model, stack=()):
        self.member = member
        self.model = model
        self.label = model._meta.label
        self.where = f"{self.label}.{member.name}"
        self.path, self.first_line, self.source = self.read(member.func)
        self.globals = getattr(member.func, "__globals__", {})
        self.returns = returns_of(member)
        self.stack = (*stack, (self.label, member.name))
        self.scope = {}   # local name -> (type, value node)
        self.result_facts = []   # the facts of each queryset the member returns

    @staticmethod
    def read(func):
        """The path, first line and parsed source of `func`; a TranslationError if there is none."""
        code = getattr(func, "__code__", None)
        path = code.co_filename if code else "<unknown>"
        line = code.co_firstlineno if code else 0
        try:
            path = inspect.getsourcefile(func) or path
            lines, line = inspect.getsourcelines(func)
            return path, line, ast.parse(textwrap.dedent("".join(lines)))
        except (OSError, TypeError, SyntaxError) as error:
            qualname = getattr(func, "__qualname__", repr(func))
            raise TranslationError(path, line, f"source of {qualname} is not available: {error}") from error

    # --- errors -------------------------------------------------------------------------------

    def line(self, node) -> int:
        return node.lineno + self.first_line - 1

    def fail(self, node, message):
        raise TranslationError(self.path, self.line(node), message)

    def unsupported(self, node, at=None):
        self.fail(at or node, f"unsupported construct: {type(node).__name__}")

    def not_yet(self, at, entry):
        self.fail(at, f"{entry.python} is in the shared interface but not yet translated inside shared members")

    def refused(self, at, owner, name):
        self.fail(at, interface.message(owner, name, package=False))

    def reach(self, at, what, target):
        """The member uses the database here (`what`), reaching rows of `target`: refused on a
        model that is not a `SharedModel` (W001's text), and when `target` is not one (E002's)."""
        if not is_shared_model(self.model):
            raise TranslationError(self.path, self.line(at), f"{self.where} uses the database ({what}) but "
                                   f"{self.label} is not a SharedModel", check="orm_bridge.W001",
                                   where=self.where, what=what, target=self.label)
        if not is_shared_model(target):
            raise TranslationError(self.path, self.line(at), f"{self.where} reaches {target._meta.label}, which "
                                   f"is not a SharedModel ({what})", check="orm_bridge.E002",
                                   where=self.where, what=what, target=target._meta.label)

    def describe(self, node) -> str | None:
        """How the source names the value of a node: `self.note`, `self.shop.type`, `product`."""
        op = node["op"]
        if op in ("field", "member"):
            of = node.get("of")
            return f"{self.describe(of) if of else 'self'}.{node['name']}"
        if op == "related":
            return f"self.{node['name']}"
        if op == "local":
            return node["name"]
        return None

    def need_value(self, node, source, at):
        """Refuse a value that may be None where a plain value is needed."""
        t = node["type"]
        if t is NONE or _is_optional(t):
            what = self.describe(node) or (ast.unparse(source) if node["op"] == "qs_eval" else None)
            if what:
                self.fail(source, f"{what} can be None here; handle None first")
            self.unsupported(at)

    # --- the function -------------------------------------------------------------------------

    def run(self) -> dict:
        fn = self.source.body[0]
        if not isinstance(fn, ast.FunctionDef):
            self.unsupported(fn)
        args = fn.args
        if args.posonlyargs or args.vararg or args.kwonlyargs or args.kwarg or len(args.args) != 1:
            self.unsupported(args, at=fn)
        self.self_name = args.args[0].arg
        self.annotation = self.annotated(fn)
        body = fn.body
        if len(body) > 1 and isinstance(body[0], ast.Expr) and isinstance(body[0].value, ast.Constant) \
                and isinstance(body[0].value.value, str):
            body = body[1:]
        tree = self.block(body, frozenset())
        if _is_queryset(self.annotation) and self.result_facts:
            self.facts_of_result = _joined(*self.result_facts)
            # what a caller in another model needs to know of the queryset (additive key)
            tree["queryset"] = {"ordered": bool(self.facts_of_result.get("ordered")),
                                "sliced": bool(self.facts_of_result.get("sliced")),
                                "distinct": bool(self.facts_of_result.get("any_distinct")),
                                "sticky": self.facts_of_result["back"][0] if self.facts_of_result.get("back")
                                else None}
        return _strip(tree)

    def annotated(self, fn):
        return self.annotation_type(self.returns, fn.returns, fn)

    def annotation_type(self, a, node, at):
        """The tree type of an annotation `a`, whose source is `node` when it is known."""
        scalar = _scalar_of(a)
        if scalar is not None:
            return scalar
        if isinstance(a, (str, typing.ForwardRef)):
            name = a if isinstance(a, str) else a.__forward_arg__
            return self.annotation_type(self.named(name.strip(), at), None, at)
        if isinstance(a, type) and issubclass(a, dj.Model):
            return {"model": a._meta.label}
        if isinstance(a, type) and issubclass(a, dj.QuerySet):
            return {"queryset": self.queryset_model(node, at)._meta.label}
        origin, args = typing.get_origin(a), typing.get_args(a)
        if origin in (types.UnionType, typing.Union) and len(args) == 2 and type(None) in args:
            (inner,) = [x for x in args if x is not type(None)]
            t = self.annotation_type(inner, None, at)
            if _is_row(t):
                return _optional(t)
        if origin is list and len(args) == 1:
            t = self.annotation_type(args[0], None, at)
            if _base(t) in _SCALARS or _is_row(t):
                return {"list": t}
        name = a.__qualname__ if isinstance(a, type) else str(a)
        self.fail(at, f"unsupported construct: {name}")

    def queryset_model(self, node, at):
        """The model of a `QuerySet[Model]` annotation, read from its source (Django's
        `QuerySet[...]` evaluates to `QuerySet` itself)."""
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            node = ast.parse(node.value, mode="eval").body
        if isinstance(node, ast.Subscript):
            inner = node.slice
            if isinstance(inner, ast.Constant) and isinstance(inner.value, str):
                return self.named(inner.value, at)
            if isinstance(inner, (ast.Name, ast.Attribute)):
                return self.named(inner.id if isinstance(inner, ast.Name) else inner.attr, at)
        self.fail(at, 'a QuerySet annotation names its model: QuerySet[Model] or QuerySet["Model"]')

    def named(self, name: str, at):
        """The model class a name of the member's module stands for (or of the model's app)."""
        value = self.globals.get(name)
        if isinstance(value, type) and issubclass(value, dj.Model):
            return value
        try:
            return apps.get_model(self.model._meta.app_label, name)
        except LookupError:
            self.fail(at, f"{name} is not a model")

    def model_named(self, name: str):
        value = self.globals.get(name)
        return value if isinstance(value, type) and issubclass(value, dj.Model) else None

    # --- statements ---------------------------------------------------------------------------

    def block(self, statements, narrowed) -> dict:
        statement, rest = statements[0], statements[1:]
        if isinstance(statement, ast.Return):
            if rest:
                self.unsupported(rest[0])
            return self.returned(statement, narrowed)
        if isinstance(statement, ast.If):
            scope = self.scope
            test = self.condition(statement.test, narrowed, at=statement)
            yes, no = self.facts(statement.test)
            then = self.block(statement.body, narrowed | yes)
            self.scope = scope
            if statement.orelse:
                if rest:
                    self.unsupported(rest[0])
                other = self.block(statement.orelse, narrowed | no)
            elif rest:
                other = self.block(rest, narrowed | no)
            else:
                self.unsupported(statement)
            self.scope = scope
            return self.if_node(test, then, other, statement)
        if isinstance(statement, ast.Assign):
            return self.assign(statement, rest, narrowed)
        if isinstance(statement, ast.Expr) and isinstance(statement.value, ast.Call):
            self.expr(statement.value, narrowed)   # a write names itself (not yet translated)
        self.unsupported(statement)

    def assign(self, statement, rest, narrowed) -> dict:
        """`name = value`, then the rest of the block with the local in scope."""
        targets = statement.targets
        if len(targets) != 1 or not isinstance(targets[0], ast.Name):
            self.unsupported(targets[0] if len(targets) == 1 else statement)
        name = targets[0].id
        if name == self.self_name or name in self.scope:
            self.fail(statement, f"{name} is assigned twice; a local is assigned once")
        value = self.expr(statement.value, narrowed)
        if value["type"] is NONE:
            self.fail(statement, f"{name} = None: a local needs a value whose type is known")
        self.bare_manager(value, statement)
        if not rest:
            self.unsupported(statement)
        scope = self.scope
        self.scope = {**scope, name: (value["type"], value)}
        body = self.block(rest, narrowed - {"$" + name})
        self.scope = scope
        return {"op": "let", "name": name, "value": value, "body": body, "type": body["type"]}

    def bare_manager(self, node, at):
        """A related manager or `Model.objects` used as a value: Python holds a manager there."""
        if F(node).get("manager"):
            what = F(node)["manager"]
            self.fail(at, f"{what} is a manager: use {what}.all()")

    def returned(self, statement, narrowed) -> dict:
        if statement.value is None:
            node = {"op": "lit", "value": None, "type": NONE}
        else:
            node = self.expr(statement.value, narrowed)
        self.bare_manager(node, statement)
        if _is_queryset(node["type"]):
            self.consume(node)
            self.result_facts.append(Facts(F(node)))
        t, a = node["type"], self.annotation
        if t is NONE and _is_optional(a):
            _settle(node, a)
        elif not (t == a or (_is_optional(a) and t == a["optional"])):
            if node["op"] == "member" and node["kind"] == "expression" and _is_optional(t) and t["optional"] == a:
                self.fail(statement, f"{self.describe(node)} is an @expression member, read again each time: assign "
                                     "it to a local and narrow the local")
            self.fail(statement, f"returns {_show(t)} on some path but is annotated {_show(a)}")
        return node

    def if_node(self, test, then, other, at) -> dict:
        t = _unify(then["type"], other["type"])
        if t is None:
            self.unsupported(at)
        if _is_optional(t):
            _settle(then, t)
            _settle(other, t)
        node = {"op": "if", "type": t, "test": test, "then": then, "else": other}
        if _is_queryset(t):
            F(node, True).update(_joined(F(then), F(other)))
        return node

    # --- None-safety --------------------------------------------------------------------------

    def is_self(self, e) -> bool:
        return isinstance(e, ast.Name) and e.id == self.self_name and e.id not in self.scope

    def self_field_name(self, e):
        if isinstance(e, ast.Attribute) and self.is_self(e.value):
            return e.attr
        return None

    def narrow_key(self, e):
        """The key a None test of `e` narrows: a field or relation of `self` by name, a local as
        `$name`."""
        name = self.self_field_name(e)
        if name is not None:
            return name
        if isinstance(e, ast.Name) and e.id in self.scope:
            return "$" + e.id
        return None

    def facts(self, test) -> tuple[frozenset, frozenset]:
        """The fields known not to be None when `test` is true, and when it is false."""
        name = self.narrow_key(test)
        if name is not None:
            return frozenset([name]), frozenset()
        if isinstance(test, ast.Compare) and len(test.ops) == 1 and isinstance(test.ops[0], (ast.Is, ast.IsNot)):
            name = self.narrow_key(test.left)
            if name is not None:
                known = frozenset([name])
                return (known, frozenset()) if isinstance(test.ops[0], ast.IsNot) else (frozenset(), known)
        if isinstance(test, ast.UnaryOp) and isinstance(test.op, ast.Not):
            yes, no = self.facts(test.operand)
            return no, yes
        if isinstance(test, ast.BoolOp):
            facts = [self.facts(v) for v in test.values]
            if isinstance(test.op, ast.And):
                return frozenset().union(*(yes for yes, _ in facts)), frozenset()
            return frozenset(), frozenset().union(*(no for _, no in facts))
        return frozenset(), frozenset()

    # --- expressions --------------------------------------------------------------------------

    def expr(self, e, narrowed) -> dict:
        method = getattr(self, f"_{type(e).__name__}", None)
        if method is None:
            self.unsupported(e)
        return method(e, narrowed)

    def condition(self, e, narrowed, at) -> dict:
        """`e` used as a condition: a bool, or a value tested for truthiness the Python way."""
        if isinstance(e, ast.BoolOp):
            return self._BoolOp(e, narrowed, as_condition=True)
        node = self.expr(e, narrowed)
        t = node["type"]
        if t == "bool":
            return node
        if _is_queryset(t):
            self.fail(e, interface.message("QuerySet", "__bool__", package=False) + ": use exists()")
        if _is_row(_base(t)):
            if not _is_optional(t):
                self.unsupported(at)
            return {"op": "is_none", "type": "bool", "negate": True, "x": node}
        if node["op"] == "field" and "of" not in node:
            if _base(t) not in _TRUTHY:
                self.fail(e, f"unsupported construct: truthiness of {_base(t)} field self.{node['name']}")
        elif node["op"] not in ("local", "member", "field", "qs_eval") or _base(t) not in _SCALARS:
            self.unsupported(at)
        return {"op": "truthy", "type": "bool", "x": node}

    def _Constant(self, e, narrowed):
        value = e.value
        if value is None:
            return {"op": "lit", "value": None, "type": NONE}
        for python_type in (bool, int, float, str):
            if type(value) is python_type:
                return {"op": "lit", "value": value, "type": _ANNOTATIONS[python_type]}
        self.unsupported(e)

    def _Name(self, e, narrowed):
        if e.id in self.scope:
            t, value = self.scope[e.id]
            if _is_optional(t) and "$" + e.id in narrowed:
                t = t["optional"]
            node = {"op": "local", "name": e.id, "type": t}
            F(node, True).update(F(value))
            return node
        if e.id == self.self_name:
            self.unsupported(e)
        self.fail(e, f"{e.id} is not a local assigned before it is used")

    def _UnaryOp(self, e, narrowed):
        if isinstance(e.op, ast.Not):
            return {"op": "not", "type": "bool", "x": self.condition(e.operand, narrowed, at=e)}
        operand = e.operand
        if isinstance(e.op, ast.USub) and isinstance(operand, ast.Constant) and type(operand.value) in (int, float):
            return {"op": "lit", "value": -operand.value, "type": _ANNOTATIONS[type(operand.value)]}
        self.unsupported(e)

    def _Attribute(self, e, narrowed):
        if self.is_self(e.value):
            return self.self_attr(e, narrowed)
        if isinstance(e.value, ast.Name) and e.value.id not in self.scope:
            model = self.model_named(e.value.id)
            if model is not None:
                return self.manager(model, e)
        x = self.expr(e.value, narrowed)
        if _is_row(_base(x["type"])):
            self.need_value(x, e.value, e)
            return self.row_attr(x, e, narrowed)
        if not isinstance(_base(x["type"]), str):
            self.unsupported(e)
        found = _ATTRS.get((_base(x["type"]), e.attr))
        if found is None:
            self.unsupported(e)
        self.need_value(x, e.value, e)
        fn, t = found
        if fn == "file_url" and not (x["op"] == "field" and x["name"] in narrowed):
            # an empty file raises on `.url` in Python: only a truthiness test makes it safe
            if x["op"] != "field":
                self.unsupported(e)
            self.fail(e.value, f"self.{x['name']} can be empty here; check it first")
        if fn == "file_url":
            self.check_storage(e, x["name"])
        return {"op": "attr", "fn": fn, "type": t, "x": x}

    def check_storage(self, e, name):
        """Refuse `.url` unless the field's storage builds it as the Rust `media_url` does: a plain
        `FileSystemStorage` on `MEDIA_URL` (its default `location` and `base_url`)."""
        storage = self.model._meta.get_field(name).storage
        if isinstance(storage, LazyObject):   # `default_storage`
            if storage._wrapped is empty:
                storage._setup()
            storage = storage._wrapped
        cls = type(storage)
        if cls is FileSystemStorage and storage._location is None and storage._base_url is None:
            return
        own = " with its own location or base_url" if cls is FileSystemStorage else ""
        self.fail(e, f"self.{name}.url: the field is stored in {cls.__module__}.{cls.__qualname__}{own}, whose "
                     "URLs are not translated (only a plain FileSystemStorage on MEDIA_URL is); "
                     'write the member with rust="native"')

    # --- self, rows, members, relations ------------------------------------------------------

    @staticmethod
    def member_of(model, name):
        return next((m for m in members_of(model) if m.name == name), None)

    @staticmethod
    def relation(model, name):
        """`(kind, target model, Django object)` when `self.<name>` follows a relation."""
        meta = model._meta
        for rel in meta.related_objects:
            if rel.get_accessor_name() == name:
                kind = ("reverse_one_to_one" if rel.one_to_one else "many_to_many" if rel.many_to_many
                        else "reverse")
                return kind, rel.related_model, rel
        try:
            field = meta.get_field(name)
        except FieldDoesNotExist:
            return None
        if isinstance(field, ForeignObjectRel) or not field.is_relation or field.name != name:
            return None
        if field.many_to_many:
            return "many_to_many", field.related_model, field
        if field.one_to_one or field.many_to_one:
            if field.related_model is None:   # a generic relation
                return None
            return ("one_to_one" if field.one_to_one else "forward"), field.related_model, field
        return None

    def self_attr(self, e, narrowed):
        name = e.attr
        if name == "pk":
            return self.field(self.model._meta.pk.attname, e, narrowed)
        member = self.member_of(self.model, name)
        if member is not None:
            return self.member_node(self.model, member, None, e, call=False)
        relation = self.relation(self.model, name)
        if relation is not None:
            return self.relation_node(relation, name, e, narrowed)
        return self.field(name, e, narrowed)

    def relation_node(self, relation, name, e, narrowed):
        kind, target, obj = relation
        self.reach(e, f"self.{name}", target)
        label = target._meta.label
        # Django's related managers read the target's default manager, a related row its base one
        many = kind in ("reverse", "many_to_many")
        manager = target._default_manager if many else target._base_manager
        changed = self.plain(manager, e)
        if changed:
            which = "default" if many else "base"
            self.fail(e, f"self.{name} reads {label} through its {which} manager {_dotted(type(manager))}, a custom "
                         f"manager whose rows Rust does not know ({changed}): use {target.__name__}.shared.filter(...), "
                         + _PLAIN_HINT)
        if many:
            node = {"op": "queryset", "source": "relation", "relation": name, "kind": kind, "model": label,
                    "type": {"queryset": label}}
            F(node, True).update(manager=f"self.{name}", ordered=bool(target._meta.ordering))
            if kind == "many_to_many":
                # the relation from the target back to this model, through the same table
                back = obj.related_query_name() if not isinstance(obj, ForeignObjectRel) else obj.field.name
                F(node, True)["back"] = (back, f"self.{name}")
            return node
        null = kind != "reverse_one_to_one" and obj.null
        t = {"model": label}
        if null and name not in narrowed:
            t = _optional(t)
        return {"op": "related", "name": name, "kind": kind, "model": label, "null": null, "type": t}

    def row_attr(self, x, e, narrowed):
        """A field or member of a related row (or of a row in a local)."""
        model = apps.get_model(_base(x["type"])["model"])
        name = e.attr
        member = self.member_of(model, name)
        if member is not None:
            return self.member_node(model, member, x, e, call=False)
        if self.relation(model, name) is not None:
            self.fail(e, f"{self.describe(x)}.{name}: a relation of a related row is not translated")
        if name == "pk":
            name = model._meta.pk.attname
        return self.field(name, e, narrowed, model=model, of=x)

    def member_node(self, model, member, of, e, call):
        """Another `@shared` or `@expression` member, of `self` (`of` None) or of a related row."""
        label = model._meta.label
        what = f"{self.describe(of) if of else 'self'}.{member.name}"
        node = {"op": "member", "name": member.name, "kind": member.kind, "model": label}
        if member.kind == "expression":
            if call:
                self.unsupported(e)
            self.reach(e, what, model)
            t = _scalar_of(returns_of(member))
            if t is None:
                self.fail(e, f"{what}: an @expression member is read in a shared member when it is annotated "
                             "int, float, bool or str (or one of them | None)")
            return {**node, "database": "async", "of": of, "type": t}
        is_property = isinstance(inspect.getattr_static(model, member.name, None), property)
        if call and is_property:
            self.fail(e, f"{what} is a property: read it without a call")
        if not call and not is_property:
            self.fail(e, f"{what} is a method: call it, {what}()")
        if member.rust == "native":
            t = _scalar_of(returns_of(member))
            if t is None:
                self.fail(e, f"{what}: a native member is called from a shared member when it is annotated "
                             "int, float, bool or str (or one of them | None)")
            return {**node, "database": "none", "of": of, "type": t}
        if (label, member.name) in self.stack:
            self.fail(e, f"{what}: members that call each other are not translated")
        callee = _Translator(member, model, self.stack)
        used = database(callee.run())
        if used != "none":
            self.reach(e, what, model)
        found = {**node, "database": used, "of": of, "type": callee.annotation}
        if _is_queryset(callee.annotation):   # the returned queryset's facts reach the caller
            facts = getattr(callee, "facts_of_result", Facts())
            F(found, True).update({k: v for k, v in facts.items() if v})
            if facts.get("back"):
                F(found)["back"] = (facts["back"][0], f"{what} (from {facts['back'][1]})")
        return found

    def plain(self, manager, at):
        try:
            return plain_reason(manager)
        except ValueError as error:   # ORM_BRIDGE['PLAIN_MANAGERS'] names a wrong class
            self.fail(at, str(error))

    def manager(self, model, e):
        """`Model.shared` or `Model.objects`: every row of the model."""
        name = f"{e.value.id}.{e.attr}"
        if e.attr not in ("shared", "objects"):
            self.unsupported(e)
        self.reach(e, name, model)
        label = model._meta.label
        node = {"op": "queryset", "source": "manager", "model": label, "type": {"queryset": label}}
        F(node, True)["ordered"] = bool(model._meta.ordering)
        if e.attr == "objects":
            objects = model._meta.managers_map.get("objects")
            changed = self.plain(objects, e) if objects is not None else "objects"
            if changed:
                self.fail(e, f"{name} is a custom manager, whose rows Rust does not know ({changed}): "
                             f"use {e.value.id}.shared, " + _PLAIN_HINT)
            F(node)["manager"] = name
        return node

    def field(self, name, e, narrowed, model=None, of=None):
        model = model or self.model
        meta = model._meta
        here = self.describe(of) if of else "self"
        try:
            field = meta.get_field(name)
        except FieldDoesNotExist:
            field = next((f for f in meta.concrete_fields if f.attname == name), None)
            if field is None:
                self.fail(e, f"{here}.{name} is not a field of {meta.object_name}")
        owner = getattr(field, "model", None)
        if owner is not None and owner._meta.concrete_model is not meta.concrete_model:
            # multi-table inheritance: the column is in the parent's table, not in this entity
            self.fail(e, f"{here}.{name} is a field of the parent model {owner._meta.label}; "
                         "members that reach a parent row are not translated")
        column = field
        if field.is_relation:
            if getattr(field, "attname", None) != name or field.name == name:
                self.fail(e, f"{here}.{name} is a relation; members that follow a relation are not translated")
            column = field.target_field  # `self.shop_id`: the foreign key's own column
        internal = column.get_internal_type()
        t = _FIELD_TYPES.get(internal) or internal.removesuffix("Field").lower()
        if field.null and (of is not None or name not in narrowed):
            t = _optional(t)
        node = {"op": "field", "name": name, "type": t, "class": class_path(type(field))}
        if of is not None:
            node.update({"of": of, "model": meta.label})
        return node

    # --- arithmetic, logic, text --------------------------------------------------------------

    def _BinOp(self, e, narrowed):
        fn = _BIN.get(type(e.op))
        if fn is None:
            self.unsupported(e)
        left, right = self.expr(e.left, narrowed), self.expr(e.right, narrowed)
        self.need_value(left, e.left, e)
        self.need_value(right, e.right, e)
        lt, rt = left["type"], right["type"]
        if fn == "+" and lt == rt == "str":
            t = "str"
        elif lt in _NUMBERS and rt in _NUMBERS:
            t = "float" if fn == "/" or "float" in (lt, rt) else "int"
        else:
            self.unsupported(e)
        return {"op": "bin", "fn": fn, "type": t, "l": left, "r": right}

    def _Compare(self, e, narrowed):
        if len(e.ops) != 1:
            self.unsupported(e)
        op, right = e.ops[0], e.comparators[0]
        if isinstance(op, (ast.Is, ast.IsNot)):
            if not (isinstance(right, ast.Constant) and right.value is None):
                self.unsupported(e)
            x = self.expr(e.left, narrowed)
            # a file field is never None in Python (an empty one is falsy): only truthiness tests it
            if not _is_optional(x["type"]) or _base(x["type"]) == "file":
                self.unsupported(e)
            return {"op": "is_none", "type": "bool", "negate": isinstance(op, ast.IsNot), "x": x}
        fn = _CMP.get(type(op))
        if fn is None:
            self.unsupported(e)
        left, right_node = self.expr(e.left, narrowed), self.expr(right, narrowed)
        self.need_value(left, e.left, e)
        self.need_value(right_node, right, e)
        lt, rt = left["type"], right_node["type"]
        numbers = lt in _NUMBERS and rt in _NUMBERS
        same = lt == rt and (lt == "str" or (lt == "bool" and fn in ("==", "!=")))
        if not (numbers or same):
            self.unsupported(e)
        return {"op": "cmp", "fn": fn, "type": "bool", "l": left, "r": right_node}

    def _BoolOp(self, e, narrowed, as_condition=False):
        both = isinstance(e.op, ast.And)
        args = []
        for value in e.values:
            if as_condition:
                node = self.condition(value, narrowed, at=e)
            else:
                node = self.expr(value, narrowed)
                self.need_value(node, value, e)
                if node["type"] != "bool":
                    self.unsupported(e)
            args.append(node)
            yes, no = self.facts(value)
            narrowed = narrowed | (yes if both else no)
        return {"op": "bool", "fn": "and" if both else "or", "type": "bool", "args": args}

    def _IfExp(self, e, narrowed):
        test = self.condition(e.test, narrowed, at=e)
        yes, no = self.facts(e.test)
        then = self.expr(e.body, narrowed | yes)
        other = self.expr(e.orelse, narrowed | no)
        return self.if_node(test, then, other, e)

    def _JoinedStr(self, e, narrowed):
        parts = []
        for value in e.values:
            if isinstance(value, ast.Constant) and isinstance(value.value, str):
                parts.append(value.value)
                continue
            if not isinstance(value, ast.FormattedValue) or value.conversion != -1 or value.format_spec is not None:
                self.unsupported(value)
            node = self.expr(value.value, narrowed)
            self.need_value(node, value.value, value)
            if node["type"] not in _FORMATTABLE:
                self.unsupported(value)
            parts.append(node)
        return {"op": "fmt", "type": "str", "parts": parts}

    def _Call(self, e, narrowed):
        func = e.func
        if isinstance(func, ast.Name) and func.id == "list" and func.id not in self.scope:
            if len(e.args) != 1 or e.keywords:
                self.unsupported(e)
            x = self.expr(e.args[0], narrowed)
            if _is_queryset(x["type"]):
                self.bare_manager(x, e)   # Django: a manager is not iterable
                self.list_call = e
                return self.evaluate(x, "list", None)
            if isinstance(x["type"], dict) and "list" in x["type"]:
                return x
            self.unsupported(e)
        if not isinstance(func, ast.Attribute):
            self.unsupported(e)
        if self.is_self(func.value):
            if func.attr in _INSTANCE_WRITES:
                self.not_yet(e, interface.INSTANCE[func.attr])
            member = self.member_of(self.model, func.attr)
            if member is not None:
                if e.args or e.keywords:
                    self.unsupported(e)
                return self.member_node(self.model, member, None, e, call=True)
            if func.attr not in _METHODS:
                self.unsupported(e)
        x = self.expr(func.value, narrowed)
        if _is_queryset(x["type"]):
            return self.queryset_method(x, func.attr, e, narrowed)
        if _is_row(_base(x["type"])):
            if func.attr in _INSTANCE_WRITES:
                self.not_yet(e, interface.INSTANCE[func.attr])
            self.need_value(x, func.value, e)
            model = apps.get_model(_base(x["type"])["model"])
            member = self.member_of(model, func.attr)
            if member is None or e.args or e.keywords:
                self.unsupported(e)
            return self.member_node(model, member, x, e, call=True)
        if func.attr not in _METHODS or e.keywords:
            self.unsupported(e)
        t, arity = _METHODS[func.attr]
        self.need_value(x, func.value, e)
        if x["type"] != "str" or len(e.args) != arity:
            self.unsupported(e)
        args = []
        for arg in e.args:
            node = self.expr(arg, narrowed)
            self.need_value(node, arg, e)
            if node["type"] != "str":
                self.unsupported(e)
            args.append(node)
        return {"op": "call", "fn": func.attr, "type": t, "x": x, "args": args}

    # --- querysets ----------------------------------------------------------------------------

    def queryset_method(self, x, name, e, narrowed):
        if name in interface.WRITES:
            self.not_yet(e, interface.WRITES[name])
        if name.startswith("_") or interface.queryset_method(name) is None:
            self.refused(e, "QuerySet", name)
        model = apps.get_model(x["type"]["queryset"])
        if name in _LAZY:
            return self.lazy(x, name, e, model, narrowed)
        return self.evaluate(x, name, e, model=model, narrowed=narrowed)

    def chained(self, x, fn, **more) -> dict:
        node = {"op": "qs_call", "fn": fn, "qs": x, **more, "type": x["type"]}
        facts = F(node, True)
        facts.update({k: v for k, v in F(x).items() if k != "manager"})   # a method call takes the manager
        if fn == "distinct":
            facts.update(distinct=True, any_distinct=True)
        if fn == "order_by":
            facts["ordered"] = bool(more["keys"])
        elif fn == "none":
            facts["ordered"] = True   # no rows: any order
        elif fn == "slice":
            facts["sliced"] = True
        return node

    def lazy(self, x, name, e, model, narrowed):
        if F(x).get("sliced") and name in _SLICED:
            self.fail(e, _SLICED[name])
        if name in ("filter", "exclude"):
            if not e.args and not e.keywords:
                return self.chained(x, "all")
            cond, repeats = self.conditions(model, e, name, F(x).get("back"), narrowed)
            node = self.chained(x, name, cond=cond)
            if repeats and not F(node).get("repeats"):
                F(node)["repeats"] = (self.line(e), repeats)
            return node
        if name == "order_by":
            if e.keywords:
                self.unsupported(e)
            return self.chained(x, "order_by", keys=[self.ordering_key(model, key) for key in e.args])
        if e.args or e.keywords:
            if name == "distinct":
                self.fail(e, "distinct(*fields) is not in the shared interface: use distinct()")
            self.unsupported(e)
        return self.chained(x, name)

    def _Subscript(self, e, narrowed):
        x = self.expr(e.value, narrowed)
        if not _is_queryset(x["type"]):
            self.unsupported(e)
        self.bare_manager(x, e)   # Django: a manager is not subscriptable
        s = e.slice
        if not isinstance(s, ast.Slice):
            self.fail(e, f"QuerySet[{ast.unparse(s)}] is not in the shared interface: use [a:b] or first()")
        if s.step is not None:
            self.fail(e, "QuerySet[a:b:step] is not in the shared interface: use [a:b]")
        if not F(x).get("ordered"):
            # Django gives the rows in the database's order, the stores by key: the result differs
            self.fail(e, "a slice of a queryset without an order: add order_by(...) before slicing")

        def bound(b, default):
            if b is None:
                return default
            if isinstance(b, ast.Constant) and type(b.value) is int and b.value >= 0:
                return b.value
            self.fail(e, "a slice of a queryset takes literal integers from 0 up")

        return self.chained(x, "slice", start=bound(s.lower, 0), stop=bound(s.upper, None))

    def consume(self, x):
        """A queryset whose rows are read or returned: refused when Django can repeat a row that
        the stores give once (a filter across a multi-valued relation, no `distinct()`)."""
        if F(x).get("repeats") and not F(x).get("distinct"):
            line, text = F(x)["repeats"]
            raise TranslationError(self.path, line, f"{text} can repeat a row, which the stores give once: "
                                                    "add .distinct()")

    def evaluate(self, x, name, e, model=None, narrowed=frozenset()):
        model = model or apps.get_model(x["type"]["queryset"])
        label = model._meta.label
        node = {"op": "qs_eval", "fn": name, "qs": x}
        if F(x).get("sliced") and (name == "last" or (name == "get" and (e.args or e.keywords))):
            self.fail(e, _SLICED[name])
        if name in ("list", "values_list") and not F(x).get("ordered"):
            # Django's rows come in the database's order, the stores' by key: the sequences differ
            self.fail(e or self.list_call, f"{name}(...) of a queryset without an order: add order_by(...) before it")
        if name == "values_list" and F(x).get("any_distinct"):
            self.fail(e, f"values_list({e.args[0].value if e.args and isinstance(e.args[0], ast.Constant) else '...'!r}) "
                         "of a distinct() queryset is not translated: Django removes duplicate values there, the "
                         "stores give one value per row")
        if e is None:
            pass
        elif name == "get" and (e.args or e.keywords):
            cond, repeats = self.conditions(model, e, "get", F(x).get("back"), narrowed)
            node["cond"] = cond
            if repeats and not F(x).get("distinct"):
                x = {**x, "_facts": Facts({**F(x), "repeats": F(x).get("repeats") or (self.line(e), repeats)})}
        elif name == "values_list":
            node["field"], t = self.values_list(model, e)
        elif e.args or e.keywords:
            self.unsupported(e)
        self.consume(x)
        node["type"] = {"count": "int", "exists": "bool", "first": _optional({"model": label}),
                        "last": _optional({"model": label}), "get": {"model": label},
                        "list": {"list": {"model": label}}}.get(name) or {"list": t}
        return node

    def values_list(self, model, e):
        flat = [k for k in e.keywords if k.arg == "flat"]
        if len(e.args) != 1 or not isinstance(e.args[0], ast.Constant) or not isinstance(e.args[0].value, str) \
                or len(e.keywords) != 1 or not flat or not (isinstance(flat[0].value, ast.Constant)
                                                          and flat[0].value.value is True):
            self.fail(e, "only values_list(field, flat=True) is in the shared interface")
        name = e.args[0].value
        field = self.own_column(model, name, e, f"values_list({name!r})")
        kind = _value_kind(field)
        if kind is None:
            self.fail(e, f"values_list({name!r}) of a {field.get_internal_type()} is not translated")
        t = _optional(kind) if field.null else kind
        return {"field": field.attname, "model": model._meta.label, "class": class_path(type(field))}, t

    def own_column(self, model, name, at, where):
        """A column of the model's own table by name or attname (`pk` too)."""
        meta = model._meta
        if name == "pk":
            return meta.pk
        field = next((f for f in meta.concrete_fields if name in (f.attname, f.name)), None)
        if field is None or (field.is_relation and field.name == name and not field.primary_key):
            self.fail(at, f"{where}: {name} is not a column of {meta.label}")
        return field

    def ordering_key(self, model, key):
        if isinstance(key, ast.Call) and isinstance(key.func, ast.Name) and key.func.id == "Distance":
            self.fail(key, "order_by(Distance(...)) is in the shared interface but not yet translated inside "
                           "shared members")
        if not (isinstance(key, ast.Constant) and isinstance(key.value, str)):
            self.unsupported(key)
        text = key.value
        desc, name = text.startswith("-"), text.removeprefix("-")
        label = model._meta.label
        if name == "?":
            self.fail(key, "order_by('?') is not in the shared interface")
        if "__" in name:
            self.fail(key, f"order_by({text!r}): a relation path is not in the shared interface")
        member = self.member_of(model, name)
        if member is not None and member.kind == "expression":
            return {"member": name, "model": label, "desc": desc}
        meta = model._meta
        field = meta.pk if name == "pk" else next((f for f in meta.concrete_fields if name in (f.attname, f.name)), None)
        if field is None:
            self.fail(key, f"order_by({text!r}): {name} is not a column of {label}")
        if field.is_relation and field.name == name and not field.primary_key:
            self.fail(key, f"order_by({text!r}): ordering by a relation is not in the shared interface "
                           "(Django orders by the related model's ordering); order by its column")
        column = field.target_field if field.is_relation else field
        if hasattr(column, "geom_type") or column.get_internal_type() in _NOT_ORDERED:
            self.fail(key, f"order_by({text!r}): a {column.get_internal_type()} is not an ordering key of the stores")
        return {"field": field.attname, "model": label, "desc": desc}

    # --- conditions: the table "Django's lookups across a relation" of docs/queries.md ---------

    def is_q(self, func) -> bool:
        return isinstance(func, ast.Name) and func.id not in self.scope and self.globals.get(func.id) is dj.Q

    def q_tree(self, e):
        """A positional condition: `Q(...)`, `&`, `|`, `~`."""
        if isinstance(e, ast.Call) and self.is_q(e.func):
            items = [self.q_tree(a) for a in e.args]
            for kw in e.keywords:
                if kw.arg is None or kw.arg.startswith("_"):
                    self.unsupported(e)
                items.append(("atom", kw.arg, kw.value, kw))
            return ("and", items)
        if isinstance(e, ast.BinOp) and isinstance(e.op, (ast.BitAnd, ast.BitOr)):
            return ("and" if isinstance(e.op, ast.BitAnd) else "or", [self.q_tree(e.left), self.q_tree(e.right)])
        if isinstance(e, ast.UnaryOp) and isinstance(e.op, ast.Invert):
            return ("not", self.q_tree(e.operand))
        if isinstance(e, ast.BinOp) and isinstance(e.op, ast.BitXor):
            self.fail(e, "Q(...) ^ Q(...) is not in the shared interface: use &, | and ~")
        self.fail(e, "a positional condition is a Q object (Q(...), &, |, ~)")

    def conditions(self, model, call, fn, back, narrowed):
        """The condition of one `filter`, `exclude` or `get` call on `model`, and the text of the
        refusal when Django can repeat a row for it (else None)."""
        items = [self.q_tree(a) for a in call.args]
        for kw in call.keywords:
            if kw.arg is None:
                self.unsupported(call)
            items.append(("atom", kw.arg, kw.value, kw))
        root = ("and", items)
        negated = fn == "exclude"
        found = []   # (atom, negated, conjunctive)
        outer = getattr(self, "atoms", None)   # a value may hold a call with conditions of its own
        self.atoms = {}   # id of an atom of the tree -> its _Atom
        self.visit(root, model, negated, not negated, negated, back, narrowed, found, fn)
        groups = {}
        for atom, neg, conj in found:
            if atom.relation and atom.multi and not neg:
                if negated:
                    self.fail(atom.at, f"{atom.key}: a lookup across the multi-valued relation {atom.relation} under "
                                       "~ inside exclude() is not translated")
                groups.setdefault(atom.relation, []).append((atom, conj))
            if atom.relation and atom.multi and neg and atom.nullok:
                self.fail(atom.at, f"{atom.key}: {atom.relation}__<field>__isnull=True under exclude() or ~ is "
                                   "not translated")
        for relation, members in groups.items():
            if len(members) > 1:
                if not all(conj for _, conj in members):
                    self.fail(members[1][0].at, f"{members[1][0].key}: several lookups across the multi-valued "
                                                f"relation {relation} in one call, not all joined by &, are not "
                                                "translated: write them in separate calls or in one Q(...)")
                if any(a.itself for a, _ in members):
                    self.fail(members[0][0].at, f"{members[0][0].key}: a lookup on {relation} itself together with "
                                                f"other lookups across {relation} in one call is not translated")
        state = {"repeats": None, "emitted": set()}
        cond = self.emit(root, negated, groups, state, fn)
        self.atoms = outer
        return cond, state["repeats"]

    def visit(self, node, model, neg, conj, under_exclude, back, narrowed, found, fn):
        kind = node[0]
        if kind == "atom":
            _, key, value, at = node
            atom = self.atom(model, key, value, at, neg, back, narrowed)
            found.append((atom, neg, conj))
            self.atoms[id(node)] = atom
            return
        if kind == "not":
            self.visit(node[1], model, not neg, False, under_exclude, back, narrowed, found, fn)
            return
        for item in node[1]:
            self.visit(item, model, neg, conj and kind == "and", under_exclude, back, narrowed, found, fn)

    def emit(self, node, neg, groups, state, fn):
        kind = node[0]
        if kind == "not":
            inner = self.emit(node[1], not neg, groups, state, fn)
            return {"cond": "not", "arg": inner}
        if kind in ("and", "or"):
            args = []
            for item in node[1]:
                c = self.emit(item, neg, groups, state, fn)
                if c is None:
                    continue
                if c["cond"] == kind:
                    args.extend(c["args"])
                else:
                    args.append(c)
            if not args:
                return None
            return args[0] if len(args) == 1 else {"cond": kind, "args": args}
        atom = self.atoms[id(node)]
        if atom.relation is None:
            return atom.cond
        rel = {"model": atom.model, "relation": atom.relation, "target": atom.target}
        repeats = f"{fn}({atom.key}=...) across the multi-valued relation {atom.relation}"
        if atom.multi and not neg:
            members = [a for a, _ in groups[atom.relation]]
            if atom.relation in state["emitted"]:
                return None
            state["emitted"].add(atom.relation)
            if atom.itself is not None:
                if atom.itself == "empty":
                    return {"cond": "empty", **rel}
                state["repeats"] = state["repeats"] or repeats
                if atom.itself == "exists":
                    return {"cond": "exists", **rel}
                return {"cond": "via", **rel, "inner": atom.inner}
            state["repeats"] = state["repeats"] or repeats
            inners = [a.inner for a in members]
            inner = inners[0] if len(inners) == 1 else {"cond": "and", "args": inners}
            via = {"cond": "via", **rel, "inner": inner}
            if all(a.nullok for a in members):
                return {"cond": "or", "args": [via, {"cond": "empty", **rel}]}
            return via
        if atom.itself in ("empty", "exists"):
            return {"cond": atom.itself, **rel}
        via = {"cond": "via", **rel, "inner": atom.inner}
        if atom.nullok:
            return {"cond": "or", "args": [via, {"cond": "empty", **rel}]}
        return via

    def is_row_value(self, value) -> bool:
        """`self` as a lookup's value, or in its list."""
        if isinstance(value, (ast.List, ast.Tuple, ast.Set)):
            return any(self.is_row_value(v) for v in value.elts)
        return self.is_self(value)

    def row_value(self, key, value, at, target):
        """Django takes a row as a value only for a relation to its model (or to a parent of it)."""
        if not self.is_row_value(value):
            return
        if target is None or not issubclass(self.model._meta.concrete_model, target._meta.concrete_model):
            where = f"a relation to {target._meta.label}" if target is not None else "not a relation to it"
            self.fail(at, f"{key}=self: self is a {self.label}, and {key} is {where}")

    def atom(self, model, key, value, at, neg, back, narrowed) -> _Atom:
        """A keyword lookup `key=value` on `model`, resolved against the model and the interface."""
        meta = model._meta
        label = meta.label
        parts = key.split("__")
        head, rest = parts[0], parts[1:]
        if head == "pk":
            head = meta.pk.name
        member = self.member_of(model, head)
        if member is not None and member.kind == "expression":
            if len(rest) > 1:
                self.fail(at, f"{key}: an @expression member takes a lookup, not a path")
            self.reach(at, key, model)
            t = _scalar_of(returns_of(member))
            if t is None:
                self.fail(at, f"{key}: a lookup on an @expression member is translated when it is annotated int, "
                              "float, bool or str (or one of them | None)")
            lookup = self.lookup_name(rest[0] if rest else "exact", key, at)
            self.row_value(key, value, at, None)
            return _Atom(key, at, cond=self.member_cond(model, head, t, lookup, value, key, at, neg, narrowed))
        try:
            field = meta.get_field(head)
        except FieldDoesNotExist:
            field = next((f for f in meta.concrete_fields if f.attname == head), None)
        if field is None:
            self.fail(at, f"{key}: {head} is not a field of {label}")
        if not _is_relation_name(field, head):
            if len(rest) > 1:
                self.fail(at, f"{key}: {head} is not a relation")
            lookup = self.lookup_name(rest[0] if rest else "exact", key, at)
            self.row_value(key, value, at, None)
            return _Atom(key, at, cond=self.lookup_cond(model, field, lookup, value, key, at, neg, narrowed))
        target = field.related_model
        if back is not None and head == back[0]:
            self.fail(at, f"{key} follows the relation back through {back[1]}, whose join Django reuses: "
                          f"filter {model.__name__}.shared instead")
        self.reach(at, key, target)
        multi = field.one_to_many or field.many_to_many
        relation = field.get_accessor_name() if isinstance(field, ForeignObjectRel) else field.name
        base = {"relation": relation, "target": target._meta.label, "model": label, "multi": multi}
        inner_field = None
        if rest and rest[0] == "pk":
            inner_field = target._meta.pk
        elif rest:
            try:
                inner_field = target._meta.get_field(rest[0])
            except FieldDoesNotExist:
                inner_field = next((f for f in target._meta.concrete_fields if f.attname == rest[0]), None)
        if inner_field is None:
            # a lookup on the relation itself: `rel=v`, `rel__in`, `rel__isnull`
            if len(rest) > 1:
                self.fail(at, f"{key}: {rest[0]} is not a field of {target._meta.label}")
            lookup = self.lookup_name(rest[0] if rest else "exact", key, at)
            self.row_value(key, value, at, target if lookup in ("exact", "in") else None)
            if not multi and field.concrete:   # a forward key: its own column
                return _Atom(key, at, cond=self.lookup_cond(model, field, lookup, value, key, at, neg, narrowed))
            if lookup == "isnull":
                yes = self.bool_value(value, key, at)
                return _Atom(key, at, **base, itself="empty" if yes else "exists")
            if lookup not in ("exact", "in"):
                self.fail(at, f"{key}: the lookup {lookup} on the relation {head} itself is not translated")
            inner = self.lookup_cond(target, target._meta.pk, lookup, value, key, at, neg, narrowed)
            return _Atom(key, at, **base, inner=inner, itself="via")
        if len(rest) > 2 or _is_relation_name(inner_field, rest[0]):
            self.fail(at, f"{key} crosses more than one relation, which the shared interface does not")
        lookup = self.lookup_name(rest[1] if len(rest) == 2 else "exact", key, at)
        if lookup == "in" and isinstance(value, (ast.List, ast.Tuple, ast.Set)) and any(
                isinstance(v, ast.Constant) and v.value is None for v in value.elts):
            self.fail(at, f"{key}: None in an __in list across a relation is not translated")
        self.row_value(key, value, at, None)
        inner = self.lookup_cond(target, inner_field, lookup, value, key, at, False, narrowed)
        nullok = inner["cond"] == "lookup" and inner["lookup"] == "isnull" and inner["value"]["value"] is True
        return _Atom(key, at, **base, inner=inner, nullok=nullok)

    def lookup_name(self, name, key, at) -> str:
        entry = interface.lookup(name)
        if entry is None:
            self.fail(at, f"the lookup {name} ({key}) is not in the shared interface")
        if entry.kind == "geographic":
            self.not_yet(at, entry)
        return name

    def bool_value(self, value, key, at) -> bool:
        if isinstance(value, ast.Constant) and type(value.value) is bool:
            return value.value
        self.fail(at, f"{key} takes True or False")

    def check_applies(self, field, lookup, key, at):
        """A lookup that applies to the field's kind, as the support crate's `Op::applies_to`."""
        column = field.target_field if field.is_relation else field
        kind = column.get_internal_type()
        geometry = hasattr(column, "geom_type")
        if lookup in ("exact", "in"):
            ok = not geometry
        elif lookup in _TEXT_LOOKUPS:
            ok = kind in _TEXT
        elif lookup in _ORDERING_LOOKUPS:
            ok = not geometry and kind not in _NOT_ORDERED
        else:
            ok = True
        if not ok:
            self.fail(at, f"the lookup {lookup} does not apply to the field {key.split('__')[0]} ({kind}) in the "
                          "shared interface")

    def lookup_cond(self, model, field, lookup, value, key, at, neg, narrowed) -> dict:
        self.check_applies(field, lookup, key, at)
        cond = {"cond": "lookup", "model": model._meta.label, "field": field.attname,
                "class": class_path(type(field)), "lookup": lookup}
        return self.with_value(cond, _value_kind(field), field.get_internal_type(), lookup, value, key, at, neg,
                               narrowed)

    def member_cond(self, model, name, t, lookup, value, key, at, neg, narrowed) -> dict:
        base = _base(t)
        if lookup in _TEXT_LOOKUPS and base != "str" or lookup in _ORDERING_LOOKUPS and base == "bool":
            self.fail(at, f"the lookup {lookup} does not apply to the @expression member {name} ({base}) in the "
                          "shared interface")
        cond = {"cond": "member", "model": model._meta.label, "member": name, "type": t, "lookup": lookup}
        return self.with_value(cond, base, base, lookup, value, key, at, neg, narrowed)

    def with_value(self, cond, kind, internal, lookup, value, key, at, neg, narrowed) -> dict:
        """The condition with its value; `f=None` is `isnull`, `None` in an `__in` list as the
        running Django treats it (recorded in the condition)."""
        if lookup == "isnull":
            cond["value"] = {"op": "lit", "value": self.bool_value(value, key, at), "type": "bool"}
            return cond
        if kind is None:
            self.fail(at, f"{key}: a value for a {internal} is not translated (only isnull)")
        if isinstance(value, ast.Constant) and value.value is None:
            if lookup != "exact":
                self.fail(at, f"{key}=None: None is asked with __isnull=True")
            return {**cond, "lookup": "isnull", "value": {"op": "lit", "value": True, "type": "bool"}}
        if lookup == "in":
            if not isinstance(value, (ast.List, ast.Tuple, ast.Set)):
                self.fail(at, f"{key} takes a literal list of values")
            nones = [v for v in value.elts if isinstance(v, ast.Constant) and v.value is None]
            cond["value"] = [self.value(v, kind, key, at, narrowed) for v in value.elts if v not in nones]
            if not nones:
                return cond
            cond["django"] = DJANGO
            if neg and NONE_KEPT_UNDER_EXCLUDE:
                isnull = {**cond, "lookup": "isnull", "value": {"op": "lit", "value": True, "type": "bool"}}
                return isnull if not cond["value"] else {"cond": "or", "args": [cond, isnull]}
            return cond
        if lookup == "range":
            if not isinstance(value, (ast.List, ast.Tuple)) or len(value.elts) != 2:
                self.fail(at, f"{key} takes a pair of values")
            cond["value"] = [self.value(v, kind, key, at, narrowed) for v in value.elts]
            return cond
        cond["value"] = self.value(value, kind, key, at, narrowed)
        return cond

    def value(self, e, kind, key, at, narrowed) -> dict:
        """A value a lookup compares with: a literal, or a value of the translated subset of the
        same kind (a field of `self`, a local...)."""
        if isinstance(e, ast.Call) and isinstance(e.func, ast.Name) and e.func.id in interface.REFUSED:
            self.refused(e, None, e.func.id)
        if self.is_self(e):   # `shop=self`: the row's key, as Django compares it
            node = self.field(self.model._meta.pk.attname, e, narrowed)
        else:
            node = self.expr(e, narrowed)
        t = node["type"]
        if t is NONE or not isinstance(t, str):
            what = self.describe(node)
            if what and _is_optional(t):
                self.fail(e, f"{what} can be None here; handle None first")
            self.fail(e, f"{key}: give a value of the field's kind ({kind})")
        if node["op"] == "lit" and kind == "float" and t == "int":
            if float(node["value"]) != node["value"]:
                self.fail(e, f"{key}: {node['value']} is not exactly a float")
            return {"op": "lit", "value": float(node["value"]), "type": "float"}
        if t != kind:
            self.fail(e, f"{key}: a {t} value for a {kind} field")
        return node
