import pytest

from django_orm_bridge.targets import TargetError, get_target
from tests.example.shop.models import Product, Shop
from tests.helpers import tree, tree_of

PY_FLOAT = "django_orm_bridge::__private::py_float"
PRICE = "i64::from(self.price_cents())"   # an IntegerField (i32) widened: integers are i64
M = "django.db.models."


def fld(name, t, cls):
    return {"op": "field", "name": name, "type": t, "class": M + cls}


@pytest.fixture
def p():
    return get_target("rust").print_expr


def test_printer(p):
    # every field through the model's interface, so the member runs on any implementation of it
    assert p(tree_of(Shop, "lon")) == 'self.location().x().expect("point")'
    # superseded by the f-string decision: a float in an f-string prints as Python's str(float)
    assert p(tree_of(Product, "label")) == \
        f'format!("{{}} ({{}})", self.title(), {PY_FLOAT}((self.price_cents() as f64) / (100i64 as f64)))'
    # superseded by the integer ruling: fields widen to i64, literals are i64
    assert p(tree_of(Product, "tier")) == \
        f'if {PRICE} >= 10000i64 {{ "premium".to_string() }} else {{ "standard".to_string() }}'
    assert "self.r#type()" in p(fld("type", {"optional": "str"}, "CharField"))


def test_picture_narrows_the_file_and_wraps_the_value(p):
    assert p(tree_of(Shop, "picture")) == (
        "if self.logo().is_some_and(|v| !v.is_empty()) "
        "{ Some(django_orm_bridge::settings::media_url(self.logo().unwrap())) } "
        "else { self.logo_url().map(str::to_string) }")


def test_lat(p):
    assert p(tree_of(Shop, "lat")) == 'self.location().y().expect("point")'


# --- literals -----------------------------------------------------------------------------------


def lit(value, t):
    return {"op": "lit", "value": value, "type": t}


def test_literals(p):
    assert p(lit(-3, "int")) == "-3i64"
    assert p(lit(True, "bool")) == "true"
    assert p(lit(False, "bool")) == "false"
    assert p(lit(1.5, "float")) == "1.5"
    assert p(lit(2.0, "float")) == "2.0"
    assert p(lit(1e16, "float")) == "1e+16"
    assert p(lit(float("inf"), "float")) == "f64::INFINITY"
    assert p(lit(float("-inf"), "float")) == "f64::NEG_INFINITY"
    assert p(lit(float("nan"), "float")) == "f64::NAN"
    assert p(lit('a "q" \\ {x}\n\t\x1b‮ é', "str")) == \
        '"a \\"q\\" \\\\ {x}\\n\\t\\u{1b}\\u{202e} é".to_string()'
    assert p(lit(None, {"optional": "str"})) == "None"


def test_integer_literal_out_of_i64_stops(p):
    with pytest.raises(TargetError, match=r"^integer literal 9223372036854775808 does not fit i64"):
        p(lit(2**63, "int"))


# --- fields -------------------------------------------------------------------------------------


def test_fields_own_what_is_not_copy(p):
    # the accessor lends text (`&str`, `Option<&str>`); the value of the member owns it
    assert p(fld("title", "str", "CharField")) == "self.title().to_string()"
    assert p(fld("note", {"optional": "str"}, "TextField")) == "self.note().map(str::to_string)"
    assert p(fld("ratio", {"optional": "float"}, "FloatField")) == "self.ratio()"
    assert p(fld("ok", "bool", "BooleanField")) == "self.ok()"


def test_integer_fields_are_i64(p):
    assert p(fld("price_cents", "int", "IntegerField")) == PRICE
    assert p(fld("small", "int", "SmallIntegerField")) == "i64::from(self.small())"
    assert p(fld("id", "int", "BigAutoField")) == "self.id()"
    assert p(fld("count", {"optional": "int"}, "PositiveIntegerField")) == "self.count().map(i64::from)"
    assert p(fld("shop_id", "int", "ForeignKey")) == "i64::from(self.shop_id())"   # width of the target unknown


def test_mixed_integer_widths_meet_as_i64(p):
    def f(self) -> int:
        return self.shop_id + self.price_cents

    assert p(tree(f)) == f"i64::from(self.shop_id()) + {PRICE}"


def test_ip_addresses_are_python_text(p):
    def fstring(self) -> str:
        return f"{self.last_ip}" if self.last_ip else "-"

    def compare(self) -> bool:
        return self.last_ip is not None and self.last_ip == "10.0.0.1"

    assert p(tree(fstring, Shop)) == ('if self.last_ip().is_some() '
                                      '{ format!("{}", self.last_ip().unwrap().ip().to_string()) } '
                                      'else { "-".to_string() }')
    assert p(tree(compare, Shop)) == ('self.last_ip().is_some() && '
                                      'self.last_ip().unwrap().ip().to_string().as_str() == "10.0.0.1"')
    assert p(fld("last_ip", {"optional": "str"}, "GenericIPAddressField")) == \
        "self.last_ip().map(|v| v.ip().to_string())"
    assert p(fld("ip", "str", "GenericIPAddressField")) == "self.ip().ip().to_string()"
    truthy_ip = {"op": "truthy", "type": "bool", "x": fld("ip", "str", "GenericIPAddressField")}
    assert p(truthy_ip) == "true"


def test_a_field_held_as_another_rust_type_stops(p, settings):
    settings.ORM_BRIDGE = {"TYPES": {"rust": {M + "CharField": {"rust": "MyText", "attrs": [], "sample": "x"}}}}
    with pytest.raises(TargetError, match=r"^self\.title: no faithful conversion of MyText to a Python str"):
        p(fld("title", "str", "CharField"))


def test_a_field_node_without_class_stops(p):
    with pytest.raises(TargetError, match=r"^the field node self\.title does not name its class"):
        p({"op": "field", "name": "title", "type": "str"})


def test_a_field_named_self_stops(p):
    with pytest.raises(TargetError, match=r"no rust name for 'self'"):
        p(fld("self", "int", "BigIntegerField"))


def test_an_opaque_field_as_a_value_stops(p):
    with pytest.raises(TargetError, match=r"^cannot print a value of type point"):
        p({"op": "field", "name": "location", "type": "point", "class": "django.contrib.gis.db.models.PointField"})


# --- arithmetic ---------------------------------------------------------------------------------


def test_arithmetic(p):
    def add(self) -> int:
        return self.price_cents + 1 - 2 * self.price_cents

    def mixed(self) -> float:
        return self.price_cents * 1.5

    def concat(self) -> str:
        return self.title + "!" + self.title

    assert p(tree(add)) == f"({PRICE} + 1i64) - (2i64 * {PRICE})"
    assert p(tree(mixed)) == "(self.price_cents() as f64) * 1.5"
    assert p(tree(concat)) == '(self.title().to_string() + "!") + self.title()'


def test_true_division_is_float(p):
    def ints(self) -> float:
        return self.price_cents / 3

    def float_by_int(self) -> float:
        return 1.5 / self.price_cents

    assert p(tree(ints)) == "(self.price_cents() as f64) / (3i64 as f64)"
    assert p(tree(float_by_int)) == "1.5 / (self.price_cents() as f64)"


def test_floor_division_and_modulo_follow_python(p):
    def floordiv_pos(self) -> int:
        return self.price_cents // 100

    def mod_pos(self) -> int:
        return self.price_cents % 7

    def floordiv_neg(self) -> int:
        return self.price_cents // -100

    def mod_field(self) -> int:
        return 7 % self.price_cents

    def float_floordiv(self) -> float:
        return self.price_cents // 2.0

    def float_mod(self) -> float:
        return 1.5 % 2

    assert p(tree(floordiv_pos)) == f"{PRICE}.div_euclid(100i64)"
    assert p(tree(mod_pos)) == f"{PRICE}.rem_euclid(7i64)"
    assert p(tree(floordiv_neg)) == f"django_orm_bridge::__private::py_floordiv({PRICE}, -100i64)"
    assert p(tree(mod_field)) == f"django_orm_bridge::__private::py_mod(7i64, {PRICE})"
    # no parentheses around a cast that is a whole argument: rustc warns about them
    assert p(tree(float_floordiv)) == "django_orm_bridge::__private::py_floordiv(self.price_cents() as f64, 2.0)"
    assert p(tree(float_mod)) == "django_orm_bridge::__private::py_mod(1.5, 2i64 as f64)"


def test_literal_only_floor_division_has_a_typed_receiver(p):
    def literal(self) -> int:
        return 7 // 2

    def negative(self) -> int:
        return -7 % 2

    def grouped(self) -> int:
        return (1 + 2) // 3

    def branch(self) -> int:
        return (1 if self.title else 2) // 3

    assert p(tree(literal)) == "7i64.div_euclid(2i64)"
    assert p(tree(negative)) == "(-7i64).rem_euclid(2i64)"
    assert p(tree(grouped)) == "(1i64 + 2i64).div_euclid(3i64)"
    assert p(tree(branch)) == "(if !self.title().is_empty() { 1i64 } else { 2i64 }).div_euclid(3i64)"


def test_str_bin_other_than_plus_stops(p):
    node = {"op": "bin", "fn": "*", "type": "str", "l": lit("a", "str"), "r": lit("b", "str")}
    with pytest.raises(TargetError, match=r"^unknown str bin fn '\*'"):
        p(node)


# --- comparisons, bool, not ---------------------------------------------------------------------


def test_comparisons(p):
    def ints(self) -> bool:
        return self.price_cents != 5

    def mixed(self) -> bool:
        return self.price_cents < 2.5

    def strings(self) -> bool:
        return self.title <= "m"

    def bools(self) -> bool:
        return (self.price_cents > 1) == True  # noqa: E712

    assert p(tree(ints)) == f"{PRICE} != 5i64"
    assert p(tree(mixed)) == "(self.price_cents() as f64) < 2.5"
    assert p(tree(strings)) == 'self.title() <= "m"'
    assert p(tree(bools)) == f"({PRICE} > 1i64) == true"


def test_bool_and_not(p):
    def f(self) -> bool:
        return not (self.price_cents > 1 and self.price_cents < 9 or self.title == "x")

    assert p(tree(f)) == f'!(({PRICE} > 1i64 && {PRICE} < 9i64) || self.title() == "x")'


# --- None and truthiness ------------------------------------------------------------------------


def test_is_none_narrows(p):
    def f(self) -> str:
        if self.note is not None:
            return self.note.upper()
        return ""

    def g(self) -> bool:
        return self.note is None or self.note.startswith("a")

    assert p(tree(f)) == ('if self.note().is_some() { self.note().unwrap().to_uppercase() } '
                          'else { "".to_string() }')
    assert p(tree(g)) == 'self.note().is_none() || self.note().unwrap().starts_with("a")'


def test_truthiness(p):
    def str_field(self) -> str:
        return "a" if self.title else "b"

    def not_optional_str(self) -> str:
        if not self.note:
            return "-"
        return self.note.strip()

    assert p(tree(str_field)) == 'if !self.title().is_empty() { "a".to_string() } else { "b".to_string() }'
    assert p(tree(not_optional_str)) == (
        'if !self.note().is_some_and(|v| !v.is_empty()) { "-".to_string() } '
        "else { django_orm_bridge::__private::py_strip(self.note().unwrap()).to_string() }")


_CLASSES = {"str": "CharField", "file": "FileField", "int": "IntegerField", "float": "FloatField",
            "bool": "BooleanField", "json": "JSONField", "datetime": "DateTimeField"}


def truthy(t, optional=True):
    x = fld("x", {"optional": t} if optional else t, _CLASSES[t])
    return get_target("rust").print_expr({"op": "truthy", "type": "bool", "x": x})


def test_truthiness_follows_python():
    # the accessor gives `Option<&str>` for text and a copy of a number or a bool
    assert truthy("str") == "self.x().is_some_and(|v| !v.is_empty())"
    assert truthy("file") == "self.x().is_some_and(|v| !v.is_empty())"
    assert truthy("int") == "self.x().is_some_and(|v| v != 0)"
    assert truthy("float") == "self.x().is_some_and(|v| v != 0.0)"
    assert truthy("bool") == "self.x().is_some_and(|v| v)"
    assert truthy("str", optional=False) == "!self.x().is_empty()"
    assert truthy("file", optional=False) == "!self.x().is_empty()"
    assert truthy("int", optional=False) == "self.x() != 0"
    assert truthy("float", optional=False) == "self.x() != 0.0"
    assert truthy("bool", optional=False) == "self.x()"
    for refused in ("json", "datetime"):
        with pytest.raises(TargetError, match=rf"^cannot print the truthiness of a {refused} value"):
            truthy(refused)


def test_truthiness_of_a_non_null_int(p):
    def f(self) -> str:
        return "paid" if self.price_cents else "free"

    assert p(tree(f)) == 'if self.price_cents() != 0 { "paid".to_string() } else { "free".to_string() }'


def test_url_of_a_non_null_file_checked_by_truthiness(p):
    doc = fld("doc", "file", "FileField")
    node = {"op": "if", "type": {"optional": "str"},
            "test": {"op": "truthy", "type": "bool", "x": doc},
            "then": {"op": "attr", "fn": "file_url", "type": "str", "x": doc},
            "else": lit(None, {"optional": "str"})}
    assert p(node) == ("if !self.doc().is_empty() { Some(django_orm_bridge::settings::media_url(self.doc())) } "
                       "else { None }")


def test_narrowing_through_and(p):
    def f(self) -> bool:
        return self.note is not None and self.note.endswith(self.title.lower())

    assert p(tree(f)) == ("self.note().is_some() && "
                          "self.note().unwrap().ends_with(self.title().to_lowercase().as_str())")


def test_narrowing_stays_in_its_branch(p):
    def f(self) -> str:
        if self.note:
            return self.note
        return self.title

    def g(self) -> str | None:
        return self.title if self.note else self.note

    assert p(tree(f)) == ("if self.note().is_some_and(|v| !v.is_empty()) "
                          "{ self.note().unwrap().to_string() } else { self.title().to_string() }")
    assert p(tree(g)) == ("if self.note().is_some_and(|v| !v.is_empty()) "
                          "{ Some(self.title().to_string()) } else { self.note().map(str::to_string) }")


# --- if, f-strings, calls -----------------------------------------------------------------------


def test_elif_and_none(p):
    def f(self) -> str | None:
        if self.price_cents > 100:
            return "a"
        elif self.price_cents > 10:
            return None
        else:
            return "c"

    assert p(tree(f)) == (f'if {PRICE} > 100i64 {{ Some("a".to_string()) }} '
                          f'else if {PRICE} > 10i64 {{ None }} else {{ Some("c".to_string()) }}')


def test_if_as_operand_is_parenthesised(p):
    def f(self) -> int:
        return (1 if self.title else 2) + 3

    assert p(tree(f)) == "(if !self.title().is_empty() { 1i64 } else { 2i64 }) + 3i64"


def test_fstrings_print_python_text(p):
    def f(self) -> str:
        return f"{{x}} \"{self.price_cents}\" {self.price_cents > 1} {self.price_cents * 0.5} {'lit'} {self.title.upper()}"

    assert p(tree(f)) == (
        f'format!("{{{{x}}}} \\"{{}}\\" {{}} {{}} {{}} {{}}", {PRICE}, '
        f'if {PRICE} > 1i64 {{ "True" }} else {{ "False" }}, '
        f'{PY_FLOAT}((self.price_cents() as f64) * 0.5), "lit", self.title().to_uppercase())')


def test_string_methods(p):
    def f(self) -> bool:
        return self.title.lower().endswith(self.title.upper()) or self.title.strip().startswith("x")

    assert p(tree(f)) == ("self.title().to_lowercase().ends_with(self.title().to_uppercase().as_str()) || "
                          'django_orm_bridge::__private::py_strip(self.title()).to_string().starts_with("x")')


# --- unknown nodes stop -------------------------------------------------------------------------


@pytest.mark.parametrize("node, message", [
    ({"op": "lambda", "type": "int"}, "unknown node 'lambda'"),
    ({"op": "attr", "fn": "point_z", "type": "float",
      "x": {"op": "field", "name": "location", "type": "point", "class": "django.contrib.gis.db.models.PointField"}},
     "unknown attr fn 'point_z'"),
    ({"op": "call", "fn": "title", "type": "str", "x": lit("a", "str"), "args": []}, "unknown call fn 'title'"),
    ({"op": "bin", "fn": "**", "type": "int", "l": lit(1, "int"), "r": lit(2, "int")}, "unknown bin fn '\\*\\*'"),
    ({"op": "cmp", "fn": "in", "type": "bool", "l": lit(1, "int"), "r": lit(2, "int")}, "unknown cmp fn 'in'"),
    ({"op": "bool", "fn": "xor", "type": "bool", "args": []}, "unknown bool fn 'xor'"),
    ({"op": "lit", "value": [1], "type": "int"}, "unknown literal \\[1\\]"),
])
def test_unknown_nodes_stop(p, node, message):
    with pytest.raises(TargetError, match=f"^{message}"):
        p(node)
