"""Print the expression tree of a `@shared` member (see `translate.py`) as one Rust expression.

The printed Rust computes what the Python computes: `//` and `%` floor like Python, `/` divides
as floats, a float in an f-string prints as Python's `str(float)`, truthiness is Python's. A
field that the tree narrowed from `T | None` to `T` is still an `Option` in Rust; the printer
follows the same narrowing facts as the translator and unwraps it there, where it is `Some`.
Anything it does not know stops with a `TargetError`.
"""

import math

from .. import TargetError
from .types import rust_name, rust_string

SUPPORT = "django_orm_bridge"

# How tightly a printed expression binds; an operand that binds less tightly than its place
# needs is parenthesised.
ATOM, UNARY, CAST, MUL, ADD, CMP, AND, OR, IF = 10, 9, 8, 7, 6, 4, 3, 2, 0

_ARITH = {"+": ADD, "-": ADD, "*": MUL, "/": MUL}
_CMP = ("==", "!=", "<", "<=", ">", ">=")
_COPY = ("int", "float", "bool")
_STRINGS = ("str", "file")
# Python truthiness of a value that is not None, as a predicate on `v: &T`; None: always true.
_TRUTHY = {"str": "!v.is_empty()", "file": "!v.is_empty()", "binary": "!v.is_empty()",
           "int": "*v != 0", "float": "*v != 0.0", "bool": "*v", "decimal": "!v.is_zero()",
           "datetime": None, "date": None, "time": None, "uuid": None}
_I64 = range(-(2**63), 2**63)


def print_expr(tree: dict) -> str:
    return _value(tree, frozenset())[0]


def _optional(t) -> bool:
    return isinstance(t, dict)


def _base(t):
    return t["optional"] if _optional(t) else t


def _wrap(printed: tuple[str, int], least: int) -> str:
    text, binds = printed
    return text if binds >= least else f"({text})"


def _narrowed(node, narrowed) -> bool:
    """A field the tree knows is not None here, which Rust still holds as an `Option`."""
    return node["op"] == "field" and not _optional(node["type"]) and node["name"] in narrowed


def _place(node) -> str:
    return f"self.{rust_name(node['name'])}"


def _facts(node) -> tuple[frozenset, frozenset]:
    """The fields known not to be None when the condition `node` is true, and when it is false."""
    op = node["op"]
    x = node.get("x")
    if op == "truthy" and x["op"] == "field" and _optional(x["type"]):
        return frozenset([x["name"]]), frozenset()
    if op == "is_none" and x["op"] == "field":
        known = frozenset([x["name"]])
        return (known, frozenset()) if node["negate"] else (frozenset(), known)
    if op == "not":
        yes, no = _facts(x)
        return no, yes
    if op == "bool":
        facts = [_facts(a) for a in node["args"]]
        if node["fn"] == "and":
            return frozenset().union(*(yes for yes, _ in facts)), frozenset()
        return frozenset(), frozenset().union(*(no for _, no in facts))
    return frozenset(), frozenset()


# --- the three ways to print a node ---------------------------------------------------------------


def _value(node, narrowed) -> tuple[str, int]:
    """An owned value of the node's type: `String` for str, `Option<T>` for `T | None`."""
    op = node["op"]
    printer = _PRINTERS.get(op)
    if printer is None:
        raise TargetError(f"unknown node '{op}'")
    return printer(node, narrowed)


def _receiver(node, narrowed) -> str:
    """A str (or file path) value to call a `str` method on, without moving or cloning it."""
    if node["op"] == "field" and node["type"] in _STRINGS:
        return f"{_place(node)}.as_deref().unwrap()" if _narrowed(node, narrowed) else _place(node)
    if node["op"] == "lit" and isinstance(node["value"], str):
        return rust_string(node["value"])
    return _wrap(_value(node, narrowed), ATOM)


def _as_str(node, narrowed) -> str:
    """A `&str` of a str node, for comparisons and arguments."""
    text = _receiver(node, narrowed)
    if node["op"] == "lit" or _narrowed(node, narrowed):
        return text
    return f"{text}.as_str()"


def _display(node, narrowed) -> str:
    """A `format!` argument whose `{}` prints what Python's f-string prints."""
    t = node["type"]
    if t == "str":
        return _receiver(node, narrowed)
    if t == "int":
        return _value(node, narrowed)[0]
    if t == "float":
        return f"{SUPPORT}::py_float({_value(node, narrowed)[0]})"
    if t == "bool":
        return f'if {_wrap(_value(node, narrowed), OR)} {{ "True" }} else {{ "False" }}'
    raise TargetError(f"cannot format a value of type {t}")


# --- nodes ----------------------------------------------------------------------------------------


def _lit(node, narrowed):
    value = node["value"]
    if value is None:
        return "None", ATOM
    if type(value) is bool:
        return ("true" if value else "false"), ATOM
    if type(value) is int:
        if value not in _I64:
            raise TargetError(f"integer literal {value} does not fit i64")
        return str(value), (UNARY if value < 0 else ATOM)
    if type(value) is float:
        if math.isnan(value):
            return "f64::NAN", ATOM
        if math.isinf(value):
            return ("f64::INFINITY" if value > 0 else "f64::NEG_INFINITY"), ATOM
        return repr(value), (UNARY if math.copysign(1, value) < 0 else ATOM)
    if type(value) is str:
        return f"{rust_string(value)}.to_string()", ATOM
    raise TargetError(f"unknown literal {value!r}")


def _field(node, narrowed):
    t = node["type"]
    base = _base(t)
    if base not in _COPY and base != "str":
        raise TargetError(f"cannot print a value of type {base}")
    place = _place(node)
    if base == "str":
        place += ".clone()"
    return (f"{place}.unwrap()" if _narrowed(node, narrowed) else place), ATOM


def _attr(node, narrowed):
    fn, x = node["fn"], node["x"]
    if fn in ("point_x", "point_y"):
        if x["op"] == "field":
            point = f"{_place(x)}.as_ref().unwrap()" if _narrowed(x, narrowed) else _place(x)
        else:
            point = _wrap(_value(x, narrowed), ATOM)
        return f'{point}.{fn[-1]}().expect("point")', ATOM
    if fn == "file_url":
        path = _receiver(x, narrowed)
        if not _narrowed(x, narrowed):
            path = f"&{path}"
        return f"{SUPPORT}::settings::media_url({path})", ATOM
    raise TargetError(f"unknown attr fn '{fn}'")


def _number(node, narrowed, as_float: bool) -> tuple[str, int]:
    printed = _value(node, narrowed)
    if as_float and node["type"] == "int":
        return f"{_wrap(printed, UNARY)} as f64", CAST
    return printed


def _bin(node, narrowed):
    fn, left, right = node["fn"], node["l"], node["r"]
    if fn not in ("+", "-", "*", "/", "//", "%"):
        raise TargetError(f"unknown bin fn '{fn}'")
    if node["type"] == "str":
        return f"{_wrap(_value(left, narrowed), UNARY)} + {_as_str(right, narrowed)}", ADD
    as_float = node["type"] == "float"
    lp, rp = _number(left, narrowed, as_float), _number(right, narrowed, as_float)
    if fn in ("//", "%"):
        # Python floors; Euclidean division agrees with it for integers and a positive divisor
        if not as_float and right["op"] == "lit" and right["value"] > 0:
            method = "div_euclid" if fn == "//" else "rem_euclid"
            return f"{_wrap(lp, ATOM)}.{method}({rp[0]})", ATOM
        helper = "py_floordiv" if fn == "//" else "py_mod"
        return f"{SUPPORT}::{helper}({lp[0]}, {rp[0]})", ATOM
    return f"{_wrap(lp, UNARY)} {fn} {_wrap(rp, UNARY)}", _ARITH[fn]


def _cmp(node, narrowed):
    fn, left, right = node["fn"], node["l"], node["r"]
    if fn not in _CMP:
        raise TargetError(f"unknown cmp fn '{fn}'")
    if left["type"] == "str":
        return f"{_as_str(left, narrowed)} {fn} {_as_str(right, narrowed)}", CMP
    as_float = "float" in (left["type"], right["type"])
    lp, rp = _number(left, narrowed, as_float), _number(right, narrowed, as_float)
    # `x as f64 < y` would read as generics, and parentheses make the grouping plain
    return f"{_wrap(lp, UNARY)} {fn} {_wrap(rp, UNARY)}", CMP


def _bool(node, narrowed):
    fn = node["fn"]
    if fn not in ("and", "or"):
        raise TargetError(f"unknown bool fn '{fn}'")
    printed = []
    for arg in node["args"]:
        printed.append(_wrap(_value(arg, narrowed), CMP))
        yes, no = _facts(arg)
        narrowed = narrowed | (yes if fn == "and" else no)
    return (" && " if fn == "and" else " || ").join(printed), (AND if fn == "and" else OR)


def _not(node, narrowed):
    return f"!{_wrap(_value(node['x'], narrowed), UNARY)}", UNARY


def _truthy(node, narrowed):
    x = node["x"]
    t = x["type"]
    base = _base(t)
    if not _optional(t):
        if base not in _STRINGS:
            raise TargetError(f"cannot print the truthiness of a {base} value")
        return f"!{_receiver(x, narrowed)}.is_empty()", UNARY
    if base not in _TRUTHY:
        raise TargetError(f"cannot print the truthiness of a {base} value")
    place = _place(x) if x["op"] == "field" else _wrap(_value(x, narrowed), ATOM)
    if _TRUTHY[base] is None:
        return f"{place}.is_some()", ATOM
    return f"{place}.as_ref().is_some_and(|v| {_TRUTHY[base]})", ATOM


def _is_none(node, narrowed):
    x = node["x"]
    place = _place(x) if x["op"] == "field" else _wrap(_value(x, narrowed), ATOM)
    return f"{place}.{'is_some' if node['negate'] else 'is_none'}()", ATOM


def _branch(node, narrowed, want) -> tuple[str, bool]:
    """A branch of an `if` as a value of the `if`'s type; whether it is printed as it is."""
    text = _value(node, narrowed)[0]
    if _optional(want) and not _optional(node["type"]):
        return f"Some({text})", False
    return text, True


def _if(node, narrowed):
    test = node["test"]
    yes, no = _facts(test)
    then, _ = _branch(node["then"], narrowed | yes, node["type"])
    other, plain = _branch(node["else"], narrowed | no, node["type"])
    tail = f"else {other}" if plain and node["else"]["op"] == "if" else f"else {{ {other} }}"
    return f"if {_wrap(_value(test, narrowed), OR)} {{ {then} }} {tail}", IF


def _fmt(node, narrowed):
    template, args = [], []
    for part in node["parts"]:
        if isinstance(part, str):
            template.append(rust_string(part, braces=True)[1:-1])
        else:
            template.append("{}")
            args.append(_display(part, narrowed))
    return f'format!("{"".join(template)}"{"".join(", " + a for a in args)})', ATOM


def _call(node, narrowed):
    fn, x, args = node["fn"], node["x"], node["args"]
    if fn in ("lower", "upper"):
        return f"{_receiver(x, narrowed)}.to_{fn}case()", ATOM
    if fn == "strip":
        return f"{SUPPORT}::py_strip({_as_str(x, narrowed)}).to_string()", ATOM
    if fn in ("startswith", "endswith"):
        method = "starts_with" if fn == "startswith" else "ends_with"
        return f"{_receiver(x, narrowed)}.{method}({_as_str(args[0], narrowed)})", ATOM
    raise TargetError(f"unknown call fn '{fn}'")


_PRINTERS = {"lit": _lit, "field": _field, "attr": _attr, "bin": _bin, "cmp": _cmp, "bool": _bool,
             "not": _not, "truthy": _truthy, "is_none": _is_none, "if": _if, "fmt": _fmt, "call": _call}
