"""The unusual shapes of `tests/example/shapes`: each was a defect in the export or the SeaORM target.
`tests/test_e2e.py` runs the crate of these models (smoke, parity, clippy) end to end."""

import datetime
import functools
import re

import pytest
from django.contrib.gis.geos import LineString, Point
from django.db import connection, models

from django_orm_bridge.export import ExportError, _default, _relation, describe
from django_orm_bridge.targets import get_target
from django_orm_bridge.translate import TranslationError, translate
from tests.example.shapes.models import Account, Base, Child, Defaults, Place, Token
from tests.helpers import field, member, model, relation, render, tree

GEOGRAPHY_ATTRS = ['column_type = "custom(\\"geography\\")"', 'select_as = "bytea"', 'save_as = "geography"']


@pytest.fixture
def t():
    return get_target("rust")


# --- C1: constant defaults that JSON has no value for ---------------------------------------------


def default_of(model_class, name):
    return _default(model_class._meta.get_field(name), f"{model_class._meta.label}.{name}")


def test_typed_constant_defaults_are_exported_as_text_with_their_type():
    assert default_of(Defaults, "price") == {"kind": "constant", "type": "decimal", "value": "0.00"}
    assert default_of(Defaults, "day") == {"kind": "constant", "type": "date", "value": "2000-01-02"}
    assert default_of(Defaults, "moment") == {"kind": "constant", "type": "datetime",
                                              "value": "2000-01-03T04:05:06+00:00"}
    assert default_of(Defaults, "ref") == {"kind": "constant", "type": "uuid",
                                           "value": "12345678-1234-5678-1234-567812345678"}
    assert default_of(Defaults, "spot") == {"kind": "constant", "type": "point",
                                            "value": {"x": 1.5, "y": -2.25, "srid": 4326}}


def test_the_point_default_of_the_real_model_takes_the_fields_srid():
    # Point(0.0, 0.0) has no SRID; Django saves it in the field's
    assert default_of(Place, "location") == {"kind": "constant", "type": "point",
                                             "value": {"x": 0.0, "y": 0.0, "srid": 4326}}


def test_other_defaults_are_opaque_or_unknown_callables():
    def default(value):
        return _default(models.IntegerField(default=value), "x.Y.f")

    assert default(functools.partial(int, "3")) == {"kind": "callable", "path": None, "of": "functools.partial"}
    assert default(b"\x00") == {"kind": "opaque", "repr": "b'\\x00'"}
    assert default(LineString((0, 0), (1, 1), srid=4326)) == {
        "kind": "opaque", "repr": "GEOSGeometry('SRID=4326;LINESTRING (0 0, 1 1)')"}
    assert default(Point(1, 2, 3, srid=4326))["kind"] == "opaque"   # a Z coordinate: Geometry is 2D
    assert default(datetime.datetime(2000, 1, 1)) == {"kind": "constant", "type": "datetime",
                                                      "value": "2000-01-01T00:00:00"}
    assert default(datetime.time(1, 2, 3, 4)) == {"kind": "constant", "type": "time", "value": "01:02:03.000004"}


def test_a_lambda_default_still_stops():
    with pytest.raises(ExportError, match=r"^x\.Y\.f has a default that is a lambda or local function; "
                                          r"use a named function$"):
        _default(models.IntegerField(default=lambda: 1), "x.Y.f")


# --- C2: geography columns ------------------------------------------------------------------------


def test_the_real_models_location_is_a_geography_column():
    assert Place._meta.get_field("location").db_type(connection) == "geography(POINT,4326)"


def test_geography_columns(t):
    f = {"class": "django.contrib.gis.db.models.PointField", "db_type": "geography(POINT,4326)",
         "null": False, "model": "x.Y", "name": "where", "column": "where", "pk": False}
    assert t.rust_type(f) == "django_orm_bridge::Geometry"
    assert t.column_attrs(f) == GEOGRAPHY_ATTRS
    assert t.sample(f, 3) == "django_orm_bridge::Geometry::point(3.0, 3.5, 4326)"


# --- I1: members inherited from a concrete parent -------------------------------------------------


def test_a_member_that_reads_a_parents_field_is_refused():
    with pytest.raises(TranslationError) as e:
        translate(member(Base, "shout"), Child)
    assert re.match(r".*shapes/models\.py:\d+: self\.name is a field of the parent model shapes\.Base; "
                    r"members that reach a parent row are not translated$", str(e.value)), str(e.value)


def test_members_on_fields_of_an_abstract_base_are_translated():
    def username(self) -> str:
        return self.username   # a field of AbstractUser, local to Account

    assert tree(username, Account) == {"op": "field", "name": "username", "type": "str",
                                       "class": "django.db.models.CharField"}
    assert translate(member(Child, "whisper"), Child)["x"]["name"] == "extra"


# --- I3: postponed annotations --------------------------------------------------------------------


def test_postponed_annotations_are_resolved():
    assert translate(member(Place, "longitude"), Place)["type"] == "float"
    assert translate(member(Account, "handle"), Account)["type"] == {"optional": "str"}


def test_an_annotation_that_cannot_be_resolved_is_located():
    def ghost(self) -> "Nowhere":  # noqa: F821
        return 1

    with pytest.raises(TranslationError) as e:
        tree(ghost)
    assert re.match(r".*test_shapes\.py:\d+: the return annotation 'Nowhere' cannot be resolved: "
                    r"NameError: name 'Nowhere' is not defined$", str(e.value)), str(e.value)


# --- I4: samples of every geometry kind -----------------------------------------------------------


@pytest.mark.parametrize(("kind", "wkt"), [
    ("LINESTRING", "LINESTRING(2 2, 3 3)"),
    ("POLYGON", "POLYGON((2 2, 3 2, 3 3, 2 2))"),
    ("MULTIPOINT", "MULTIPOINT((2 2), (3 3))"),
    ("MULTILINESTRING", "MULTILINESTRING((2 2, 3 3))"),
    ("MULTIPOLYGON", "MULTIPOLYGON(((2 2, 3 2, 3 3, 2 2)))"),
    ("GEOMETRYCOLLECTION", "GEOMETRYCOLLECTION(POINT(2 2))"),
])
def test_a_sample_per_geometry_kind(t, kind, wkt):
    f = {"class": "django.contrib.gis.db.models.GeometryField", "db_type": f"geometry({kind},4326)",
         "null": False, "model": "x.Y", "name": "g"}
    assert t.sample(f, 2) == f'django_orm_bridge::Geometry::from_wkt("{wkt}", 4326).unwrap()'


# --- I6: a relation to a proxy model --------------------------------------------------------------


def test_a_relation_to_a_proxy_points_to_its_concrete_model():
    found = _relation(Token, Token._meta.get_field("owner"), {"shapes.Account"})
    assert (found["to"], found["to_field"], found["related_name"]) == ("shapes.Account", "id", "tokens")


# --- the whole app --------------------------------------------------------------------------------


@pytest.fixture
def desc():
    return describe()


def test_the_app_is_exported(desc):
    names = {m["name"] for m in desc["models"] if m["app"] == "shapes"}
    assert names == {"Account", "Account_groups", "Account_user_permissions", "Area", "Base", "Child", "Club", "Club_fans",
                     "Defaults", "Membership", "Mod", "Person", "Person_friends", "Place", "Profile", "Reading",
                     "Token"}
    assert relation(desc, "shapes.Token", "owner")["to"] == "shapes.Account"
    assert field(desc, "shapes.Place", "location")["db_type"] == "geography(POINT,4326)"
    assert [m["name"] for m in model(desc, "shapes.Child")["members"]] == ["shout", "whisper"]


def test_the_real_models_point_default_is_applied(desc):
    src = render(desc).always["src/generated/shapes/place.rs"]
    assert ("    if insert && model.location.is_not_set() {\n"
            "        model.location = sea_orm::ActiveValue::Set(django_orm_bridge::Geometry::point(0.0, 0.0, 4326));\n"
            "    }\n") in src
    assert 'column_type = "custom(\\"geography\\")", select_as = "bytea", save_as = "geography"' in src


def test_typed_defaults_are_applied(desc):
    src = render(desc).always["src/generated/shapes/defaults.rs"]
    for name, value in [
        ("price", '"0.00".parse::<Decimal>().unwrap()'),
        ("day", "Date::from_ymd_opt(2000, 1, 2).unwrap()"),
        ("moment", 'django_orm_bridge::types::DateTime::parse_from_rfc3339("2000-01-03T04:05:06+00:00").unwrap()'),
        ("r#ref", "Uuid::from_u128(0x12345678123456781234567812345678)"),
        ("spot", "django_orm_bridge::Geometry::point(1.5, -2.25, 4326)"),
    ]:
        assert f"        model.{name} = sea_orm::ActiveValue::Set({value});\n" in src, name
    assert "set this column yourself" not in src


def test_a_model_named_mod_gets_its_own_module(desc):
    rendered = render(desc)
    assert "src/generated/shapes/mod_.rs" in rendered.always and "src/custom/shapes/mod_.rs" in rendered.once
    assert "pub mod mod_;" in rendered.always["src/generated/shapes/mod.rs"]
    assert "    pub mod mod_ {\n        pub use crate::generated::shapes::mod_::*;\n    }\n" in rendered.always["src/lib.rs"]
