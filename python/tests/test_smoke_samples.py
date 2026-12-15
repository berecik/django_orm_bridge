"""The smoke test's sample values: per-field overrides (`ORM_BRIDGE['SAMPLES']`, checked against the
field's type), models left out (`ORM_BRIDGE['SMOKE_SKIP']`), and the comment on a model whose check
constraints the invented values may break."""

import datetime
import decimal
import re
import uuid

import pytest

from django_orm_bridge.export import ExportError, describe
from django_orm_bridge.targets import TargetError
from tests.helpers import model, render
from tests.test_smoke import block


def smoke(settings, **config):
    settings.ORM_BRIDGE = config
    return render(describe()).always["tests/smoke.rs"]


def test_a_model_with_check_constraints_carries_a_comment(settings):
    text = smoke(settings)
    assert ("    // rules.Limited has check constraints (level_at_least_10) and no sample in "
            "ORM_BRIDGE['SAMPLES']: the invented values may break them (set SAMPLES, or SMOKE_SKIP the model).\n"
            ) in text
    assert "// shop.Product has check constraints" not in text


def test_the_example_settings_give_the_sample(settings):
    from django.conf import settings as current
    assert current.ORM_BRIDGE["SAMPLES"] == {"rules.Limited.level": 10}
    text = render(describe()).always["tests/smoke.rs"]
    limited = block(text, "rules.Limited")
    assert "        level: Set(10),\n" in limited
    assert "changed.level" not in limited   # an overridden column is not the one updated
    assert "rules.Limited has check constraints" not in text


def test_the_description_names_check_constraints():
    desc = describe()
    assert model(desc, "rules.Limited")["check_constraints"] == [{"name": "level_at_least_10", "fields": ["level"]}]
    assert model(desc, "shop.Product")["check_constraints"] == []


@pytest.mark.parametrize("entry, value, rust", [
    ("shop.Product.price_cents", 42, "42"),
    ("shop.Product.title", 'a "b"', '"a \\"b\\"".to_string()'),
    ("shop.Product.note", None, "None"),
    ("shop.Product.note", "n", 'Some("n".to_string())'),
    ("shapes.Reading.value", 2, "2.0"),
    ("shapes.Reading.value", 0.25, "0.25"),
    ("shapes.Defaults.price", decimal.Decimal("1.50"), "Decimal::new(150, 2)"),
    ("shapes.Defaults.price", "7.25", "Decimal::new(725, 2)"),
    ("shapes.Defaults.day", datetime.date(2001, 2, 3), "Date::from_ymd_opt(2001, 2, 3).unwrap()"),
    ("shapes.Defaults.moment", datetime.datetime(2001, 2, 3, 4, 5, 6, tzinfo=datetime.UTC),
     'django_orm_bridge::types::DateTime::parse_from_rfc3339("2001-02-03T04:05:06+00:00").unwrap()'),
    ("shapes.Defaults.ref", uuid.UUID(int=7), "Uuid::from_u128(7)"),
    ("shop.Shop.meta", {"a": [1, True]}, 'serde_json::json!({"a": [1, true]})'),
])
def test_an_override_is_written_as_its_rust_value(settings, entry, value, rust):
    app_model, name = entry.rsplit(".", 1)
    text = smoke(settings, SAMPLES={entry: value})
    name = "r#ref" if name == "ref" else name   # a Rust keyword
    assert f"        {name}: Set({rust}),\n" in block(text, app_model)


@pytest.mark.parametrize("entry, value, message", [
    ("shop.Product.price_cents", "x", "shop.Product.price_cents: the sample 'x' is not an int"),
    ("shop.Product.price_cents", 2**31, "shop.Product.price_cents: the sample 2147483648 does not fit i32"),
    ("shop.Product.price_cents", True, "shop.Product.price_cents: the sample True is not an int"),
    ("shop.Product.title", 1, "shop.Product.title: the sample 1 is not a str"),
    ("shop.Product.title", "x" * 65, "does not fit max_length 64"),
    ("shop.Product.title", None, "shop.Product.title: the sample None is not a str (the field is not nullable)"),
    ("shapes.Defaults.price", decimal.Decimal("1.234"), "has more than 2 decimal places"),
    ("shop.Shop.location", "POINT(0 0)", "shop.Shop.location: no sample override for a "
                                         "django.contrib.gis.db.models.PointField field"),
])
def test_an_override_that_does_not_fit_stops(settings, entry, value, message):
    with pytest.raises(TargetError, match=message.replace("(", r"\(").replace(")", r"\)").replace(".", r"\.")):
        smoke(settings, SAMPLES={entry: value})


@pytest.mark.parametrize("key, entry, message", [
    ("SAMPLES", "shop.Product.nope", "ORM_BRIDGE['SAMPLES'] names 'shop.Product.nope', which is not a field of an "
                                     "installed model"),
    ("SMOKE_SKIP", "shop.Nope", "ORM_BRIDGE['SMOKE_SKIP'] names 'shop.Nope', which is not an installed model"),
])
def test_unknown_entries_stop(settings, key, entry, message):
    settings.ORM_BRIDGE = {key: {entry: 1} if key == "SAMPLES" else [entry]}
    with pytest.raises(ExportError, match=message.replace("[", r"\[").replace("]", r"\]").replace(".", r"\.")):
        describe()


def test_a_skipped_model_is_named_and_not_inserted(settings):
    text = smoke(settings, SMOKE_SKIP=["shop.Shop"])
    assert "    // Not inserted: shop.Shop (ORM_BRIDGE['SMOKE_SKIP']).\n" in text
    assert "    // Not inserted: shop.Product, which needs a row of shop.Shop.\n" in text
    assert '    println!("smoke: skipped shop.Shop, shop.Product, shop.Shop_categories (ORM_BRIDGE[\'SMOKE_SKIP\'] and what needs them)");\n' \
        in text
    assert "    // shop.Shop\n" not in text and "models::shop::shop::delete_cascade" not in text


def test_a_relation_has_no_sample(settings):
    # review M9: the smoke test makes the related row; a sample would be ignored
    settings.ORM_BRIDGE = {"SAMPLES": {"shop.Product.shop": 999999}}
    with pytest.raises(ExportError, match=re.escape(
            "ORM_BRIDGE['SAMPLES'] names 'shop.Product.shop', a relation: its value in the smoke test is the "
            "row the test makes")):
        describe()


def test_samples_must_be_a_dict(settings):
    # review M14
    settings.ORM_BRIDGE = {"SAMPLES": [("shop.Product.title", "x")]}
    with pytest.raises(ExportError, match=re.escape(
            "ORM_BRIDGE['SAMPLES'] must be a dict of '<app>.<Model>.<field>': value, not list")):
        describe()
