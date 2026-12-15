"""Print the expression tree of a `@shared` member (see `translate.py`) as one Rust expression.

The printed Rust computes what the Python computes: `//` and `%` floor like Python, `/` divides
as floats, a float in an f-string prints as Python's `str(float)`, truthiness is Python's.
Integers are `i64` (fields of every width are widened, literals carry the suffix), and an IP
address field is used as the text Python holds.

A member that uses the database (`translate.database`) is printed on the generated API with a
store (`print_member`, with the `Paths` of the crate): a queryset as `Model::objects(store)` or a
relation accessor of `<Model>Like` and the support crate's `QuerySet` methods, conditions on the
typed handles (`fields::TITLE.icontains("tea")`, `fields::PRODUCTS.via(...)`), a related row and an
`@expression` member through `<Model>Like`'s accessors, awaited with `?` where the member is async.
Never the concrete struct's fields, never SeaORM: the members run on any store and any
implementation of the interface.

A field is read through the model's interface (`<Model>Like`), never the struct: `self.title()`,
which gives `&str` for text, `&Geometry` for a geometry and a copy of anything `Copy` (an `Option`
of those when nullable), so the member runs on any implementation of the interface. A field that
the tree narrowed from `T | None` to `T` is still an `Option` in Rust; the printer follows the
same narrowing facts as the translator and unwraps it there, where it is `Some`. Anything it does
not know stops with a `TargetError`.
"""

import math
from dataclasses import dataclass

from .. import TargetError
from . import types
from .types import IP, class_rust, method_name, rust_string

SUPPORT = "django_orm_bridge"

# How tightly a printed expression binds; an operand that binds less tightly than its place
# needs is parenthesised.
ATOM, UNARY, CAST, MUL, ADD, CMP, AND, OR, IF = 10, 9, 8, 7, 6, 4, 3, 2, 0

_ARITH = {"+": ADD, "-": ADD, "*": MUL, "/": MUL}
_CMP = ("==", "!=", "<", "<=", ">", ">=")
_COPY = ("int", "float", "bool")
_STRINGS = ("str", "file")
# Python truthiness of a value that is not None, as a predicate on `v`, what the accessor gives.
_TRUTHY = {"str": "!v.is_empty()", "file": "!v.is_empty()", "int": "v != 0", "float": "v != 0.0", "bool": "v"}
# The Rust types the type map may give a field the tree uses as each type.
_HELD_AS = {"int": ("i16", "i32", "i64"), "float": ("f64",), "bool": ("bool",), "str": ("String", IP),
            "file": ("String",), "point": ("django_orm_bridge::Geometry",)}
_IP = IP
_I64 = range(-(2**63), 2**63)


# The crate's paths while a member that uses the database is printed (`print_member`), and the
# locals that are used at most once on every path (moved, not cloned).
_CTX = None
_MOVABLE: dict[str, bool] = {}
_UNWRAPS = False


@dataclass
class Body:
    """A member's body: its top-level `let` statements, its result expression and how tightly that
    binds, and whether it unwraps a local a None test narrowed."""
    lets: list
    expr: str
    binds: int
    unwraps: bool


def print_expr(tree: dict) -> str:
    """A member's tree as one Rust expression (its locals as a block)."""
    body = print_member(tree, None)
    if not body.lets:
        return body.expr
    return "{ " + " ".join(body.lets) + f" {body.expr} }}"


def print_member(tree: dict, ctx) -> Body:
    """A member's body. `ctx` (the crate's `Paths`) names the models, handles and accessors a member
    that uses the database needs."""
    global _CTX, _MOVABLE, _UNWRAPS
    previous = _CTX, _MOVABLE, _UNWRAPS
    _CTX, _MOVABLE, _UNWRAPS = ctx, _movable(tree), False
    try:
        lets, narrowed = [], frozenset()
        while tree["op"] == "let":
            if _inlined(tree):
                tree = tree["value"]
                break
            lets.append(f"let {_local_name(tree['name'])} = {_value(tree['value'], narrowed)[0]};")
            tree = tree["body"]
        expr, binds = _value(tree, narrowed)
        return Body(lets, expr, binds, _UNWRAPS)
    finally:
        _CTX, _MOVABLE, _UNWRAPS = previous


def _unwrapped():
    global _UNWRAPS
    _UNWRAPS = True


def _ctx():
    if _CTX is None:
        raise TargetError("a member that uses the database is printed with the crate's paths")
    return _CTX


def _uses(node, name) -> int:
    """How often the local `name` is read on the path that reads it most."""
    if isinstance(node, list):
        return sum(_uses(x, name) for x in node)
    if not isinstance(node, dict):
        return 0
    if node.get("op") == "local":
        return 1 if node["name"] == name else 0
    if node.get("op") == "if":
        return _uses(node["test"], name) + max(_uses(node["then"], name), _uses(node["else"], name))
    return sum(_uses(v, name) for k, v in node.items() if k != "type")


def _movable(tree) -> dict[str, bool]:
    found: dict[str, bool] = {}
    stack = [tree]
    while stack:
        node = stack.pop()
        if isinstance(node, dict):
            if node.get("op") == "let":
                found[node["name"]] = found.get(node["name"], True) and _uses(node["body"], node["name"]) <= 1
            stack.extend(node.values())
        elif isinstance(node, list):
            stack.extend(node)
    return found


# Python names a local may have that Rust cannot bind: the method's parameters, the prelude's
# variants (a `let` cannot shadow them) and the keywords that cannot be raw.
_RESERVED_LOCALS = frozenset(["store", "key", "Ok", "Err", "Some", "None", "self", "Self", "super", "crate"])


def _local_name(name: str) -> str:
    """A local's Rust name: a keyword raw, a name Rust reserves with `_` appended."""
    if name in _RESERVED_LOCALS:
        return f"{name}_"
    return types.rust_name(name)


def _inlined(node) -> bool:
    """A `let` whose body is just its local: the value is the result (no `let x = ...; x`)."""
    body = node["body"]
    return body["op"] == "local" and body["name"] == node["name"]


def _optional(t) -> bool:
    return isinstance(t, dict) and "optional" in t


def _base(t):
    return t["optional"] if _optional(t) else t


def _wrap(printed: tuple[str, int], least: int) -> str:
    text, binds = printed
    return text if binds >= least else f"({text})"


def _key(node) -> str | None:
    """The key a None test of the node narrows (as the translator's `narrow_key`)."""
    op = node["op"]
    if op == "field" and "of" not in node or op == "related":
        return node["name"]
    if op == "local":
        return "$" + node["name"]
    return None


def _narrowed(node, narrowed) -> bool:
    """A field the tree knows is not None here, which Rust still holds as an `Option`."""
    return node["op"] in ("field", "local") and not _optional(node["type"]) and _key(node) in narrowed


def _row(node, narrowed) -> str:
    """A reference to a row (a related row, a row in a local), to read its fields and members."""
    if node["op"] == "local":
        name = _local_name(node["name"])
        if _narrowed(node, narrowed):
            _unwrapped()
            return f"{name}.as_ref().unwrap()"
        return f"&{name}"
    return f"&{_value(node, narrowed)[0]}"


def _place(node, narrowed=frozenset()) -> str:
    """The field through the interface's accessor: `self.title()`, or a related row's through its
    model's `<Model>Like`."""
    if "of" in node:
        return f"{_ctx().like(node['model'])}::{method_name(node['name'], node['model'])}({_row(node['of'], narrowed)})"
    return f"self.{method_name(node['name'])}()"


def _raw(node, narrowed) -> str:
    """The field as Rust holds it, unwrapped where the tree narrowed it."""
    return f"{_place(node, narrowed)}.unwrap()" if _narrowed(node, narrowed) else _place(node, narrowed)


def _rust(node) -> str | None:
    """The Rust type of a field node's class; None for a foreign key column (its target's type)."""
    name = node["name"]
    if "class" not in node:
        raise TargetError(f"the field node self.{name} does not name its class")
    rust = class_rust(node["class"], name)
    base = _base(node["type"])
    if rust is not None and rust not in _HELD_AS.get(base, (rust,)):
        raise TargetError(f"self.{name}: no faithful conversion of {rust} to a Python {base}")
    return rust


def _facts(node) -> tuple[frozenset, frozenset]:
    """The fields known not to be None when the condition `node` is true, and when it is false."""
    op = node["op"]
    x = node.get("x")
    if op == "truthy" and _key(x) and _optional(x["type"]):
        return frozenset([_key(x)]), frozenset()
    if op == "is_none" and _key(x):
        known = frozenset([_key(x)])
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


def _text_field(node) -> bool:
    """A field the accessor gives as `&str` (an `Option<&str>` before it is narrowed)."""
    return node["op"] == "field" and node["type"] in _STRINGS and _rust(node) != _IP


def _text_local(node) -> bool:
    return node["op"] == "local" and _base(node["type"]) == "str"


def _receiver(node, narrowed) -> str:
    """A str (or file path) value to call a `str` method on, without moving or cloning it."""
    if _text_field(node):
        return _raw(node, narrowed)
    if _text_local(node):
        name = _local_name(node["name"])
        if _narrowed(node, narrowed):
            _unwrapped()
            return f"{name}.as_deref().unwrap()"
        return name
    if node["op"] == "lit" and isinstance(node["value"], str):
        return rust_string(node["value"])
    return _wrap(_value(node, narrowed), ATOM)


def _as_str(node, narrowed) -> str:
    """A `&str` of a str node, for comparisons and arguments."""
    text = _receiver(node, narrowed)
    if node["op"] == "lit" or _text_field(node) or _text_local(node) and _narrowed(node, narrowed):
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
        return f"{SUPPORT}::__private::py_float({_value(node, narrowed)[0]})"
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
        return f"{value}i64", (UNARY if value < 0 else ATOM)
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
    rust = _rust(node)
    if rust == _IP:   # Python holds the address as text
        if _optional(t):
            return f"{_place(node, narrowed)}.map(|v| v.ip().to_string())", ATOM
        return f"{_raw(node, narrowed)}.ip().to_string()", ATOM
    if base == "int" and rust != "i64":
        if _optional(t):
            return f"{_place(node, narrowed)}.map(i64::from)", ATOM
        return f"i64::from({_raw(node, narrowed)})", ATOM
    if base == "str":
        if _optional(t):
            return f"{_place(node, narrowed)}.map(str::to_string)", ATOM
        return f"{_raw(node, narrowed)}.to_string()", ATOM
    return _raw(node, narrowed), ATOM


def _attr(node, narrowed):
    fn, x = node["fn"], node["x"]
    if x["op"] == "field":
        _rust(x)
    if fn in ("point_x", "point_y"):
        if x["op"] == "field":
            point = _raw(x, narrowed)
        else:
            point = _wrap(_value(x, narrowed), ATOM)
        return f'{point}.{fn[-1]}().expect("point")', ATOM
    if fn == "file_url":
        path = _receiver(x, narrowed)
        if not _text_field(x):
            path = f"&{path}"
        return f"{SUPPORT}::settings::media_url({path})", ATOM
    raise TargetError(f"unknown attr fn '{fn}'")


def _number(node, narrowed, as_float: bool) -> tuple[str, int]:
    if as_float and node["type"] == "int":
        if node["op"] == "field":
            _rust(node)
            return f"{_raw(node, narrowed)} as f64", CAST
        return f"{_wrap(_value(node, narrowed), UNARY)} as f64", CAST
    return _value(node, narrowed)


def _bin(node, narrowed):
    fn, left, right = node["fn"], node["l"], node["r"]
    if fn not in ("+", "-", "*", "/", "//", "%"):
        raise TargetError(f"unknown bin fn '{fn}'")
    if node["type"] == "str":
        if fn != "+":
            raise TargetError(f"unknown str bin fn '{fn}'")
        return f"{_wrap(_value(left, narrowed), UNARY)} + {_as_str(right, narrowed)}", ADD
    as_float = node["type"] == "float"
    lp, rp = _number(left, narrowed, as_float), _number(right, narrowed, as_float)
    if fn in ("//", "%"):
        # Python floors; Euclidean division agrees with it for integers and a positive divisor
        if not as_float and right["op"] == "lit" and right["value"] > 0:
            method = "div_euclid" if fn == "//" else "rem_euclid"
            return f"{_wrap(lp, ATOM)}.{method}({rp[0]})", ATOM
        helper = "py_floordiv" if fn == "//" else "py_mod"
        return f"{SUPPORT}::__private::{helper}({lp[0]}, {rp[0]})", ATOM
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
    if x["op"] != "field" or "of" in x:
        # a value: a local, a member, a related row's field, an evaluated queryset
        if base not in _COPY and base != "str":
            raise TargetError(f"cannot print the truthiness of a {base} value")
        if _optional(t):
            inner = _TRUTHY[base]
            return f"{_wrap(_value(x, narrowed), ATOM)}.is_some_and(|v| {inner})", ATOM
        if base == "str":
            return f"!{_receiver(x, narrowed)}.is_empty()", UNARY
        if base == "bool":
            return _value(x, narrowed)
        return f"{_wrap(_value(x, narrowed), UNARY)} != {'0.0' if base == 'float' else '0'}", CMP
    if base not in _TRUTHY:
        raise TargetError(f"cannot print the truthiness of a {base} value")
    if _rust(x) == _IP:   # the text of an address is never empty
        return (f"{_place(x, narrowed)}.is_some()" if _optional(t) else "true"), ATOM
    if _optional(t):
        return f"{_place(x, narrowed)}.is_some_and(|v| {_TRUTHY[base]})", ATOM
    if base in _STRINGS:
        return f"!{_receiver(x, narrowed)}.is_empty()", UNARY
    if base == "bool":
        return _raw(x, narrowed), ATOM
    return f"{_raw(x, narrowed)} != {'0.0' if base == 'float' else '0'}", CMP


def _is_none(node, narrowed):
    x = node["x"]
    if x["op"] == "field":
        place = _place(x, narrowed)
    elif x["op"] == "local":
        place = _local_name(x["name"])
    else:
        place = _wrap(_value(x, narrowed), ATOM)
    return f"{place}.{'is_some' if node['negate'] else 'is_none'}()", ATOM


def _branch(node, narrowed, want) -> tuple[str, bool]:
    """A branch of an `if` as a value of the `if`'s type; whether it is printed as it is."""
    if node["op"] == "let":
        lets = []
        while node["op"] == "let":
            if _inlined(node):
                node = node["value"]
                break
            lets.append(f"let {_local_name(node['name'])} = {_value(node['value'], narrowed)[0]};")
            node = node["body"]
        if not lets:
            return _branch(node, narrowed, want)
        text, plain = _branch(node, narrowed, want)
        return " ".join(lets) + f" {text}", False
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
        return f"{SUPPORT}::__private::py_strip({_as_str(x, narrowed)}).to_string()", ATOM
    if fn in ("startswith", "endswith"):
        method = "starts_with" if fn == "startswith" else "ends_with"
        return f"{_receiver(x, narrowed)}.{method}({_as_str(args[0], narrowed)})", ATOM
    raise TargetError(f"unknown call fn '{fn}'")


# --- locals ---------------------------------------------------------------------------------------


def _let(node, narrowed):
    text, _ = _branch(node, narrowed, node["type"])
    return f"{{ {text} }}", ATOM


def _local(node, narrowed):
    """A local as a value: a copy of a `Copy` value, else the local itself when it is read once on
    every path, a clone when more."""
    name = _local_name(node["name"])
    t = node["type"]
    base = _base(t)
    unwrap = ".unwrap()" if _narrowed(node, narrowed) else ""
    if unwrap:
        _unwrapped()
    if base in _COPY:
        return name + unwrap, ATOM
    if not _MOVABLE.get(node["name"], False):
        name = f"{name}.clone()"
    return name + unwrap, ATOM


# --- the database: querysets, rows, members -------------------------------------------------------

_STORE = f"{SUPPORT}::StoreError"
_WIDEN = ("i16", "i32")


def _awaited(text: str) -> str:
    return f"{text}.await?"


def _queryset(node, narrowed):
    ctx = _ctx()
    if node["source"] == "relation":
        ctx.relation(ctx.label, node["relation"])
        return f"self.{method_name(node['relation'])}(store)", ATOM
    return f"{ctx.path(node['model'])}::Model::objects(store)", ATOM


def _qs_call(node, narrowed):
    qs = _wrap(_value(node["qs"], narrowed), ATOM)
    fn = node["fn"]
    if fn in ("filter", "exclude"):
        return f"{qs}.{fn}({_cond(node['cond'], narrowed)[0]})", ATOM
    if fn == "order_by":
        return f"{qs}.order_by([{', '.join(_order_key(k) for k in node['keys'])}])", ATOM
    if fn == "slice":
        stop = "None" if node["stop"] is None else f"Some({node['stop']})"
        return f"{qs}.slice({node['start']}, {stop})", ATOM
    if fn in ("all", "reverse", "distinct", "none"):
        return f"{qs}.{fn}()", ATOM
    raise TargetError(f"unknown queryset method '{fn}'")


def _order_key(key) -> str:
    ctx = _ctx()
    if "member" in key:
        handle = ctx.expression_handle(key["model"], key["member"])
    else:
        handle = ctx.field_handle(key["model"], key["field"])
    return f"{handle}.{'desc' if key['desc'] else 'asc'}()"


def _qs_eval(node, narrowed):
    qs = _wrap(_value(node["qs"], narrowed), ATOM)
    fn = node["fn"]
    if fn == "count":   # a count is never beyond i64
        return f"{_awaited(f'{qs}.count()')} as i64", CAST
    if fn in ("exists", "first", "last"):
        return _awaited(f"{qs}.{fn}()"), ATOM
    if fn == "list":
        return _awaited(f"{qs}.to_vec()"), ATOM
    if fn == "get":
        if "cond" in node:
            return _awaited(f"{qs}.get({_cond(node['cond'], narrowed)[0]})"), ATOM
        return _awaited(f"{qs}.one()"), ATOM
    if fn == "values_list":
        field = node["field"]
        ctx = _ctx()
        text = _awaited(f"{qs}.values_list({ctx.field_handle(field['model'], field['field'])})")
        rust = ctx.value_type(field["model"], field["field"])
        if rust in _WIDEN:
            if _optional(node["type"]["list"]):
                return f"{text}.into_iter().map(|v| v.map(i64::from)).collect::<Vec<Option<i64>>>()", ATOM
            return f"{text}.into_iter().map(i64::from).collect::<Vec<i64>>()", ATOM
        return text, ATOM
    raise TargetError(f"unknown evaluating method '{fn}'")


def _related(node, narrowed):
    _ctx().relation(_ctx().label, node["name"])
    text = _awaited(f"self.{method_name(node['name'])}(store)")
    if node["null"] and not _optional(node["type"]):   # narrowed: the row the test found
        text += (f".ok_or_else(|| {_STORE}::DoesNotExist {{ model: {rust_string(node['model'])}.to_owned() }})?")
    return text, ATOM


def _member(node, narrowed):
    name = method_name(node["name"], node["model"])
    of = node.get("of")
    db = node["database"]
    store = "store" if db != "none" else ""
    if of is None:
        text = f"self.{name}({store})"
    else:
        ctx = _ctx()
        owner = ctx.like(node["model"]) if node["kind"] == "expression" else ctx.shared(node["model"])
        text = f"{owner}::{name}({_row(of, narrowed)}{', ' + store if store else ''})"
    return (_awaited(text) if db == "async" else text), ATOM


# --- conditions -----------------------------------------------------------------------------------

_BAND, _BOR = 5, 4
_BUILDERS = {"exact": "exact", "in": "is_in"}
_INTS = {"i16": 16, "i32": 32, "i64": 64}


def _cond(c, narrowed) -> tuple[str, int]:
    ctx = _ctx()
    kind = c["cond"]
    if kind in ("and", "or"):
        least, sep = (_BAND, " & ") if kind == "and" else (_BOR, " | ")
        return sep.join(_wrap(_cond(a, narrowed), least) for a in c["args"]), least
    if kind == "not":
        return f"!{_wrap(_cond(c['arg'], narrowed), UNARY)}", UNARY
    if kind in ("via", "exists", "empty"):
        handle = ctx.rel_handle(c["model"], c["relation"])
        if kind == "via":
            return f"{handle}.via({_cond(c['inner'], narrowed)[0]})", ATOM
        return f"{handle}.{'exists' if kind == 'exists' else 'is_empty'}()", ATOM
    if kind == "lookup":
        handle = ctx.field_handle(c["model"], c["field"])
        rust = ctx.value_type(c["model"], c["field"])
        where = f"{c['model']}.{c['field']}"
    elif kind == "member":
        handle = ctx.expression_handle(c["model"], c["member"])
        rust = {"int": "i64", "float": "f64", "bool": "bool", "str": "String"}[_base(c["type"])]
        where = f"{c['model']}.{c['member']}"
    else:
        raise TargetError(f"unknown condition '{kind}'")
    lookup = c["lookup"]
    if lookup == "isnull":
        return f"{handle}.isnull({'true' if c['value']['value'] else 'false'})", ATOM
    if lookup == "in":
        values = [_cond_value(v, rust, where, narrowed) for v in c["value"]]
        listed = f"[{', '.join(values)}]" if values else f"Vec::<{rust}>::new()"
        return f"{handle}.is_in({listed})", ATOM
    if lookup == "range":
        low, high = (_cond_value(v, rust, where, narrowed) for v in c["value"])
        return f"{handle}.range({low}, {high})", ATOM
    return f"{handle}.{_BUILDERS.get(lookup, lookup)}({_cond_value(c['value'], rust, where, narrowed)})", ATOM


def _cond_value(node, rust: str, where: str, narrowed) -> str:
    """A value a lookup takes, of exactly the type of the field's handle (`&str` for text)."""
    op, t = node["op"], node["type"]
    if op == "lit":
        value = node["value"]
        if type(value) is int and rust in _INTS:
            bits = _INTS[rust]
            if not -(2 ** (bits - 1)) <= value < 2 ** (bits - 1):
                raise TargetError(f"{where}: {value} does not fit the field's {rust}")
            return str(value)
        if type(value) is float and rust == "f64":
            if not math.isfinite(value):
                raise TargetError(f"{where}: {value!r} is not a value of the field")
            return repr(value)
        if type(value) is bool and rust == "bool":
            return "true" if value else "false"
        if type(value) is str and rust == "String":
            return rust_string(value)
        raise TargetError(f"{where}: the value {value!r} is not of the field's type {rust}")
    if op == "field":
        own = _ctx().value_type(node.get("model") or _ctx().label, node["name"])
        if own != rust:
            raise TargetError(f"{where}: the value {node['name']} is a {own}, the field holds {rust}")
        return _raw(node, narrowed)
    wanted = {"int": "i64", "float": "f64", "bool": "bool", "str": "String"}.get(t)
    if wanted != rust:
        raise TargetError(f"{where}: a {t} value for a field of {rust}")
    if t == "str":
        return _as_str(node, narrowed)
    return _value(node, narrowed)[0]


_PRINTERS = {"lit": _lit, "field": _field, "attr": _attr, "bin": _bin, "cmp": _cmp, "bool": _bool,
             "not": _not, "truthy": _truthy, "is_none": _is_none, "if": _if, "fmt": _fmt, "call": _call,
             "let": _let, "local": _local, "queryset": _queryset, "qs_call": _qs_call, "qs_eval": _qs_eval,
             "related": _related, "member": _member}
