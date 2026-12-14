import json

import pytest
from django.core.management import call_command

from django_orm_bridge.export import ExportError, describe, dumps
from tests.helpers import field, member_desc, model, relation


@pytest.fixture
def desc():
    return describe()


def test_every_installed_model_is_exported(desc):
    names = {f'{m["app"]}.{m["name"]}' for m in desc["models"]}
    assert {"shop.Shop", "shop.Product", "shop.Category", "shop.Tagged", "shop.Shop_categories",
            "auth.User", "contenttypes.ContentType"} <= names
    assert desc["format"] == 1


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
        {"name": "categories", "to": "shop.Category", "through": "shop.Shop_categories", "related_name": "shops"}
    ]


def test_hidden_reverse_accessor_is_none(desc):
    assert relation(desc, "shop.Shop_categories", "shop")["related_name"] is None


def test_members(desc):
    assert member_desc(desc, "shop.Shop", "lon") == {
        "name": "lon", "kind": "shared", "rust": "generated", "returns": "float",
        "tree": {"op": "attr", "fn": "point_x", "type": "float",
                 "x": {"op": "field", "name": "location", "type": "point"}},
    }
    assert member_desc(desc, "shop.Shop", "product_count")["returns"] == "int"
    assert member_desc(desc, "shop.Product", "label")["returns"] == "str"
    assert model(desc, "auth.User")["members"] == []


def test_schema_block(desc):
    assert desc["schema"]["migrations"]["shop"] == ["0001_initial"]
    assert len(desc["schema"]["hash"]) == 64


def test_exclude_narrows_and_dangling_relation_stops(settings):
    settings.ORM_BRIDGE = {"EXCLUDE": ["auth"]}
    with pytest.raises(ExportError, match="shop.Shop.owner points to auth.User, which is excluded"):
        describe()


def test_exclude_a_model_nothing_points_to(settings):
    settings.ORM_BRIDGE = {"EXCLUDE": ["shop.Tagged"]}
    names = {f'{m["app"]}.{m["name"]}' for m in describe()["models"]}
    assert "shop.Tagged" not in names and "shop.Shop" in names


def test_include_limits_to_listed_apps_and_models(settings):
    settings.ORM_BRIDGE = {"INCLUDE": ["shop.Category", "shop.Shop", "shop.Product"], "EXCLUDE": ["shop.Shop"]}
    with pytest.raises(ExportError, match="shop.Product.shop points to shop.Shop, which is excluded"):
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
