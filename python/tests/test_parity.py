"""`manage.py orm_bridge parity`: the Python values of the generated shared members, row by row."""

import datetime
import json
import tomllib

import pytest
from django.apps import apps
from django.core.management import CommandError, call_command

from django_orm_bridge.export import describe
from django_orm_bridge.generate import write
from django_orm_bridge.parity import ParityError, _key
from tests.conftest import make_product, make_shop
from tests.example.shop.models import Product
from tests.helpers import REPO, SEAORM, cargo, render, write_native_members


def parity(tmp_path):
    out = tmp_path / "deep" / "parity.json"
    call_command("orm_bridge", "parity", "--out", str(out))
    return json.loads(out.read_text(encoding="utf-8"))


# the members that do not use the database
PURE = {"label", "tier", "lon", "lat", "picture"}


def test_every_generated_shared_member_of_every_row(tmp_path, settings):
    settings.MEDIA_URL = "https://cdn.example/media/"
    shop = make_shop(0.1, -2.5, logo="logos/a b.png")
    tea = make_product(shop, title='Tea "green"', price_cents=250)
    entries = [e for e in parity(tmp_path) if e["member"] in PURE]
    assert entries == [
        {"model": "shop.Product", "pk": tea.pk, "member": "label", "value": 'Tea "green" (2.5)'},
        {"model": "shop.Product", "pk": tea.pk, "member": "tier", "value": "standard"},
        {"model": "shop.Shop", "pk": shop.pk, "member": "lon", "value": 0.1},
        {"model": "shop.Shop", "pk": shop.pk, "member": "lat", "value": -2.5},
        {"model": "shop.Shop", "pk": shop.pk, "member": "picture",
         "value": "https://cdn.example/media/logos/a%20b.png"},
    ]   # score is native: Rust has no generated body to compare


def test_members_that_use_the_database_are_read_on_the_plain_instance(tmp_path):
    shop = make_shop()
    cheap = make_product(shop, title="Tea", price_cents=100)
    dear = make_product(shop, title="Tray", price_cents=900, note="x")
    empty = make_shop()
    found = {(e["pk"], e["member"]): e for e in parity(tmp_path) if e["model"] == "shop.Shop"}
    assert found[shop.pk, "product_total"]["value"] == 2
    assert found[shop.pk, "busy"]["value"] is False
    # rows as their keys; a queryset as its keys in order, an unordered one marked so
    assert found[shop.pk, "cheap_products"] == {"model": "shop.Shop", "pk": shop.pk, "member": "cheap_products",
                                               "value": [cheap.pk]}
    assert found[shop.pk, "last_product"]["value"] == dear.pk
    assert found[empty.pk, "last_product"]["value"] is None
    assert found[shop.pk, "leaf_categories"] == {"model": "shop.Shop", "pk": shop.pk, "member": "leaf_categories",
                                                "value": [], "ordered": False}
    assert found[shop.pk, "titles"]["value"] == ["Tea", "Tray"]
    assert found[shop.pk, "first_title"]["value"] == "Tea"
    # Django's DoesNotExist and MultipleObjectsReturned are values, which the stores must give too
    assert found[shop.pk, "tea"]["value"] == {"error": "MultipleObjectsReturned"}
    assert found[empty.pk, "tea"]["value"] == {"error": "DoesNotExist"}


def test_floats_round_trip_and_none_is_null(tmp_path):
    shop = make_shop(0.1 + 0.2, 1e-7)
    entries = {e["member"]: e for e in parity(tmp_path) if e["pk"] == shop.pk}
    assert entries["lon"]["value"] == 0.1 + 0.2
    assert entries["lat"]["value"] == 1e-7
    assert entries["picture"]["value"] is None
    text = (tmp_path / "deep" / "parity.json").read_text(encoding="utf-8")
    assert "0.30000000000000004" in text


def replace(monkeypatch, name, get):
    """Product's member `name` computed by `get` instead: the same translation, another Python value."""
    get.__orm_bridge__ = Product.__dict__[name].fget.__orm_bridge__
    monkeypatch.setattr(Product, name, property(get))


def test_a_member_that_raises_records_the_exception_class(tmp_path, monkeypatch):
    product = make_product(make_shop(), price_cents=0)

    def tier(self):
        raise ZeroDivisionError("division by zero")

    replace(monkeypatch, "tier", tier)
    entries = [e for e in parity(tmp_path) if e["model"] == "shop.Product" and e["member"] in PURE]
    assert entries == [
        {"model": "shop.Product", "pk": product.pk, "member": "label", "value": "Thing (0.0)"},
        {"model": "shop.Product", "pk": product.pk, "member": "tier", "error": "ZeroDivisionError"},
    ]


def test_an_overflow_is_recorded_too(tmp_path, monkeypatch):
    product = make_product(make_shop())
    replace(monkeypatch, "tier", lambda self: 10 ** 400 / 1)
    assert [e for e in parity(tmp_path) if e["member"] == "tier"] == [
        {"model": "shop.Product", "pk": product.pk, "member": "tier", "error": "OverflowError"}]


def test_any_other_exception_stops(tmp_path, monkeypatch):
    product = make_product(make_shop())

    def tier(self):
        raise KeyError("x")

    replace(monkeypatch, "tier", tier)
    with pytest.raises(CommandError, match=rf"^shop\.Product pk {product.pk} tier: raised KeyError: 'x'$"):
        parity(tmp_path)


@pytest.mark.parametrize("pk", [datetime.date(2020, 1, 1), True, b"k"])
def test_a_key_without_a_json_form_stops(pk):
    with pytest.raises(ParityError, match=r"^shop\.X: the primary key .* has no JSON form; "
                                          r"the parity test cannot compare shop\.X$"):
        _key(pk, "shop.X")


@pytest.mark.parametrize(("value", "written"), [
    (float("inf"), {"float": "inf"}), (float("-inf"), {"float": "-inf"}), (float("nan"), {"float": "nan"}),
])
def test_a_float_json_has_no_number_for(tmp_path, monkeypatch, value, written):
    make_product(make_shop())
    replace(monkeypatch, "tier", lambda self: value)
    assert [e["value"] for e in parity(tmp_path) if e["member"] == "tier"] == [written]


def test_a_value_json_cannot_hold_stops(tmp_path, monkeypatch):
    make_product(make_shop())
    replace(monkeypatch, "tier", lambda self: b"bytes")
    with pytest.raises(CommandError, match=r"^shop\.Product\.tier: the value b'bytes' of the row \d+ is not "
                                           r"None, a bool, an int, a float or a str$"):
        parity(tmp_path)


def test_the_generated_parity_test_compares_the_generated_bodies():
    src = render(describe()).always["tests/parity.rs"]
    assert src.startswith("// Generated by django_orm_bridge. Do not edit; changes are overwritten.\n")
    assert '    ("shop.Product", &["label", "tier", "shop_type", "shop_lon", "shop_size", "siblings"]),\n' in src
    assert '    ("shop.Shop", &["lon", "lat", "picture", "leaf_categories", ' in src   # score is native
    assert '                "label" => vec![("", models::shop::product::Generated(&row).label().py())],\n' in src
    # a member that uses the database: asked of SeaOrmStore and of a MemoryStore with the same rows
    assert ('async fn shop_shop_leaf_categories<S: Store>(row: &models::shop::shop::Model, store: &S) -> '
            'Result<Value, StoreError> {\n    let value = models::shop::shop::Generated(row).leaf_categories(store)'
            '.await?;\n    Ok(keys(&value.to_vec().await?))\n}') in src
    assert '("MemoryStore", outcome(shop_shop_leaf_categories(&row, memory).await)?),' in src
    assert "    memory.mark_all_complete()?;\n" in src
    assert 'std::env::var("BRIDGE_PARITY_FILE")' in src


def test_the_crate_parses_floats_exactly(crate):
    serde_json = tomllib.loads((crate / "Cargo.toml").read_text())["dependencies"]["serde_json"]
    assert serde_json["features"] == ["float_roundtrip"]


@pytest.mark.rust
def test_a_crate_without_generated_members_compiles(tmp_path):
    desc = describe()
    for m in desc["models"]:
        m["members"] = []
    rendered = render(desc)
    assert "// no model has a generated shared member" in rendered.always["tests/parity.rs"]
    write(rendered, tmp_path)
    result = cargo(tmp_path, "clippy", "--all-targets", *SEAORM, "--", "-D", "warnings", bridge_path=REPO / "rust")
    assert result.returncode == 0, result.stderr
    assert "warning" not in result.stderr, result.stderr


@pytest.mark.rust
def test_a_uuid_key_compiles(tmp_path):
    desc = describe()
    pk = next(f for m in desc["models"] if m["name"] == "Product" for f in m["fields"] if f["name"] == "id")
    pk.update({"class": "django.db.models.UUIDField", "db_type": "uuid"})
    rendered = render(desc)
    assert "            let key = Uuid::parse_str(" in rendered.always["tests/parity.rs"]
    write(rendered, tmp_path)
    write_native_members(tmp_path)
    result = cargo(tmp_path, "clippy", "--all-targets", *SEAORM, "--", "-D", "warnings", bridge_path=REPO / "rust")
    assert result.returncode == 0, result.stderr
    assert "warning" not in result.stderr, result.stderr


# --- parity --rows: every row in the JSON form of the models ----------------------------------------


def rows(tmp_path, *args):
    out = tmp_path / "deep" / "rows.json"
    call_command("orm_bridge", "parity", "--rows", str(out), *args)
    return json.loads(out.read_text(encoding="utf-8"))


def row_of(entries, label, pk):
    return next(e["row"] for e in entries if e["model"] == label and e["row"]["id"] == pk)


def test_rows_are_written_in_the_json_form_of_the_models(tmp_path, settings):
    settings.TIME_ZONE = "Europe/Warsaw"
    shop = make_shop(19.9354, 50.054, logo="logos/a b.png", last_ip="192.168.0.1", type="café")
    shop.refresh_from_db()
    entries = rows(tmp_path)
    row = row_of(entries, "shop.Shop", shop.pk)
    assert row == {
        "id": shop.pk, "name": 'The "Corner" \\ Café', "type": "café",
        "location": {"srid": 4326, "wkt": "POINT (19.9354 50.054)"},
        "opened": row["opened"], "changed": row["changed"], "meta": {}, "last_ip": "192.168.0.1",
        "logo": "logos/a b.png", "logo_url": None, "owner_id": None,
    }
    # the current time zone's offset, as Django shows a datetime
    opened = datetime.datetime.fromisoformat(row["opened"])
    assert opened == shop.opened and opened.utcoffset() in (datetime.timedelta(hours=1), datetime.timedelta(hours=2))
    assert {e["model"] for e in entries} >= {"shop.Shop", "auth.Permission", "contenttypes.ContentType"}
    assert not (tmp_path / "deep" / "parity.json").exists()


def test_rows_of_the_types_json_has_no_value_for(tmp_path):
    from tests.example.shapes.models import Defaults

    defaults = Defaults.objects.create()
    row = row_of(rows(tmp_path), "shapes.Defaults", defaults.pk)
    assert row["price"] == "0.00"
    assert row["day"] == "2000-01-02"
    assert row["ref"] == "12345678-1234-5678-1234-567812345678"
    assert row["spot"] == {"srid": 4326, "wkt": "POINT (1.5 -2.25)"}
    assert datetime.datetime.fromisoformat(row["moment"]) == datetime.datetime(2000, 1, 3, 4, 5, 6, tzinfo=datetime.UTC)


def test_rows_carry_the_exact_bits_of_their_floats(tmp_path):
    from django_orm_bridge.parity import float_bits
    from tests.example.shapes.models import Reading

    small = Reading.objects.create(value=0.1, maybe=None)
    negative = Reading.objects.create(value=-0.0, maybe=5e-324)
    entries = {e["row"]["id"]: e for e in rows(tmp_path) if e["model"] == "shapes.Reading"}
    assert entries[small.pk]["floats"] == {"value": "0x3fb999999999999a", "maybe": None}
    # the bits of what the database gave back (PostgreSQL may not keep the sign of a zero)
    stored = Reading.objects.get(pk=negative.pk).value
    assert entries[negative.pk]["floats"] == {"value": float_bits(stored), "maybe": "0x0000000000000001"}
    assert float_bits(-0.0) == "0x8000000000000000" and float_bits(0.0) == "0x0000000000000000"
    assert entries[small.pk]["row"] == {"id": small.pk, "value": 0.1, "maybe": None}
    assert float_bits(1.0) == "0x3ff0000000000000"
    # a model without float columns has no "floats"
    assert all("floats" not in e for e in rows(tmp_path) if e["model"] != "shapes.Reading")


def test_parity_and_rows_in_one_run(tmp_path):
    make_product(make_shop())
    out = tmp_path / "parity.json"
    entries = rows(tmp_path, "--out", str(out))
    assert any(e["model"] == "shop.Product" for e in entries)
    assert json.loads(out.read_text(encoding="utf-8"))


def test_parity_needs_a_file_to_write():
    with pytest.raises(CommandError, match=r"^pass --out, --rows or both$"):
        call_command("orm_bridge", "parity")


@pytest.mark.parametrize(("value", "written"), [
    (datetime.datetime(2026, 12, 14, 10, 0, tzinfo=datetime.timezone(datetime.timedelta(hours=1))),
     "2026-12-14T10:00:00+01:00"),
    (datetime.datetime(2026, 12, 14, 10, 0, 0, 120000, tzinfo=datetime.UTC), "2026-12-14T10:00:00.120000+00:00"),
    (datetime.datetime(2026, 12, 14, 20, 23, 7, tzinfo=datetime.UTC), "2026-12-14T20:23:07+00:00"),
    (datetime.datetime(2026, 12, 14, 10, 0, 0, 5, tzinfo=datetime.timezone(-datetime.timedelta(hours=5, minutes=30))),
     "2026-12-14T10:00:00.000005-05:30"),
    (datetime.date(33, 2, 1), "0033-02-01"),
    (datetime.time(4, 5, 6), "04:05:06"),
    (datetime.time(4, 5, 6, 7000), "04:05:06.007000"),
    (datetime.time(4, 5, 6, 7), "04:05:06.000007"),
])
def test_dates_and_times_are_written_as_django_writes_them(value, written):
    from django.utils import timezone

    from django_orm_bridge.parity import row_value

    # a datetime is written in the current time zone: here its own
    with timezone.override(getattr(value, "tzinfo", None) or "UTC"):
        assert row_value(value, "x") == written


@pytest.mark.parametrize(("wkt", "written"), [
    ("POINT (1 2)", "POINT (1 2)"),
    ("POINT (0.30000000000000004 1e-7)", "POINT (0.30000000000000004 0.0000001)"),
    ("POINT (-0 1e20)", "POINT (-0 100000000000000000000)"),
    ("LINESTRING (0 0, 1 1.5)", "LINESTRING (0 0, 1 1.5)"),
    ("POLYGON ((0 0, 4 0, 4 4, 0 0), (1 1, 2 1, 2 2, 1 1))", "POLYGON ((0 0, 4 0, 4 4, 0 0), (1 1, 2 1, 2 2, 1 1))"),
    ("MULTIPOINT ((1 2), (3 4))", "MULTIPOINT ((1 2), (3 4))"),
    ("MULTIPOLYGON (((0 0, 4 0, 4 4, 0 0)))", "MULTIPOLYGON (((0 0, 4 0, 4 4, 0 0)))"),
    ("GEOMETRYCOLLECTION (POINT (1 2), LINESTRING (0 0, 1 1))", "GEOMETRYCOLLECTION (POINT (1 2), LINESTRING (0 0, 1 1))"),
    ("POLYGON EMPTY", "POLYGON EMPTY"),
    ("GEOMETRYCOLLECTION EMPTY", "GEOMETRYCOLLECTION EMPTY"),
])
def test_geometries_are_written_as_the_support_crate_writes_them(wkt, written):
    from django.contrib.gis.geos import GEOSGeometry

    from django_orm_bridge.parity import row_value

    assert row_value(GEOSGeometry(wkt, srid=4326), "x") == {"srid": 4326, "wkt": written}
    assert row_value(GEOSGeometry("POINT (1 2)"), "x") == {"srid": None, "wkt": "POINT (1 2)"}


@pytest.mark.parametrize("value", [float("inf"), float("nan")])
def test_a_row_float_json_has_no_number_for_stops(value):
    from django_orm_bridge.parity import row_value

    with pytest.raises(ParityError, match=r"^shop\.X\.f: .* has no JSON number$"):
        row_value(value, "shop.X.f")


def test_a_naive_datetime_stops():
    from django_orm_bridge.parity import row_value

    with pytest.raises(ParityError, match=r"^shop\.Shop\.opened holds a naive datetime; the JSON form needs an "
                                          r"offset \(USE_TZ\)$"):
        row_value(datetime.datetime(2026, 12, 14, 10, 0), "shop.Shop.opened")


def test_rows_without_use_tz_stop(tmp_path, settings):
    make_shop()
    settings.USE_TZ = False
    with pytest.raises(CommandError, match=r"^shop\.Shop\.opened holds a naive datetime; the JSON form needs an "
                                           r"offset \(USE_TZ\)$"):
        rows(tmp_path)


def test_members_answer_the_same_with_and_without_the_view(tmp_path):
    # the proof compares with Django on the plain instance; the view must give the same answers
    from django_orm_bridge.models import is_shared_model, shared_view
    from django_orm_bridge.parity import _read, _rows_json
    from tests.e2e.rows import load

    load()
    compared = 0
    for desc in describe()["models"]:
        model = apps.get_model(f"{desc['app']}.{desc['name']}")
        names = [m["name"] for m in desc["members"] if m.get("database", "none") != "none"]
        if not names or not is_shared_model(model):
            continue
        for row in model.objects.order_by("pk"):
            for name in names:
                answers = []
                for subject in (row, shared_view(row)):
                    try:
                        answers.append(_rows_json(_read(subject, model, name), model._meta.label, name))
                    except Exception as error:   # DoesNotExist, MultipleObjectsReturned
                        answers.append(type(error).__name__)
                assert answers[0] == answers[1], (model, row.pk, name, answers)
                compared += 1
    assert compared > 200
