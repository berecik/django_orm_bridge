import pytest

from django_orm_bridge.targets import TargetError, get_target
from tests.example.shop.models import Product, Shop
from tests.helpers import tree, tree_of

PY_FLOAT = "django_orm_bridge::py_float"


@pytest.fixture
def p():
    return get_target("seaorm").print_expr


def test_printer(p):
    assert p(tree_of(Shop, "lon")) == 'self.location.x().expect("point")'
    # superseded by the f-string decision: a float in an f-string prints as Python's str(float)
    assert p(tree_of(Product, "label")) == \
        f'format!("{{}} ({{}})", self.title, {PY_FLOAT}((self.price_cents as f64) / (100 as f64)))'
    assert p(tree_of(Product, "tier")) == 'if self.price_cents >= 10000 { "premium".to_string() } else { "standard".to_string() }'
    assert "self.r#type" in p({"op": "field", "name": "type", "type": {"optional": "str"}})


def test_picture_narrows_the_file_and_wraps_the_value(p):
    assert p(tree_of(Shop, "picture")) == (
        "if self.logo.as_ref().is_some_and(|v| !v.is_empty()) "
        "{ Some(django_orm_bridge::settings::media_url(self.logo.as_deref().unwrap())) } "
        "else { self.logo_url.clone() }")


def test_lat(p):
    assert p(tree_of(Shop, "lat")) == 'self.location.y().expect("point")'


# --- literals -----------------------------------------------------------------------------------


def lit(value, t):
    return {"op": "lit", "value": value, "type": t}


def test_literals(p):
    assert p(lit(-3, "int")) == "-3"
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


def test_fields_clone_what_is_not_copy(p):
    assert p({"op": "field", "name": "title", "type": "str"}) == "self.title.clone()"
    assert p({"op": "field", "name": "note", "type": {"optional": "str"}}) == "self.note.clone()"
    assert p({"op": "field", "name": "price_cents", "type": "int"}) == "self.price_cents"
    assert p({"op": "field", "name": "ratio", "type": {"optional": "float"}}) == "self.ratio"
    assert p({"op": "field", "name": "ok", "type": "bool"}) == "self.ok"


def test_a_field_named_self_stops(p):
    with pytest.raises(TargetError, match=r"no seaorm name for 'self'"):
        p({"op": "field", "name": "self", "type": "int"})


def test_an_opaque_field_as_a_value_stops(p):
    with pytest.raises(TargetError, match=r"^cannot print a value of type point"):
        p({"op": "field", "name": "location", "type": "point"})


# --- arithmetic ---------------------------------------------------------------------------------


def test_arithmetic(p):
    def add(self) -> int:
        return self.price_cents + 1 - 2 * self.price_cents

    def mixed(self) -> float:
        return self.price_cents * 1.5

    def concat(self) -> str:
        return self.title + "!" + self.title

    assert p(tree(add)) == "(self.price_cents + 1) - (2 * self.price_cents)"
    assert p(tree(mixed)) == "(self.price_cents as f64) * 1.5"
    assert p(tree(concat)) == '(self.title.clone() + "!") + self.title.as_str()'


def test_true_division_is_float(p):
    def ints(self) -> float:
        return self.price_cents / 3

    def float_by_int(self) -> float:
        return 1.5 / self.price_cents

    assert p(tree(ints)) == "(self.price_cents as f64) / (3 as f64)"
    assert p(tree(float_by_int)) == "1.5 / (self.price_cents as f64)"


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

    assert p(tree(floordiv_pos)) == "self.price_cents.div_euclid(100)"
    assert p(tree(mod_pos)) == "self.price_cents.rem_euclid(7)"
    assert p(tree(floordiv_neg)) == "django_orm_bridge::py_floordiv(self.price_cents, -100)"
    assert p(tree(mod_field)) == "django_orm_bridge::py_mod(7, self.price_cents)"
    # no parentheses around a cast that is a whole argument: rustc warns about them
    assert p(tree(float_floordiv)) == "django_orm_bridge::py_floordiv(self.price_cents as f64, 2.0)"
    assert p(tree(float_mod)) == "django_orm_bridge::py_mod(1.5, 2 as f64)"


def test_negative_literal_receiver_is_parenthesised(p):
    node = {"op": "bin", "fn": "//", "type": "int", "l": lit(-7, "int"), "r": lit(2, "int")}
    assert p(node) == "(-7).div_euclid(2)"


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

    assert p(tree(ints)) == "self.price_cents != 5"
    assert p(tree(mixed)) == "(self.price_cents as f64) < 2.5"
    assert p(tree(strings)) == 'self.title.as_str() <= "m"'
    assert p(tree(bools)) == "(self.price_cents > 1) == true"


def test_bool_and_not(p):
    def f(self) -> bool:
        return not (self.price_cents > 1 and self.price_cents < 9 or self.title == "x")

    assert p(tree(f)) == '!((self.price_cents > 1 && self.price_cents < 9) || self.title.as_str() == "x")'


# --- None and truthiness ------------------------------------------------------------------------


def test_is_none_narrows(p):
    def f(self) -> str:
        if self.note is not None:
            return self.note.upper()
        return ""

    def g(self) -> bool:
        return self.note is None or self.note.startswith("a")

    assert p(tree(f)) == ('if self.note.is_some() { self.note.as_deref().unwrap().to_uppercase() } '
                          'else { "".to_string() }')
    assert p(tree(g)) == 'self.note.is_none() || self.note.as_deref().unwrap().starts_with("a")'


def test_truthiness(p):
    def str_field(self) -> str:
        return "a" if self.title else "b"

    def not_optional_str(self) -> str:
        if not self.note:
            return "-"
        return self.note.strip()

    assert p(tree(str_field)) == 'if !self.title.is_empty() { "a".to_string() } else { "b".to_string() }'
    assert p(tree(not_optional_str)) == (
        'if !self.note.as_ref().is_some_and(|v| !v.is_empty()) { "-".to_string() } '
        "else { django_orm_bridge::py_strip(self.note.as_deref().unwrap()).to_string() }")


def truthy(t):
    return p_of({"op": "truthy", "type": "bool", "x": {"op": "field", "name": "x", "type": {"optional": t}}})


def p_of(node):
    return get_target("seaorm").print_expr(node)


def test_truthiness_of_optional_values_follows_python():
    assert truthy("str") == "self.x.as_ref().is_some_and(|v| !v.is_empty())"
    assert truthy("file") == "self.x.as_ref().is_some_and(|v| !v.is_empty())"
    assert truthy("int") == "self.x.as_ref().is_some_and(|v| *v != 0)"
    assert truthy("float") == "self.x.as_ref().is_some_and(|v| *v != 0.0)"
    assert truthy("bool") == "self.x.as_ref().is_some_and(|v| *v)"
    assert truthy("decimal") == "self.x.as_ref().is_some_and(|v| !v.is_zero())"
    assert truthy("binary") == "self.x.as_ref().is_some_and(|v| !v.is_empty())"
    for always in ("datetime", "date", "time", "uuid"):
        assert truthy(always) == "self.x.is_some()"
    for refused in ("json", "point", "duration"):
        with pytest.raises(TargetError, match=rf"^cannot print the truthiness of a {refused} value"):
            truthy(refused)


def test_narrowing_through_and(p):
    def f(self) -> bool:
        return self.note is not None and self.note.endswith(self.title.lower())

    assert p(tree(f)) == ("self.note.is_some() && "
                          "self.note.as_deref().unwrap().ends_with(self.title.to_lowercase().as_str())")


def test_narrowing_stays_in_its_branch(p):
    def f(self) -> str:
        if self.note:
            return self.note
        return self.title

    def g(self) -> str | None:
        return self.title if self.note else self.note

    assert p(tree(f)) == ("if self.note.as_ref().is_some_and(|v| !v.is_empty()) "
                          "{ self.note.clone().unwrap() } else { self.title.clone() }")
    assert p(tree(g)) == ("if self.note.as_ref().is_some_and(|v| !v.is_empty()) "
                          "{ Some(self.title.clone()) } else { self.note.clone() }")


# --- if, f-strings, calls -----------------------------------------------------------------------


def test_elif_and_none(p):
    def f(self) -> str | None:
        if self.price_cents > 100:
            return "a"
        elif self.price_cents > 10:
            return None
        else:
            return "c"

    assert p(tree(f)) == ('if self.price_cents > 100 { Some("a".to_string()) } '
                          'else if self.price_cents > 10 { None } else { Some("c".to_string()) }')


def test_if_as_operand_is_parenthesised(p):
    def f(self) -> int:
        return (1 if self.title else 2) + 3

    assert p(tree(f)) == "(if !self.title.is_empty() { 1 } else { 2 }) + 3"


def test_fstrings_print_python_text(p):
    def f(self) -> str:
        return f"{{x}} \"{self.price_cents}\" {self.price_cents > 1} {self.price_cents * 0.5} {'lit'} {self.title.upper()}"

    assert p(tree(f)) == (
        'format!("{{x}} \\"{}\\" {} {} {} {}", self.price_cents, '
        'if self.price_cents > 1 { "True" } else { "False" }, '
        f'{PY_FLOAT}((self.price_cents as f64) * 0.5), "lit", self.title.to_uppercase())')


def test_string_methods(p):
    def f(self) -> bool:
        return self.title.lower().endswith(self.title.upper()) or self.title.strip().startswith("x")

    assert p(tree(f)) == ("self.title.to_lowercase().ends_with(self.title.to_uppercase().as_str()) || "
                          'django_orm_bridge::py_strip(self.title.as_str()).to_string().starts_with("x")')


def test_file_url_of_a_file_that_is_not_optional(p):
    node = {"op": "attr", "fn": "file_url", "type": "str", "x": {"op": "field", "name": "doc", "type": "file"}}
    assert p(node) == "django_orm_bridge::settings::media_url(&self.doc)"


# --- unknown nodes stop -------------------------------------------------------------------------


@pytest.mark.parametrize("node, message", [
    ({"op": "lambda", "type": "int"}, "unknown node 'lambda'"),
    ({"op": "attr", "fn": "point_z", "type": "float", "x": {"op": "field", "name": "location", "type": "point"}},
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
