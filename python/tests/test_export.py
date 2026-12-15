import json
import re
import typing
from types import SimpleNamespace

import django
import pytest
from django.apps import apps
from django.core.management import call_command
from django.db import models

from django_orm_bridge.export import ExportError, describe, dumps
from tests.helpers import field, member_desc, model, relation


@pytest.fixture
def desc():
    return describe()


def test_every_installed_model_is_exported(desc):
    names = {f'{m["app"]}.{m["name"]}' for m in desc["models"]}
    assert {"shop.Shop", "shop.Product", "shop.Category", "shop.Tagged", "shop.Shop_categories",
            "auth.User", "contenttypes.ContentType"} <= names
    assert desc["format"] == 2


def test_models_are_ordered(desc):
    keys = [(m["app"], m["name"]) for m in desc["models"]]
    assert keys == sorted(keys)


def test_field_facts(desc):
    f = field(desc, "shop.Shop", "logo_url")
    assert (f["column"], f["null"], f["class"]) == ("logoUrl", True, "django.db.models.URLField")
    assert (f["db_type"], f["max_length"]) == ("varchar(200)", 200)
    assert field(desc, "shop.Shop", "changed")["auto_now"] is True
    assert field(desc, "shop.Shop", "opened")["auto_now_add"] is True
    assert field(desc, "shop.Shop", "name")["default"] == {"kind": "constant", "value": 'The "Corner" \\ Café'}
    assert field(desc, "shop.Shop", "meta")["default"] == {"kind": "callable", "path": "builtins.dict"}
    assert field(desc, "shop.Shop", "type")["default"] == {"kind": "none"}
    assert field(desc, "shop.Shop", "location")["class"] == "django.contrib.gis.db.models.PointField"
    assert model(desc, "shop.Category")["pk"] == "slug"
    assert field(desc, "shop.Shop", "id")["pk"] is True
    assert model(desc, "shop.Shop")["table"] == "shop_shop"


def test_foreign_key_columns_are_fields(desc):
    f = field(desc, "shop.Product", "shop_id")
    assert (f["column"], f["db_type"]) == ("shop_id", "bigint")


def test_relation_columns_name_the_class_of_the_column_they_point_to(desc):
    assert field(desc, "shop.Product", "shop_id")["target_class"] == "django.db.models.BigAutoField"
    assert field(desc, "shop.Category", "parent_id")["target_class"] == "django.db.models.CharField"
    assert field(desc, "shop.Shop", "owner_id")["target_class"] == "django.db.models.AutoField"
    assert field(desc, "shop.Product", "title")["target_class"] is None


def test_relations(desc):
    r = relation(desc, "shop.Product", "shop")
    assert (r["to"], r["on_delete"], r["related_name"], r["db_on_delete"]) == ("shop.Shop", "CASCADE", "products", False)
    assert (r["kind"], r["column"], r["to_field"], r["null"]) == ("foreign_key", "shop_id", "id", False)
    assert relation(desc, "shop.Category", "parent")["to"] == "shop.Category"
    owner = relation(desc, "shop.Shop", "owner")
    assert (owner["kind"], owner["to"], owner["on_delete"], owner["related_name"]) == ("one_to_one", "auth.User", "PROTECT", "shop")
    assert {"name": "products", "from": "shop.Product", "via": "shop", "kind": "foreign_key"} in model(desc, "shop.Shop")["reverse"]
    # generic foreign key: two plain columns, no relation named "target"
    assert "target" not in [r["name"] for r in model(desc, "shop.Tagged")["relations"]]
    assert {"object_id", "content_type_id"} <= {f["name"] for f in model(desc, "shop.Tagged")["fields"]}


def test_many_to_many(desc):
    assert model(desc, "shop.Shop")["many_to_many"] == [
        {"name": "categories", "to": "shop.Category", "through": "shop.Shop_categories",
         "through_fields": ["shop", "category"], "symmetrical": False, "related_name": "shops"}
    ]


def test_many_to_many_names_the_through_models_two_relations(desc):
    # an explicit through model with a second relation to one side, and a symmetrical one to itself
    m2m = {m["name"]: m for m in model(desc, "shapes.Person")["many_to_many"]}
    assert m2m["clubs"]["through_fields"] == ["person", "club"]
    assert m2m["friends"]["through_fields"] == ["from_person", "to_person"]
    assert (m2m["friends"]["symmetrical"], m2m["clubs"]["symmetrical"]) == (True, False)


def test_hidden_reverse_accessor_is_none(desc):
    assert relation(desc, "shop.Shop_categories", "shop")["related_name"] is None


def test_members(desc):
    assert member_desc(desc, "shop.Shop", "lon") == {
        "name": "lon", "kind": "shared", "rust": "generated", "returns": "float",
        "tree": {"op": "attr", "fn": "point_x", "type": "float",
                 "x": {"op": "field", "name": "location", "type": "point",
                       "class": "django.contrib.gis.db.models.PointField"}},
        "database": "none",   # how it uses the store (0.4): a pure member
    }
    assert member_desc(desc, "shop.Shop", "leaf_categories")["database"] == "async"
    assert member_desc(desc, "shop.Shop", "cheap_products")["database"] == "queryset"
    assert member_desc(desc, "shop.Shop", "product_count")["returns"] == "int"
    assert member_desc(desc, "shop.Product", "label")["returns"] == "str"
    assert model(desc, "auth.User")["members"] == []


def test_schema_block(desc):
    assert desc["schema"]["migrations"]["shop"] == ["0001_initial"]
    assert len(desc["schema"]["hash"]) == 64
    assert desc["schema"]["replaced"] == {}


def test_a_squashed_migration_is_reported_with_what_it_replaces(settings):
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.squashed"]
    schema = describe()["schema"]
    assert schema["migrations"]["squashed"] == ["0001_squashed_0002_more"]
    assert schema["replaced"] == {"squashed": {"0001_squashed_0002_more": ["0001_initial", "0002_more"]}}
    assert dumps(describe()) == dumps(describe())


def test_exclude_narrows_and_dangling_relation_stops(settings):
    settings.ORM_BRIDGE = {"EXCLUDE": ["auth", "shapes"]}   # shapes.Account points to auth too
    with pytest.raises(ExportError, match=r"shop\.Shop has relations to models that are not exported: owner -> auth\.User"):
        describe()


def test_exclude_a_model_nothing_points_to(settings):
    settings.ORM_BRIDGE = {"EXCLUDE": ["shop.Tagged"]}
    names = {f'{m["app"]}.{m["name"]}' for m in describe()["models"]}
    assert "shop.Tagged" not in names and "shop.Shop" in names


def test_include_limits_to_listed_apps_and_models(settings):
    settings.ORM_BRIDGE = {"INCLUDE": ["shop.Category", "shop.Shop", "shop.Product"], "EXCLUDE": ["shop.Shop"]}
    with pytest.raises(ExportError, match=r"shop\.Product has relations to models that are not exported: shop -> shop\.Shop"):
        describe()
    settings.ORM_BRIDGE = {"INCLUDE": ["shop.Category"]}
    assert [f'{m["app"]}.{m["name"]}' for m in describe()["models"]] == ["shop.Category"]


def test_dumps_is_stable(desc):
    assert dumps(desc) == dumps(describe()) and dumps(desc).endswith("\n")
    assert json.loads(dumps(desc)) == desc


def test_export_writes_the_file(tmp_path, desc):
    out = tmp_path / "out" / "models.json"
    call_command("orm_bridge", "export", "--output", str(out))
    assert out.read_text() == dumps(desc)
    call_command("orm_bridge", "export", "--output", str(out), "--check")


def test_check_fails_on_a_stale_file(tmp_path, capsys):
    out = tmp_path / "models.json"
    out.write_text("{}\n")
    with pytest.raises(SystemExit) as e:
        call_command("orm_bridge", "export", "--output", str(out), "--check")
    assert e.value.code == 1 and out.read_text() == "{}\n"
    assert "+++" in capsys.readouterr().out


def test_on_delete_variants_are_named_with_their_level(monkeypatch):
    from django_orm_bridge.export import _on_delete

    def rel(on_delete):
        return SimpleNamespace(remote_field=SimpleNamespace(on_delete=on_delete))

    assert _on_delete(rel(models.RESTRICT), "x") == ("RESTRICT", False)
    assert _on_delete(rel(models.DO_NOTHING), "x") == ("DO_NOTHING", False)
    # Django 5.2 has no DB_* objects; stand-ins keep the database-level path covered everywhere.
    db_cascade, db_set_null = object(), object()
    monkeypatch.setattr(models, "DB_CASCADE", db_cascade, raising=False)
    monkeypatch.setattr(models, "DB_SET_NULL", db_set_null, raising=False)
    assert _on_delete(rel(db_cascade), "x") == ("CASCADE", True)
    assert _on_delete(rel(db_set_null), "x") == ("SET_NULL", True)


@pytest.mark.parametrize("on_delete", [lambda: models.SET(1), lambda: (lambda *a: None)])
def test_unsupported_on_delete_stops(on_delete):
    class Odd(models.Model):
        other = models.ForeignKey("shop.Shop", on_delete=on_delete())

        class Meta:
            app_label = "shop"

    try:
        with pytest.raises(ExportError, match=r"shop\.Odd\.other: on_delete \S+ cannot be exported; only CASCADE"):
            describe()
    finally:
        apps.all_models["shop"].pop("odd", None)
        apps.clear_cache()


@pytest.mark.parametrize("key", ["INCLUDE", "EXCLUDE"])
@pytest.mark.parametrize("entry", ["nope", "shop.Nope"])
def test_unknown_entries_stop(settings, key, entry):
    settings.ORM_BRIDGE = {key: [entry]}
    with pytest.raises(ExportError, match=rf"ORM_BRIDGE\['{key}'\] names '{re.escape(entry)}', which is not an installed app or model"):
        describe()


def test_an_automatic_many_to_many_table_has_the_key_its_migration_made():
    # auth's models take AutoField (its app's default), but the migration built the automatic
    # through tables from historical models, which take the project's DEFAULT_AUTO_FIELD
    desc = describe()
    for label in ("auth.User_groups", "auth.Group_permissions", "auth.User_user_permissions"):
        pk = field(desc, label, "id")
        assert (pk["class"], pk["db_type"]) == ("django.db.models.BigAutoField", "bigint"), label
    assert field(desc, "auth.User", "id")["class"] == "django.db.models.AutoField"


@pytest.mark.skipif(django.VERSION < (6, 0), reason="Django 6.0 is the first that squashes a squashed migration")
def test_a_squash_of_a_squash_reports_both(settings):
    # B replaces the squash A and 0003; a database that applied A before B holds 0001, 0002 and A
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.nested"]
    schema = describe()["schema"]
    assert schema["migrations"]["nested"] == ["0001_squashed_0003_third"]
    assert schema["replaced"]["nested"] == {
        "0001_squashed_0003_third": ["0001_squashed_0002_more", "0003_third"],
        "0001_squashed_0002_more": ["0001_initial", "0002_more"],
    }


def test_returns_are_written_the_same_on_every_python():
    from django_orm_bridge.export import _returns

    # before Python 3.14 str(Optional[str]) is "typing.Optional[str]"; from 3.14 on, "str | None"
    assert _returns(typing.Optional[str]) == "str | None"
    assert _returns(str | None) == "str | None"
    assert _returns(typing.Union[None, int]) == "None | int"
    assert _returns(int | float | None) == "int | float | None"
    assert _returns(float) == "float"
    assert _returns(list[int]) == "list[int]"


def test_postponed_annotations_are_exported_resolved(desc):
    assert member_desc(desc, "shapes.Account", "handle")["returns"] == "str | None"
    assert member_desc(desc, "shapes.Club", "member_count")["returns"] == "int"
    assert member_desc(desc, "shapes.Child", "shout") == {"name": "shout", "kind": "shared", "rust": "native",
                                                          "returns": "str"}


def test_meta_ordering(desc):
    assert model(desc, "shapes.Reading")["ordering"] == {"keys": [["maybe", False], ["value", True]]}
    assert model(desc, "shop.Shop")["ordering"] == {"keys": []}
    assert model(desc, "shapes.Mod")["ordering"] == {"not_carried": "Lower(F(name)): an expression"}


@pytest.mark.parametrize(("ordering", "expected"), [
    (["-pk", "name"], {"keys": [["id", True], ["name", False]]}),
    (["?"], {"not_carried": "'?': a random order"}),
    (["owner__username"], {"not_carried": "owner__username: a relation path"}),
    (["-owner"], {"not_carried": "-owner: a relation, which Django orders by its model's ordering"}),
    (["gone"], {"not_carried": "gone: not a field of the model's own table"}),
])
def test_meta_orderings_that_are_not_carried(ordering, expected):
    from types import SimpleNamespace

    from django_orm_bridge.export import _ordering
    from tests.example.shop.models import Shop

    own = list(Shop._meta.local_fields)
    stub = SimpleNamespace(_meta=SimpleNamespace(ordering=ordering, pk=Shop._meta.pk))
    assert _ordering(stub, own) == expected


def test_a_model_says_whether_it_is_a_shared_model(desc):
    assert model(desc, "shop.Product")["shared"] is True
    assert model(desc, "shapes.Place")["shared"] is True
    assert model(desc, "auth.User")["shared"] is False
    assert model(desc, "shop.Shop_categories")["shared"] is False   # an automatic through table
    assert desc["format"] == 2   # additive: a description without the key reads as not shared


def test_an_unknown_setting_key_stops(settings):
    settings.ORM_BRIDGE = {"INCLUDES": ["shop"]}
    with pytest.raises(ExportError, match=r"ORM_BRIDGE has the key 'INCLUDES', which is not one of: "):
        describe()
