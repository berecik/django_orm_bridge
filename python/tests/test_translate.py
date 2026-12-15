import re
from pathlib import Path

import pytest
from django.core.files.storage import FileSystemStorage, InMemoryStorage
from django.core.management import CommandError, call_command

from django_orm_bridge.export import describe
from django_orm_bridge.decorators import Member
from django_orm_bridge.translate import TranslationError, translate
from tests.example.bad.bad_models import BadProduct
from tests.example.shop.models import Product, Shop
from tests.helpers import member_desc, tree, tree_of


def refusal(func, src_model=Product):
    with pytest.raises(TranslationError) as e:
        tree(func, src_model)
    assert re.match(r".*test_translate\.py:\d+: ", str(e.value))
    return str(e.value).split(": ", 1)[1]


TITLE = "django.db.models.CharField"
NOTE = "django.db.models.TextField"


@pytest.fixture
def desc():
    return describe()


# --- the brief's cases -------------------------------------------------------------------------


def test_point_attribute():
    assert tree_of(Shop, "lon") == {"op": "attr", "fn": "point_x", "type": "float",
                                    "x": {"op": "field", "name": "location", "type": "point",
                                          "class": "django.contrib.gis.db.models.PointField"}}


def test_arithmetic_and_fstring():
    # Product.label: return f"{self.title} ({self.price_cents / 100})"
    t = tree_of(Product, "label")
    assert t["op"] == "fmt" and t["type"] == "str"
    assert t["parts"][0] == {"op": "field", "name": "title", "type": "str", "class": TITLE} and t["parts"][1] == " ("


def test_narrowing_by_truthiness_gives_optional_result():
    # Shop.picture -> str | None:  return self.logo.url if self.logo else self.logo_url
    t = tree_of(Shop, "picture")
    assert t["op"] == "if" and t["test"]["op"] == "truthy" and t["type"] == {"optional": "str"}
    assert t["then"]["fn"] == "file_url"


def test_if_else_blocks_that_return():
    # Product.tier: if self.price_cents >= 10000: return "premium" / else: return "standard"
    assert tree_of(Product, "tier")["op"] == "if"


@pytest.mark.parametrize("name, message", [
    ("bad_loop",     "unsupported construct: For"),
    ("bad_call",     "unsupported construct: Call"),            # len(self.title)
    # 0.4 follows relations, on a SharedModel only (BadProduct is not one)
    ("bad_relation", "bad.BadProduct.bad_relation uses the database (self.shop) but bad.BadProduct is not a SharedModel"),
    ("bad_none",     "self.note can be None here; handle None first"),   # return self.note.upper()
    ("bad_attr",     "self.nope is not a field of BadProduct"),
    ("bad_return",   "returns str | None on some path but is annotated str"),
])
def test_refusals_name_the_place(name, message):
    with pytest.raises(TranslationError) as e: tree_of(BadProduct, name)
    assert str(e.value).endswith(message)
    assert re.match(r".*bad_models\.py:\d+: ", str(e.value))


def test_export_stops_and_writes_nothing_on_a_refusal(tmp_path, settings):
    # a new list: `+=` would change the default settings' list in place and leak into later tests
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.bad"]   # holds BadProduct
    out = tmp_path / "models.json"
    with pytest.raises(CommandError, match="can be None here"):
        call_command("orm_bridge", "export", "--output", str(out))
    assert not out.exists()


def test_native_members_are_not_translated(desc):
    # Shop.score is @shared(rust="native") with a body the translator would refuse
    m = member_desc(desc, "shop.Shop", "score")
    assert m["rust"] == "native" and "tree" not in m


# --- every node ---------------------------------------------------------------------------------


def test_the_exported_member_carries_its_tree(desc):
    assert member_desc(desc, "shop.Product", "tier")["tree"] == tree_of(Product, "tier")
    assert "tree" not in member_desc(desc, "shop.Shop", "product_count")


def test_refusal_location_is_the_line_in_the_file():
    with pytest.raises(TranslationError) as e:
        tree_of(BadProduct, "bad_none")
    assert e.value.path.endswith("bad_models.py") and e.value.message.startswith("self.note")
    lines = Path(e.value.path).read_text(encoding="utf-8").splitlines()
    assert lines[e.value.line - 1].strip() == "return self.note.upper()"


def test_literals():
    def f(self) -> int:
        return -3

    def s(self) -> str:
        """A docstring is skipped."""
        return "a"

    def b(self) -> bool:
        return True

    def x(self) -> float:
        return 1.5

    assert tree(f) == {"op": "lit", "value": -3, "type": "int"}
    assert tree(s) == {"op": "lit", "value": "a", "type": "str"}
    assert tree(b) == {"op": "lit", "value": True, "type": "bool"}
    assert tree(x) == {"op": "lit", "value": 1.5, "type": "float"}


def test_none_literal_takes_the_optional_type():
    def f(self) -> str | None:
        if self.price_cents > 0:
            return self.title
        return None

    t = tree(f)
    assert t["type"] == {"optional": "str"}
    assert t["else"] == {"op": "lit", "value": None, "type": {"optional": "str"}}


PRICE = {"op": "field", "name": "price_cents", "type": "int", "class": "django.db.models.IntegerField"}


def test_arithmetic_keeps_python_types():
    def div(self) -> float:
        return self.price_cents / 100

    def floordiv(self) -> int:
        return self.price_cents // 100

    def mod(self) -> int:
        return self.price_cents % 7

    def mixed(self) -> float:
        return self.price_cents * 1.5 - 2

    def float_floordiv(self) -> float:
        return self.price_cents // 2.0

    assert tree(div) == {"op": "bin", "fn": "/", "type": "float", "l": PRICE,
                         "r": {"op": "lit", "value": 100, "type": "int"}}
    assert tree(floordiv)["type"] == "int" and tree(floordiv)["fn"] == "//"
    assert tree(mod)["type"] == "int" and tree(mod)["fn"] == "%"
    t = tree(mixed)
    assert (t["fn"], t["type"], t["l"]["fn"], t["l"]["type"]) == ("-", "float", "*", "float")
    assert tree(float_floordiv)["type"] == "float"


def test_plus_on_strings_is_concatenation():
    def f(self) -> str:
        return self.title + "!"

    assert tree(f) == {"op": "bin", "fn": "+", "type": "str",
                       "l": {"op": "field", "name": "title", "type": "str", "class": TITLE},
                       "r": {"op": "lit", "value": "!", "type": "str"}}


def test_comparisons():
    def eq(self) -> bool:
        return self.price_cents == 5

    def ne(self) -> bool:
        return self.price_cents != 5

    def lt(self) -> bool:
        return self.price_cents < 5

    def le(self) -> bool:
        return self.price_cents <= 5

    def gt(self) -> bool:
        return self.price_cents > 5

    def ge(self) -> bool:
        return self.price_cents >= 5

    for fn, func in {"==": eq, "!=": ne, "<": lt, "<=": le, ">": gt, ">=": ge}.items():
        assert tree(func) == {"op": "cmp", "fn": fn, "type": "bool", "l": PRICE,
                              "r": {"op": "lit", "value": 5, "type": "int"}}


def test_bool_and_not():
    def f(self) -> bool:
        return not (self.price_cents > 1 and self.price_cents < 9 or self.title == "x")

    t = tree(f)
    assert t["op"] == "not" and t["type"] == "bool"
    assert t["x"]["op"] == "bool" and t["x"]["fn"] == "or"
    assert t["x"]["args"][0]["op"] == "bool" and t["x"]["args"][0]["fn"] == "and"


def test_is_none_narrows_the_field():
    def f(self) -> str:
        if self.note is not None:
            return self.note.upper()
        return ""

    def g(self) -> str:
        if self.note is None:
            return ""
        else:
            return self.note

    t = tree(f)
    assert t["test"] == {"op": "is_none", "negate": True, "type": "bool",
                         "x": {"op": "field", "name": "note", "type": {"optional": "str"}, "class": NOTE}}
    assert t["then"] == {"op": "call", "fn": "upper", "type": "str", "args": [],
                         "x": {"op": "field", "name": "note", "type": "str", "class": NOTE}}
    assert tree(g)["test"]["negate"] is False and tree(g)["else"]["type"] == "str"


def test_narrowing_through_and_not_and_fall_through():
    def f(self) -> bool:
        return self.note is not None and self.note.startswith("a")

    def g(self) -> str:
        if not self.note:
            return "-"
        return self.note.strip()

    assert tree(f)["args"][1]["x"]["type"] == "str"
    t = tree(g)
    assert t["test"] == {"op": "not", "type": "bool",
                         "x": {"op": "truthy", "type": "bool",
                               "x": {"op": "field", "name": "note", "type": {"optional": "str"}, "class": NOTE}}}
    assert t["else"]["fn"] == "strip" and t["else"]["x"]["type"] == "str"


def test_str_is_truthy_in_conditions():
    def f(self) -> str:
        return self.title if self.title and self.price_cents > 0 else "none"

    t = tree(f)
    assert t["test"]["args"][0] == {"op": "truthy", "type": "bool",
                                    "x": {"op": "field", "name": "title", "type": "str", "class": TITLE}}


def test_elif():
    def f(self) -> str:
        if self.price_cents > 100:
            return "a"
        elif self.price_cents > 10:
            return "b"
        else:
            return "c"

    t = tree(f)
    assert t["else"]["op"] == "if" and t["else"]["else"]["value"] == "c"


def test_string_methods():
    def f(self) -> bool:
        return self.title.lower().endswith(self.title.upper()) or self.title.startswith("x")

    t = tree(f)
    ends = t["args"][0]
    assert (ends["fn"], ends["type"], ends["x"]["fn"], ends["args"][0]["fn"]) == ("endswith", "bool", "lower", "upper")
    assert t["args"][1]["fn"] == "startswith"


def test_point_y_and_file_url():
    def f(self) -> str:
        return f"{self.location.y}:{self.logo.url if self.logo is not None else ''}"

    assert tree_of(Shop, "lat")["fn"] == "point_y"
    # a file field is never None in Python, so only truthiness narrows it
    assert refusal(f, Shop) == "unsupported construct: Compare"


def test_foreign_key_column_is_a_field():
    def f(self) -> int:
        return self.shop_id + 1

    assert tree(f)["l"] == {"op": "field", "name": "shop_id", "type": "int",
                            "class": "django.db.models.ForeignKey"}


# --- refusals -----------------------------------------------------------------------------------


def test_refusals():
    def returns_float_from_int(self) -> float:
        return self.price_cents

    def returns_a_point(self) -> str:
        return self.location

    def opaque_annotation(self) -> list:
        return 1

    def unnarrowed_file(self) -> str | None:
        return self.logo.url

    def reverse_relation(self) -> int:
        return self.products

    def str_plus_int(self) -> str:
        return self.title + 1

    def bool_arithmetic(self) -> int:
        return True + 1

    def format_spec(self) -> str:
        return f"{self.price_cents:>5}"

    def other_method(self) -> str:
        return self.title.title()

    def startswith_tuple(self) -> bool:
        return self.title.startswith(("a", "b"))

    def chained(self) -> bool:
        return 1 < self.price_cents < 9

    def value_and(self) -> str:
        return self.title and "x"

    def int_condition(self) -> str:
        return "a" if self.price_cents + 1 else "b"

    def parameter(self, other) -> int:
        return 1

    def unreachable(self) -> int:
        return 1
        return 2

    def falls_off(self) -> int:
        if self.price_cents > 1:
            return 1

    def mixed_branches(self) -> str:
        return "a" if self.price_cents > 1 else 2

    def assignment(self) -> int:
        x = 1
        return x

    def none_in_fstring(self) -> str:
        return f"{self.note}"

    assert refusal(returns_float_from_int) == "returns int on some path but is annotated float"
    assert refusal(returns_a_point, Shop) == "returns point on some path but is annotated str"
    assert refusal(opaque_annotation) == "unsupported construct: list"
    assert refusal(unnarrowed_file, Shop) == "self.logo can be None here; handle None first"
    assert refusal(reverse_relation, Shop) == "self.products is a manager: use self.products.all()"
    assert refusal(str_plus_int) == "unsupported construct: BinOp"
    assert refusal(bool_arithmetic) == "unsupported construct: BinOp"
    assert refusal(format_spec) == "unsupported construct: FormattedValue"
    assert refusal(other_method) == "unsupported construct: Call"
    assert refusal(startswith_tuple) == "unsupported construct: Tuple"
    assert refusal(chained) == "unsupported construct: Compare"
    assert refusal(value_and) == "unsupported construct: BoolOp"
    assert refusal(int_condition) == "unsupported construct: IfExp"
    assert refusal(parameter) == "unsupported construct: arguments"
    assert refusal(unreachable) == "unsupported construct: Return"
    assert refusal(falls_off) == "unsupported construct: If"
    assert refusal(mixed_branches) == "unsupported construct: IfExp"
    # 0.4: a local assigned once (tests/test_translate_orm.py)
    assert tree(assignment)["op"] == "let"
    assert refusal(none_in_fstring) == "self.note can be None here; handle None first"


# --- fix round 1 --------------------------------------------------------------------------------


MANUAL = {"op": "field", "name": "manual", "type": "file", "class": "django.db.models.FileField"}


def test_file_url_needs_a_truthiness_check_even_on_a_non_null_field():
    # an empty FieldFile raises ValueError on `.url` in Python, null or not
    def guarded(self) -> str:
        return self.manual.url if self.manual else ""

    def guarded_by_not(self) -> str:
        if not self.manual:
            return ""
        return self.manual.url

    def unguarded(self) -> str:
        return self.manual.url

    t = tree(guarded, BadProduct)
    assert t["test"] == {"op": "truthy", "type": "bool", "x": MANUAL}
    assert t["then"] == {"op": "attr", "fn": "file_url", "type": "str", "x": MANUAL}
    assert tree(guarded_by_not, BadProduct)["else"]["fn"] == "file_url"
    assert refusal(unguarded, BadProduct) == "self.manual can be empty here; check it first"


def test_truthiness_of_numbers_and_bools_follows_python():
    def number(self) -> str:
        return "a" if self.price_cents else "b"

    t = tree(number)
    assert t["test"] == {"op": "truthy", "type": "bool", "x": PRICE}


def test_truthiness_is_only_for_fields_of_plain_or_file_type():
    def json_field(self) -> str:
        return "a" if self.meta else "b"

    def point_field(self) -> bool:
        return not self.location

    def datetime_field(self) -> str:
        if self.released:
            return "a"
        return "b"

    def datetime_is_none(self) -> bool:
        return self.released is not None

    def str_expression(self) -> str:
        return "a" if self.title.strip() else "b"

    assert refusal(json_field, Shop) == "unsupported construct: truthiness of json field self.meta"
    assert refusal(point_field, Shop) == "unsupported construct: truthiness of point field self.location"
    assert refusal(datetime_field, BadProduct) == (
        "unsupported construct: truthiness of datetime field self.released")
    assert tree(datetime_is_none, BadProduct)["op"] == "is_none"
    assert refusal(str_expression) == "unsupported construct: IfExp"


def test_source_problems_keep_the_location_format():
    namespace = {}
    exec(compile("def generated(self) -> int:\n    return 1\n", "<generated>", "exec"), namespace)
    with pytest.raises(TranslationError) as e:
        tree(namespace["generated"])
    assert str(e.value) == "<generated>:1: source of generated is not available: could not get source code"

    class Holder:
        def unparsable(self) -> str:
            return """a
b"""

    with pytest.raises(TranslationError) as e:
        tree(Holder.unparsable)
    assert re.match(r".*test_translate\.py:\d+: source of .*Holder\.unparsable is not available: ", str(e.value))

    with pytest.raises(TranslationError) as e:
        translate(Member(name="ghost", kind="shared", rust="generated", returns=int), Product)
    assert str(e.value).startswith("<unknown>:0: source of None is not available: ")


def test_narrowing_does_not_reach_where_it_must_not():
    def else_of_is_not_none(self) -> str:
        if self.note is not None:
            return "x"
        return self.note.upper()

    def else_of_and(self) -> str:
        if self.note is not None and self.price_cents > 0:
            return self.note
        return self.note.upper()

    def or_narrows_the_second_operand(self) -> bool:
        return self.note is None or self.note.startswith("x")

    assert refusal(else_of_is_not_none) == "self.note can be None here; handle None first"
    assert refusal(else_of_and) == "self.note can be None here; handle None first"
    assert tree(or_narrows_the_second_operand)["args"][1]["x"]["type"] == "str"


def test_more_refusals():
    def keyword_argument(self) -> bool:
        return self.title.startswith(prefix="x")

    def str_times_int(self) -> str:
        return self.title * 2

    def str_modulo(self) -> str:
        return "%s" % self.title

    def primary_key_alias(self) -> int:
        return self.pk

    assert refusal(keyword_argument) == "unsupported construct: Call"
    assert refusal(str_times_int) == "unsupported construct: BinOp"
    assert refusal(str_modulo) == "unsupported construct: BinOp"
    # 0.4: `self.pk` is the primary key's field (a value of filters such as exclude(pk=self.pk))
    assert tree(primary_key_alias) == {"op": "field", "name": "id", "type": "int", "class": "django.db.models.BigAutoField"}


@pytest.mark.parametrize(("storage", "shown"), [
    (InMemoryStorage(), "django.core.files.storage.memory.InMemoryStorage"),
    (FileSystemStorage(base_url="https://cdn.example/other/"),
     "django.core.files.storage.filesystem.FileSystemStorage with its own location or base_url"),
    (FileSystemStorage(location="/elsewhere"),
     "django.core.files.storage.filesystem.FileSystemStorage with its own location or base_url"),
])
def test_a_file_url_is_translated_only_on_the_plain_file_system_storage(monkeypatch, storage, shown):
    # Rust builds the URL as FileSystemStorage on MEDIA_URL does; any other storage would differ silently
    monkeypatch.setattr(Shop._meta.get_field("logo"), "storage", storage)
    with pytest.raises(TranslationError) as e:
        tree_of(Shop, "picture")
    assert re.match(rf".*shop/models\.py:\d+: self\.logo\.url: the field is stored in {re.escape(shown)}, whose URLs "
                    r"are not translated \(only a plain FileSystemStorage on MEDIA_URL is\); "
                    r'write the member with rust="native"$', str(e.value)), str(e.value)


def test_a_file_url_on_the_default_storage_is_translated():
    assert tree_of(Shop, "picture")["then"]["fn"] == "file_url"
