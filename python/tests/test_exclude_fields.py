"""Leaving a relation out (`ORM_BRIDGE['EXCLUDE_FIELDS']`): a forward key stays as a plain key
column without a relation accessor, a many-to-many or reverse relation is left out, so a model
does not drag in the models it points to (`auth.User` and `Group`, `Permission`, `ContentType`)."""

import json

import pytest
from django.core.management import call_command

from django_orm_bridge.export import ExportError, describe
from django_orm_bridge.targets import TargetError
from tests.helpers import BRIDGE, REPO, SEAORM, add_to_impl, cargo, field, model, render

USER_ALONE = {
    "INCLUDE": ["auth.User", "shop"],
    "EXCLUDE_FIELDS": ["auth.User.groups", "auth.User.user_permissions", "shop.Tagged.content_type"],
}


def test_a_relation_to_a_model_not_exported_stops_and_says_how_to_leave_it_out(settings):
    settings.ORM_BRIDGE = {"INCLUDE": ["auth.User", "shop"]}
    # every such relation of the model at once (review of Task 10, concern 5)
    with pytest.raises(ExportError, match=r"auth\.User has relations to models that are not exported: groups -> "
                                          r"auth\.Group, user_permissions -> auth\.Permission; export them, or leave the "
                                          r"relations out: ORM_BRIDGE\['EXCLUDE_FIELDS'\] = \['auth\.User\.groups', "
                                          r"'auth\.User\.user_permissions'\]"):
        describe()


def test_left_out_relations_drag_nothing_in(settings):
    settings.ORM_BRIDGE = USER_ALONE
    desc = describe()
    labels = {f"{m['app']}.{m['name']}" for m in desc["models"]}
    assert "auth.Group" not in labels and "auth.Permission" not in labels and "contenttypes.ContentType" not in labels
    user = model(desc, "auth.User")
    assert user["many_to_many"] == []
    assert user["left_out"] == [
        {"name": "groups", "kind": "many_to_many", "to": "auth.Group", "column": None},
        {"name": "user_permissions", "kind": "many_to_many", "to": "auth.Permission", "column": None},
    ]
    # the schema the crate checks names only the exported apps' migrations
    assert sorted(desc["schema"]["migrations"]) == ["auth", "shop"]


def test_a_left_out_forward_key_stays_a_plain_column(settings):
    settings.ORM_BRIDGE = USER_ALONE
    desc = describe()
    tagged = model(desc, "shop.Tagged")
    assert tagged["relations"] == []
    assert field(desc, "shop.Tagged", "content_type_id")["class"] == "django.db.models.ForeignKey"
    assert tagged["left_out"] == [{"name": "content_type", "kind": "foreign_key", "to": "contenttypes.ContentType",
                                   "column": "content_type_id"}]
    rendered = render(desc)
    text = rendered.always["src/generated/shop/tagged.rs"]
    assert "pub content_type_id: i32," in text
    assert "fn content_type<" not in text and "CONTENT_TYPE:" not in text and "belongs_to" not in text
    assert "RelationKind" not in text
    smoke = rendered.always["tests/smoke.rs"]
    assert ("    // Not inserted: shop.Tagged, whose content_type points to contenttypes.ContentType, which is not "
            "exported.\n") in smoke


def test_a_left_out_nullable_key_is_null_in_the_smoke_test(settings):
    settings.ORM_BRIDGE = {"EXCLUDE_FIELDS": ["shop.Shop.owner"]}
    desc = describe()
    assert [r["name"] for r in model(desc, "shop.Shop")["relations"]] == []
    assert not any(r["name"] == "shop" for r in model(desc, "auth.User")["reverse"])
    smoke = render(desc).always["tests/smoke.rs"]
    shop = smoke[smoke.index("    // shop.Shop\n"):]
    assert "        owner_id: Set(None),\n" in shop[:shop.index("insert(&db)")]


def test_a_left_out_reverse_relation(settings):
    settings.ORM_BRIDGE = {"EXCLUDE_FIELDS": ["shop.Shop.products"]}
    desc = describe()
    assert not any(r["name"] == "products" for r in model(desc, "shop.Shop")["reverse"])
    assert {"name": "products", "kind": "reverse", "to": "shop.Product", "column": None} in \
        model(desc, "shop.Shop")["left_out"]
    # the forward side stays
    assert [r["name"] for r in model(desc, "shop.Product")["relations"]] == ["shop"]
    # a shared member that follows the left-out relation stops the generation, naming both
    with pytest.raises(TargetError, match=r"^shop\.\w+\.\w+ follows shop\.Shop\.products, which the "
                                          r"export leaves out \(ORM_BRIDGE\['EXCLUDE_FIELDS'\]\)"):
        render(desc)
    for m in desc["models"]:
        m["members"] = [m for m in m["members"] if m.get("database", "none") == "none"]
    assert "fn products<" not in render(desc).always["src/generated/shop/shop.rs"]


@pytest.mark.parametrize("entry, message", [
    ("shop.Product.nope", "names 'shop.Product.nope', which is not a relation of an installed model"),
    ("shop.Product.title", "names 'shop.Product.title', which is not a relation of an installed model"),
    ("shop.Product", "names 'shop.Product', which is not <app>.<Model>.<field>"),
])
def test_unknown_entries_stop(settings, entry, message):
    settings.ORM_BRIDGE = {"EXCLUDE_FIELDS": [entry]}
    with pytest.raises(ExportError, match=r"ORM_BRIDGE\['EXCLUDE_FIELDS'\] " + message.replace(".", r"\.")):
        describe()


def test_explain_says_what_is_left_out(settings, capsys):
    settings.ORM_BRIDGE = USER_ALONE
    call_command("orm_bridge", "explain", "auth.User")
    lines = capsys.readouterr().out.splitlines()
    assert "relation groups: many_to_many -> auth.Group (left out: ORM_BRIDGE['EXCLUDE_FIELDS'])" in lines
    call_command("orm_bridge", "explain", "shop.Tagged")
    lines = capsys.readouterr().out.splitlines()
    assert ("relation content_type: foreign_key -> contenttypes.ContentType (left out: ORM_BRIDGE['EXCLUDE_FIELDS']; "
            "the column content_type_id stays, without a relation accessor)") in lines
    call_command("orm_bridge", "explain", "auth.User", "--format", "json")
    found = json.loads(capsys.readouterr().out)
    assert {"name": "groups", "kind": "many_to_many", "target": "auth.Group",
            "left_out": "ORM_BRIDGE['EXCLUDE_FIELDS']"} in found["relations"]


@pytest.mark.rust
def test_a_crate_without_the_left_out_models_builds_and_its_smoke_test_passes(settings, tmp_path, migrated_database):
    """`auth.User` alone: the crate compiles, `ensure_schema` accepts the database, and the smoke test
    inserts a user without its groups."""
    settings.ORM_BRIDGE = USER_ALONE
    out = tmp_path / "models"
    call_command("orm_bridge", "generate", "--target", "rust", "--out", str(out), "--bridge-crate", BRIDGE)
    add_to_impl(out / "src/custom/shop/shop.rs", "fn score(&self) -> f64 { 1.0 }")
    assert '("contenttypes",' not in (out / "src/schema_version.rs").read_text(encoding="utf-8")
    result = cargo(out, "test", *SEAORM, "--test", "smoke", bridge_path=REPO / "rust",
                   env={"DATABASE_URL": migrated_database.url}, merged=True)
    assert result.returncode == 0, result.stdout
    assert "test every_model_inserts_reads_updates_and_deletes ... ok" in result.stdout, result.stdout


def test_excluding_the_target_of_a_many_to_many_leaves_its_through_table_out(settings):
    # review M8: Group and Permission excluded, the relations to them left out: their automatic
    # through tables go too, the export does not stop on them
    settings.ORM_BRIDGE = {
        "EXCLUDE": ["contenttypes", "auth.Group", "auth.Permission", "shop.Tagged"],
        "EXCLUDE_FIELDS": ["auth.User.groups", "auth.User.user_permissions", "shapes.Account.groups",
                           "shapes.Account.user_permissions"],
    }
    labels = {f"{m['app']}.{m['name']}" for m in describe()["models"]}
    assert "auth.User" in labels and "shapes.Account" in labels
    assert not {"auth.User_groups", "auth.User_user_permissions", "auth.Group_permissions",
                "shapes.Account_groups", "shapes.Account_user_permissions"} & labels


def test_every_relation_to_a_model_not_exported_is_named_at_once(settings):
    # the ruling on Task 10's concern 5: explicit, and the message is ready to paste
    settings.ORM_BRIDGE = {"EXCLUDE": ["contenttypes", "auth.Group", "auth.Permission", "shop.Tagged"],
                           "EXCLUDE_FIELDS": ["shapes.Account.groups", "shapes.Account.user_permissions"]}
    with pytest.raises(ExportError) as e:
        describe()
    assert str(e.value) == (
        "auth.User has relations to models that are not exported: groups -> auth.Group, user_permissions -> "
        "auth.Permission; export them, or leave the relations out: "
        "ORM_BRIDGE['EXCLUDE_FIELDS'] = ['auth.User.groups', 'auth.User.user_permissions']")
