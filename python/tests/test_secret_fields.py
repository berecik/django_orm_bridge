"""Secret fields: marked in Django (a model attribute, the setting, `password` of every
`AbstractBaseUser` by default), `"secret": true` in the description, left out of the JSON form of
the rows, and in Rust never serialised, never printed by `Debug`, `FieldMeta.secret`."""

import json
import re

import pytest
from django.core.management import call_command

from django_orm_bridge.export import ExportError, describe
from django_orm_bridge.parity import rows
from django_orm_bridge.targets import TargetError
from tests.example.shapes.models import Account, Token
from tests.helpers import field, render


@pytest.fixture
def desc():
    return describe()


def test_password_of_every_user_model_is_secret_by_default(desc):
    assert field(desc, "auth.User", "password")["secret"] is True
    assert field(desc, "shapes.Account", "password")["secret"] is True   # an AbstractUser
    assert field(desc, "auth.User", "username")["secret"] is False
    assert field(desc, "shop.Product", "title")["secret"] is False


def test_the_setting_marks_and_unmarks(settings):
    settings.ORM_BRIDGE = {"SECRET_FIELDS": ["shapes.Token.code", "SHOP.product.note"],
                           "NOT_SECRET_FIELDS": ["auth.User.password"]}
    desc = describe()
    assert field(desc, "shapes.Token", "code")["secret"] is True
    assert field(desc, "shop.Product", "note")["secret"] is True
    assert field(desc, "auth.User", "password")["secret"] is False
    assert field(desc, "shapes.Account", "password")["secret"] is True


def test_the_model_attribute_lists_a_models_own_secrets(desc, monkeypatch):
    monkeypatch.setattr(Token, "ORM_BRIDGE_SECRET_FIELDS", ["match"], raising=False)
    desc = describe()
    assert field(desc, "shapes.Token", "match")["secret"] is True
    # on a user model the attribute replaces the default: [] un-marks the password
    monkeypatch.setattr(Account, "ORM_BRIDGE_SECRET_FIELDS", [], raising=False)
    assert field(describe(), "shapes.Account", "password")["secret"] is False


@pytest.mark.parametrize("key, entry, message", [
    ("SECRET_FIELDS", "shop.Product.nope", "names 'shop.Product.nope', which is not a field of an installed model"),
    ("SECRET_FIELDS", "shop.Nope.title", "names 'shop.Nope.title', which is not a field of an installed model"),
    ("SECRET_FIELDS", "shop.Product", "names 'shop.Product', which is not <app>.<Model>.<field>"),
    ("NOT_SECRET_FIELDS", "auth.User.nope", "names 'auth.User.nope', which is not a field of an installed model"),
])
def test_unknown_entries_stop(settings, key, entry, message):
    settings.ORM_BRIDGE = {key: [entry]}
    with pytest.raises(ExportError, match=re.escape(f"ORM_BRIDGE['{key}'] {message}")):
        describe()


def test_a_field_both_marked_and_unmarked_stops(settings):
    settings.ORM_BRIDGE = {"SECRET_FIELDS": ["shop.Product.note"], "NOT_SECRET_FIELDS": ["shop.Product.note"]}
    with pytest.raises(ExportError, match=r"shop\.Product\.note is in both ORM_BRIDGE\['SECRET_FIELDS'\] and "
                                          r"ORM_BRIDGE\['NOT_SECRET_FIELDS'\]"):
        describe()


def test_a_model_attribute_naming_no_field_stops(monkeypatch):
    monkeypatch.setattr(Token, "ORM_BRIDGE_SECRET_FIELDS", ["nope"], raising=False)
    with pytest.raises(ExportError, match=r"shapes\.Token\.ORM_BRIDGE_SECRET_FIELDS names 'nope', which is not a "
                                          r"field of the model"):
        describe()


def test_rows_leave_secret_fields_out():
    Account.objects.create(username="ada", email="ada@example.com", password="pbkdf2_sha256$1$salt$hash")
    found = [e["row"] for e in rows() if e["model"] == "shapes.Account"]
    assert found and all("password" not in row for row in found)
    assert "pbkdf2" not in json.dumps(rows())


def test_explain_shows_a_secret_field(capsys):
    call_command("orm_bridge", "explain", "shapes.Account")
    out = capsys.readouterr().out
    assert "field password: String (text, secret)" in out.splitlines()
    call_command("orm_bridge", "explain", "shapes.Account", "--format", "json")
    found = json.loads(capsys.readouterr().out)
    assert {"name": "password", "column": "password", "rust": "String", "json_kind": "text", "null": False,
            "secret": True} in found["fields"]


# --- the Rust target ------------------------------------------------------------------------------


def _model_file(rendered, path):
    return rendered.always[f"src/generated/{path}.rs"]


def test_a_secret_field_is_never_serialised_and_reads_as_empty_when_absent(desc):
    text = _model_file(render(desc), "shapes/account")
    assert ('    #[serde(skip_serializing_if = "django_orm_bridge::__private::secret_hidden", default)]\n'
            "    pub password: String,") in text
    assert ('        django_orm_bridge::FieldMeta::new(\n            "password",\n            "password",\n'
            "            django_orm_bridge::FieldKind::Text,\n            false,\n        )\n        .secret(),\n") in text


def test_debug_prints_secret_for_a_model_with_secret_fields(desc):
    text = _model_file(render(desc), "shapes/account")
    assert "#[derive(Clone, PartialEq, serde::Serialize, serde::Deserialize)]\n" \
           "#[cfg_attr(feature = \"seaorm\", derive(sea_orm::DeriveEntityModel))]" in text
    assert "impl std::fmt::Debug for Model {" in text
    assert '.field("password", &django_orm_bridge::__private::SecretDebug)' in text
    assert "impl std::fmt::Debug for New {" in text and "impl std::fmt::Debug for Changes {" in text
    # a model without one keeps the derive
    product = _model_file(render(desc), "shop/product")
    assert "#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]\n#[cfg_attr(" in product
    assert "SecretDebug" not in product and ".secret()" not in product


def test_new_and_changes_leave_a_secret_out_of_their_json_form(desc):
    text = _model_file(render(desc), "shapes/account")
    new = text.split("pub struct New {", 1)[1].split("}", 1)[0]
    changes = text.split("pub struct Changes {", 1)[1].split("}", 1)[0]
    assert '#[serde(skip_serializing_if = "django_orm_bridge::__private::secret_hidden", default)]\n' \
           "    pub password: String," in new
    assert '#[serde(default, skip_serializing_if = "django_orm_bridge::__private::secret_absent")]\n' \
           "    pub password: Option<String>," in changes


@pytest.mark.parametrize("name, cls, null", [("at", "django.db.models.DateTimeField", False),
                                             ("n", "django.db.models.IntegerField", False)])
def test_a_secret_field_without_an_empty_value_stops(desc, name, cls, null):
    model = next(m for m in desc["models"] if (m["app"], m["name"]) == ("shop", "Product"))
    model["fields"].append({**model["fields"][-1], "name": name, "column": name, "class": cls, "null": null,
                            "db_type": "integer", "secret": True})
    with pytest.raises(TargetError, match=rf"shop\.Product\.{name}: a secret field must be text, bytes or "
                                          r"nullable"):
        render(desc)


def test_a_nullable_secret_of_any_type_is_allowed(desc):
    model = next(m for m in desc["models"] if (m["app"], m["name"]) == ("shop", "Shop"))
    next(f for f in model["fields"] if f["name"] == "last_ip")["secret"] = True
    text = _model_file(render(desc), "shop/shop")
    assert "pub last_ip: Option<django_orm_bridge::types::IpNetwork>," in text
    assert 'skip_serializing_if = "django_orm_bridge::__private::secret_hidden", default, ' \
           'with = "django_orm_bridge::serde_ip::option"' in text


def test_an_older_description_without_the_key_has_no_secrets(desc):
    for model in desc["models"]:
        for f in model["fields"]:
            f.pop("secret")
    text = _model_file(render(desc), "shapes/account")
    assert "secret_hidden" not in text and "impl std::fmt::Debug for Model" not in text
