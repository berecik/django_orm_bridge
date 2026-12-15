"""Secret fields: marked in Django (a model attribute, the setting, `password` of every
`AbstractBaseUser` by default), `"secret": true` in the description, left out of the JSON form of
the rows, and in Rust never serialised, never printed by `Debug`, `FieldMeta.secret`."""

import json
import re

import pytest
from django.core.management import call_command
from django.db.models import BooleanField, Count, ExpressionWrapper, Q
from django.db.models.functions import Length, Substr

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
    # on a user model the attribute adds to the default (review I3): marking another field keeps
    # the password secret, and [] does not un-mark it
    monkeypatch.setattr(Account, "ORM_BRIDGE_SECRET_FIELDS", ["email"], raising=False)
    desc = describe()
    assert field(desc, "shapes.Account", "email")["secret"] is True
    assert field(desc, "shapes.Account", "password")["secret"] is True
    monkeypatch.setattr(Account, "ORM_BRIDGE_SECRET_FIELDS", [], raising=False)
    assert field(describe(), "shapes.Account", "password")["secret"] is True


def test_un_marking_is_only_the_explicit_setting(settings, monkeypatch):
    monkeypatch.setattr(Account, "ORM_BRIDGE_SECRET_FIELDS", ["email"], raising=False)
    settings.ORM_BRIDGE = {"NOT_SECRET_FIELDS": ["shapes.Account.password"]}
    desc = describe()
    assert field(desc, "shapes.Account", "password")["secret"] is False
    assert field(desc, "shapes.Account", "email")["secret"] is True


def test_a_model_attribute_that_is_not_a_list_stops(monkeypatch):
    # a string would be read letter by letter (review M14)
    monkeypatch.setattr(Token, "ORM_BRIDGE_SECRET_FIELDS", "match", raising=False)
    with pytest.raises(ExportError, match=r"shapes\.Token\.ORM_BRIDGE_SECRET_FIELDS must be a list of field names"):
        describe()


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
    assert "field password: Option<String> (text, secret)" in out.splitlines()
    call_command("orm_bridge", "explain", "shapes.Account", "--format", "json")
    found = json.loads(capsys.readouterr().out)
    assert {"name": "password", "column": "password", "rust": "Option<String>", "json_kind": "text", "null": False,
            "secret": True} in found["fields"]


# --- the Rust target ------------------------------------------------------------------------------


def _model_file(rendered, path):
    return rendered.always[f"src/generated/{path}.rs"]


def test_a_secret_is_optional_in_rust_none_standing_for_withheld(desc):
    """None: the value was not read (a JSON form without the field), distinct from any value the
    caller sets, so a store can keep the stored secret for None and write any other value."""
    text = _model_file(render(desc), "shapes/account")
    assert ('    #[serde(skip_serializing_if = "django_orm_bridge::__private::secret_hidden", default)]\n'
            "    pub password: Option<String>,") in text
    # the column itself is not nullable (and keeps Django's max_length)
    assert ('        django_orm_bridge::FieldMeta::new(\n            "password",\n            "password",\n'
            "            django_orm_bridge::FieldKind::Text,\n            false,\n        )\n"
            "        .max_length(128)\n        .secret(),\n") in text
    assert "fn password(&self) -> Option<&str>;" in text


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
    # required in New: a JSON form without it does not read (no invented empty value; review I2)
    assert '#[serde(skip_serializing_if = "django_orm_bridge::__private::secret_hidden")]\n' \
           "    pub password: String," in new
    assert '#[serde(default, skip_serializing_if = "django_orm_bridge::__private::secret_absent")]\n' \
           "    pub password: Option<String>," in changes


def test_a_secret_of_any_type_is_optional(desc):
    model = next(m for m in desc["models"] if (m["app"], m["name"]) == ("shop", "Shop"))
    next(f for f in model["fields"] if f["name"] == "opened")["secret"] = True
    text = _model_file(render(desc), "shop/shop")
    assert "pub opened: Option<django_orm_bridge::types::DateTime>," in text
    assert 'skip_serializing_if = "django_orm_bridge::__private::secret_hidden", default, ' \
           'with = "django_orm_bridge::serde_datetime::option"' in text


def test_a_nullable_secret_stops(desc):
    """None would stand both for NULL and for a secret not read: no sound representation."""
    model = next(m for m in desc["models"] if (m["app"], m["name"]) == ("shop", "Shop"))
    next(f for f in model["fields"] if f["name"] == "last_ip")["secret"] = True
    with pytest.raises(TargetError, match=r"shop\.Shop\.last_ip: a secret field cannot be nullable"):
        render(desc)


def test_an_older_description_without_the_key_has_no_secrets(desc):
    for model in desc["models"]:
        for f in model["fields"]:
            f.pop("secret")
    text = _model_file(render(desc), "shapes/account")
    assert "secret_hidden" not in text and "impl std::fmt::Debug for Model" not in text


# --- a marking reaches the column wherever it is declared -----------------------------------------


def test_an_abstract_bases_secret_marks_each_child(settings):
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.secretive"]
    desc = describe()
    assert field(desc, "secretive.DeviceKey", "key_hash")["secret"] is True
    assert field(desc, "secretive.ApiKey", "key_hash")["secret"] is True
    assert field(desc, "secretive.ApiKey", "scope")["secret"] is False


def test_a_multi_table_child_naming_a_parents_field_marks_the_parents_column(settings):
    settings.ORM_BRIDGE = {"SECRET_FIELDS": ["shapes.Child.name"]}
    desc = describe()
    assert field(desc, "shapes.Base", "name")["secret"] is True   # the column lives in the parent's table
    assert field(desc, "shapes.Child", "extra")["secret"] is False


def test_a_proxy_entry_marks_its_concrete_model(settings):
    settings.ORM_BRIDGE = {"SECRET_FIELDS": ["shapes.AccountProxy.email"]}
    assert field(describe(), "shapes.Account", "email")["secret"] is True
    settings.ORM_BRIDGE = {"NOT_SECRET_FIELDS": ["shapes.AccountProxy.password"]}
    assert field(describe(), "shapes.Account", "password")["secret"] is False


def test_the_user_default_on_a_custom_user_model_and_its_proxy(monkeypatch):
    from tests.example.shapes.models import AccountProxy

    assert field(describe(), "shapes.Account", "password")["secret"] is True
    # a proxy keeps the default of its concrete model: an attribute only on the proxy does not
    # un-mark the column, which is the concrete model's
    monkeypatch.setattr(AccountProxy, "ORM_BRIDGE_SECRET_FIELDS", [], raising=False)
    assert field(describe(), "shapes.Account", "password")["secret"] is True


def test_an_entry_naming_an_abstract_model_stops(settings):
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.secretive"]
    settings.ORM_BRIDGE = {"SECRET_FIELDS": ["secretive.Keyed.key_hash"]}
    with pytest.raises(ExportError, match=r"names 'secretive\.Keyed\.key_hash', which is not a field of an "
                                          r"installed model"):
        describe()


def test_a_childs_own_marking_adds_to_its_bases(settings, monkeypatch):
    # the final review of 0.4, Minor 9: markings accumulate along the classes of a model
    from django.apps import apps

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.secretive"]
    monkeypatch.setattr(apps.get_model("secretive", "ApiKey"), "ORM_BRIDGE_SECRET_FIELDS", ["scope"], raising=False)
    desc = describe()
    assert field(desc, "secretive.ApiKey", "scope")["secret"] is True
    assert field(desc, "secretive.ApiKey", "key_hash")["secret"] is True     # the base's marking stays
    assert field(desc, "secretive.DeviceKey", "key_hash")["secret"] is True


# --- an @expression may not read a secret field ----------------------------------------------------


def _with_expression(monkeypatch, model, name, expr, returns="str"):
    from django_orm_bridge import expression

    def member(self): ...
    member.__name__ = name
    member.__annotations__ = {"return": returns}
    monkeypatch.setattr(model, name, expression(expr)(member), raising=False)


@pytest.mark.parametrize("name, build, model, read", [
    # directly: the first characters of the hash, its length
    ("pw_head", lambda: Substr("password", 1, 40), Account, "shapes.Account.password"),
    ("pw_len", lambda: Length("password"), Account, "shapes.Account.password"),
    # a condition on it: "has a usable password"
    ("usable", lambda: ExpressionWrapper(Q(password__startswith="!"), output_field=BooleanField()),
     Account, "shapes.Account.password"),
    # across a relation
    ("owner_pw", lambda: Length("owner__password"), Token, "shapes.Account.password"),
    # in an aggregate's filter over the related rows
    ("guessed", lambda: Count("tokens", filter=Q(tokens__owner__password__gt="m")), Account,
     "shapes.Account.password"),
])
def test_an_expression_reading_a_secret_field_stops_the_export(monkeypatch, name, build, model, read):
    _with_expression(monkeypatch, model, name, build())
    label = f"{model._meta.label}.{name}"
    with pytest.raises(ExportError, match=re.escape(f"{label}: an @expression may not read a secret field ({read})")):
        describe()


def test_an_expression_reading_a_secret_is_a_system_check_error(monkeypatch):
    from django.core import checks

    _with_expression(monkeypatch, Account, "pw_len", Length("password"), "int")
    found = [m for m in checks.run_checks(tags=["orm_bridge"]) if m.id == "orm_bridge.E004"]
    assert [m.msg for m in found] == [
        "shapes.Account.pw_len: an @expression may not read a secret field (shapes.Account.password)"]


def test_an_expression_reading_a_field_named_like_a_secret_elsewhere_is_exported(monkeypatch):
    # Token.code is no secret; Account.password is: an expression on the code is fine
    _with_expression(monkeypatch, Token, "code_len", Length("code"), "int")
    describe()


def test_a_secret_primary_key_stops(settings):
    settings.ORM_BRIDGE = {"SECRET_FIELDS": ["shapes.Token.id"]}
    with pytest.raises(ExportError, match=re.escape(
            "shapes.Token.id is the primary key, which cannot be secret: it names the row in every answer, "
            "relation and URL; mark another field")):
        describe()


def test_a_description_carrying_an_expression_over_a_secret_marks_it(desc):
    """Defensive: the export refuses such a member; one in a description anyway is marked secret,
    so the support crate refuses it in a query read from data and through the data API."""
    from tests.helpers import model

    account = model(desc, "shapes.Account")
    account["members"].append({"name": "pw_head", "kind": "expression", "rust": "generated", "returns": "str",
                               "sql": '(SELECT SUBSTRING(U0."password", 1, 40) FROM "shapes_account" U0)'})
    text = render(desc).always["src/generated/shapes/account.rs"]
    assert re.search(r'ExpressionMeta::new\("pw_head", [^)]*\)\s*\.secret\(\),', text), text


# the check fails closed: every way around the tree walk is refused (review of the fix)

def _refused(monkeypatch, model, name, expr, returns="str"):
    _with_expression(monkeypatch, model, name, expr, returns)
    with pytest.raises(ExportError, match=re.escape(f"{model._meta.label}.{name}: ")) as found:
        describe()
    text = str(found.value)
    assert "secret" in text, text
    return text


def test_a_subquery_ordered_by_a_secret_is_refused(monkeypatch):
    from django.db.models import OuterRef, Subquery
    from tests.example.shapes.models import AccountProxy

    # which account comes first by password: an oracle on the hashes' order
    first = Subquery(AccountProxy.objects.exclude(pk=OuterRef("owner")).order_by("password").values("username")[:1])
    text = _refused(monkeypatch, Token, "first_by_pw", first)
    assert "shapes.Account.password" in text, text


def test_a_union_is_refused(monkeypatch):
    from django.db.models import Subquery
    from tests.example.shapes.models import AccountProxy

    union = AccountProxy.objects.values("password").union(AccountProxy.objects.values("username"))
    _refused(monkeypatch, Token, "either", Subquery(union.values("password")[:1]))


def test_extra_sql_is_refused(monkeypatch):
    from django.db.models import Subquery
    from tests.example.shapes.models import AccountProxy

    extra = AccountProxy.objects.extra(select={"p": "username"}).values("p")[:1]
    text = _refused(monkeypatch, Token, "extra_sql", Subquery(extra))
    assert "cannot be checked" in text, text


def test_raw_sql_is_refused(monkeypatch):
    from django.db.models.expressions import RawSQL

    text = _refused(monkeypatch, Token, "raw", RawSQL("SELECT 'x'", []))
    assert "cannot be checked" in text, text


def test_an_expression_the_check_cannot_walk_is_refused(monkeypatch):
    import django_orm_bridge.export as export

    def broken(node):
        raise RuntimeError("cannot walk")
        yield

    monkeypatch.setattr(export, "_columns", broken)
    # the first expression member exported stops the export: none passes unchecked
    with pytest.raises(ExportError, match=r"^\w+\.\w+\.\w+: the expression cannot be checked for secret fields "
                                          r"\(cannot walk\)$"):
        describe()


def test_a_secret_two_relations_away_is_refused(monkeypatch):
    from tests.example.shapes.models import Profile

    text = _refused(monkeypatch, Profile, "owner_pw_len", Length("token__owner__password"), "int")
    assert "shapes.Account.password" in text, text


def test_the_sql_net_catches_what_the_walk_misses(monkeypatch):
    import django_orm_bridge.export as export

    # the walk sees nothing; the compiled SQL still names the secret column of an involved table
    monkeypatch.setattr(export, "_columns", lambda node: iter(()))
    text = _refused(monkeypatch, Account, "pw_len", Length("password"), "int")
    assert '"shapes_account"."password"' in text or "password" in text, text


def test_orderings_resolved_one_after_another_are_all_checked(monkeypatch):
    """Each ordering by name is resolved into a transient expression; the walk keeps every one it
    visited alive, so a later one cannot take a freed one's id and be skipped as seen."""
    from django.db.models import OuterRef, Subquery
    from tests.example.shapes.models import AccountProxy

    names = ["first_name" if n % 2 else "username" for n in range(40)] + ["password"]
    first = Subquery(AccountProxy.objects.exclude(pk=OuterRef("owner")).order_by(*names).values("id")[:1])
    text = _refused(monkeypatch, Token, "ordered", first, "int")
    assert "shapes.Account.password" in text, text
