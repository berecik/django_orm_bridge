"""Translate the Python source of a `@shared` member into a small language-neutral expression tree.

Every node is `{"op": ..., "type": T}`. A result type T is `int`, `float`, `bool`, `str` or
`{"optional": T}`; a `field` node may also carry an opaque type (`point`, `file`, `datetime`, ...)
that only an `attr` node, a None test or (for `file`) truthiness can consume. A `field` node
also names its Django field class, as the export writes it. Anything outside the supported
subset stops with a `TranslationError` naming file and line: nothing is ever approximated.
"""

import ast
import inspect
import textwrap
import types
import typing

from django.core.exceptions import FieldDoesNotExist
from django.core.files.storage import FileSystemStorage
from django.utils.functional import LazyObject, empty

from .fields import class_path


class TranslationError(Exception):
    def __init__(self, path: str, line: int, message: str):
        super().__init__(f"{path}:{line}: {message}")
        self.path = path
        self.line = line
        self.message = message


class _NoneType:
    """The type of a bare `None` until the context (a branch or the annotation) gives it one."""

    def __repr__(self):
        return "None"


NONE = _NoneType()

_ANNOTATIONS = {int: "int", float: "float", bool: "bool", str: "str"}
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

_BIN = {ast.Add: "+", ast.Sub: "-", ast.Mult: "*", ast.Div: "/", ast.FloorDiv: "//", ast.Mod: "%"}
_CMP = {ast.Eq: "==", ast.NotEq: "!=", ast.Lt: "<", ast.LtE: "<=", ast.Gt: ">", ast.GtE: ">="}
# str method -> (result type, number of str arguments)
_METHODS = {"lower": ("str", 0), "upper": ("str", 0), "strip": ("str", 0),
            "startswith": ("bool", 1), "endswith": ("bool", 1)}
# (opaque type, Python attribute) -> (attr fn, result type)
_ATTRS = {("point", "x"): ("point_x", "float"), ("point", "y"): ("point_y", "float"),
          ("file", "url"): ("file_url", "str")}


def translate(member, model) -> dict:
    """The expression tree of `member` (a `@shared` Member), its fields resolved on `model`."""
    return _Translator(member, model).run()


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
    return isinstance(t, dict)


def _base(t):
    return t["optional"] if _is_optional(t) else t


def _show(t) -> str:
    if t is NONE:
        return "None"
    return f"{_show(t['optional'])} | None" if _is_optional(t) else t


def _unify(a, b):
    """The type of a value that is `a` on one path and `b` on the other; None if there is none."""
    if a == b:
        return a
    if a is NONE or b is NONE:
        other = b if a is NONE else a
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


class _Translator:
    def __init__(self, member, model):
        self.model = model
        self.path, self.first_line, self.source = self.read(member.func)
        self.returns = returns_of(member)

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

    def fail(self, node, message):
        raise TranslationError(self.path, node.lineno + self.first_line - 1, message)

    def unsupported(self, node, at=None):
        self.fail(at or node, f"unsupported construct: {type(node).__name__}")

    def need_value(self, node, source, at):
        """Refuse a value that may be None where a plain value is needed."""
        t = node["type"]
        if t is NONE or _is_optional(t):
            if node["op"] == "field":
                self.fail(source, f"self.{node['name']} can be None here; handle None first")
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
        return self.block(body, frozenset())

    def annotated(self, fn):
        a = self.returns
        if isinstance(a, type) and a in _ANNOTATIONS:
            return _ANNOTATIONS[a]
        args = typing.get_args(a)
        if typing.get_origin(a) in (types.UnionType, typing.Union) and len(args) == 2 and type(None) in args:
            (inner,) = [x for x in args if x is not type(None)]
            if inner in _ANNOTATIONS:
                return _optional(_ANNOTATIONS[inner])
        name = a.__qualname__ if isinstance(a, type) else str(a)
        self.fail(fn, f"unsupported construct: {name}")

    # --- statements ---------------------------------------------------------------------------

    def block(self, statements, narrowed) -> dict:
        statement, rest = statements[0], statements[1:]
        if isinstance(statement, ast.Return):
            if rest:
                self.unsupported(rest[0])
            return self.returned(statement, narrowed)
        if isinstance(statement, ast.If):
            test = self.condition(statement.test, narrowed, at=statement)
            yes, no = self.facts(statement.test)
            then = self.block(statement.body, narrowed | yes)
            if statement.orelse:
                if rest:
                    self.unsupported(rest[0])
                other = self.block(statement.orelse, narrowed | no)
            elif rest:
                other = self.block(rest, narrowed | no)
            else:
                self.unsupported(statement)
            return self.if_node(test, then, other, statement)
        self.unsupported(statement)

    def returned(self, statement, narrowed) -> dict:
        if statement.value is None:
            node = {"op": "lit", "value": None, "type": NONE}
        else:
            node = self.expr(statement.value, narrowed)
        t, a = node["type"], self.annotation
        if t is NONE and _is_optional(a):
            _settle(node, a)
        elif not (t == a or (_is_optional(a) and t == a["optional"])):
            self.fail(statement, f"returns {_show(t)} on some path but is annotated {_show(a)}")
        return node

    def if_node(self, test, then, other, at) -> dict:
        t = _unify(then["type"], other["type"])
        if t is None:
            self.unsupported(at)
        if _is_optional(t):
            _settle(then, t)
            _settle(other, t)
        return {"op": "if", "type": t, "test": test, "then": then, "else": other}

    # --- None-safety --------------------------------------------------------------------------

    def self_field_name(self, e):
        if isinstance(e, ast.Attribute) and isinstance(e.value, ast.Name) and e.value.id == self.self_name:
            return e.attr
        return None

    def facts(self, test) -> tuple[frozenset, frozenset]:
        """The fields known not to be None when `test` is true, and when it is false."""
        name = self.self_field_name(test)
        if name is not None:
            return frozenset([name]), frozenset()
        if isinstance(test, ast.Compare) and len(test.ops) == 1 and isinstance(test.ops[0], (ast.Is, ast.IsNot)):
            name = self.self_field_name(test.left)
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
        """`e` used as a condition: a bool, or a field tested for truthiness the Python way."""
        if isinstance(e, ast.BoolOp):
            return self._BoolOp(e, narrowed, as_condition=True)
        node = self.expr(e, narrowed)
        t = node["type"]
        if t == "bool":
            return node
        if node["op"] != "field":
            self.unsupported(at)
        if _base(t) not in _TRUTHY:
            self.fail(e, f"unsupported construct: truthiness of {_base(t)} field self.{node['name']}")
        return {"op": "truthy", "type": "bool", "x": node}

    def _Constant(self, e, narrowed):
        value = e.value
        if value is None:
            return {"op": "lit", "value": None, "type": NONE}
        for python_type in (bool, int, float, str):
            if type(value) is python_type:
                return {"op": "lit", "value": value, "type": _ANNOTATIONS[python_type]}
        self.unsupported(e)

    def _UnaryOp(self, e, narrowed):
        if isinstance(e.op, ast.Not):
            return {"op": "not", "type": "bool", "x": self.condition(e.operand, narrowed, at=e)}
        operand = e.operand
        if isinstance(e.op, ast.USub) and isinstance(operand, ast.Constant) and type(operand.value) in (int, float):
            return {"op": "lit", "value": -operand.value, "type": _ANNOTATIONS[type(operand.value)]}
        self.unsupported(e)

    def _Attribute(self, e, narrowed):
        if self.self_field_name(e) is not None:
            return self.field(e, narrowed)
        x = self.expr(e.value, narrowed)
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

    def field(self, e, narrowed):
        name, meta = e.attr, self.model._meta
        try:
            field = meta.get_field(name)
        except FieldDoesNotExist:
            self.fail(e, f"self.{name} is not a field of {meta.object_name}")
        owner = getattr(field, "model", None)
        if owner is not None and owner._meta.concrete_model is not meta.concrete_model:
            # multi-table inheritance: the column is in the parent's table, not in this entity
            self.fail(e, f"self.{name} is a field of the parent model {owner._meta.label}; "
                         "members that reach a parent row are not translated")
        column = field
        if field.is_relation:
            if getattr(field, "attname", None) != name or field.name == name:
                self.fail(e, f"self.{name} is a relation; members that follow a relation are not translated")
            column = field.target_field  # `self.shop_id`: the foreign key's own column
        internal = column.get_internal_type()
        t = _FIELD_TYPES.get(internal) or internal.removesuffix("Field").lower()
        if field.null and name not in narrowed:
            t = _optional(t)
        return {"op": "field", "name": name, "type": t, "class": class_path(type(field))}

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
        if not isinstance(func, ast.Attribute) or func.attr not in _METHODS or e.keywords:
            self.unsupported(e)
        t, arity = _METHODS[func.attr]
        x = self.expr(func.value, narrowed)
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
