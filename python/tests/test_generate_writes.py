"""Django's write-time behaviour in the generated crate: defaults, auto_now, bulk writes, on_delete."""

from types import SimpleNamespace

import pytest

from django_orm_bridge.export import describe
from django_orm_bridge.generate import write
from django_orm_bridge.targets import TargetError, get_target
from django_orm_bridge.targets.rust.writes import _shown, constant
from tests.helpers import REPO, SEAORM, cargo, field, model, relation, render, write_native_members


def test_a_string_default_is_one_rust_literal(crate):
    assert '"The \\"Corner\\" \\\\ Café"' in (crate / "src/generated/shop/shop.rs").read_text()


def test_write_defaults(crate):
    src = (crate / "src/generated/shop/shop.rs").read_text()
    assert "pub fn apply_write_defaults(model: &mut ActiveModel, insert: bool) {\n" in src
    assert ("    if insert && model.name.is_not_set() {\n"
            '        model.name = sea_orm::ActiveValue::Set("The \\"Corner\\" \\\\ Café".to_owned());\n'
            "    }\n") in src
    assert "        model.meta = sea_orm::ActiveValue::Set(serde_json::json!({}));\n" in src
    # auto_now_add: set on insert even over a value given, as Django's pre_save does
    assert "    if insert {\n        model.opened = sea_orm::ActiveValue::Set(now);\n    }\n" in src
    assert "model.opened.is_not_set()" not in src
    assert "    model.changed = sea_orm::ActiveValue::Set(now);\n" in src
    user = (crate / "src/generated/auth/user.rs").read_text()
    assert "        model.is_active = sea_orm::ActiveValue::Set(true);\n" in user
    assert "        model.date_joined = sea_orm::ActiveValue::Set(now);\n" in user


def test_a_model_without_write_defaults():
    src = render(describe()).always["src/generated/shop/category.rs"]
    assert "pub fn apply_write_defaults(_model: &mut ActiveModel, _insert: bool) {}\n" in src
    assert "pub fn update_many() -> sea_orm::UpdateMany<Entity> {\n    Entity::update_many()\n}\n" in src


def test_the_custom_scaffold_applies_the_write_defaults(crate):
    src = (crate / "src/custom/shop/shop.rs").read_text()
    assert ("impl sea_orm::ActiveModelBehavior for super::ActiveModel {\n"
            "    async fn before_save<C: sea_orm::ConnectionTrait>(mut self, _db: &C, insert: bool) "
            "-> Result<Self, sea_orm::DbErr> {\n"
            "        super::apply_write_defaults(&mut self, insert);\n        Ok(self)\n    }\n}\n") in src


def with_more_defaults():
    """The description with defaults the example models do not have."""
    desc = describe()
    product = model(desc, "shop.Product")
    title = field(desc, "shop.Product", "title")
    product["fields"] += [
        {**title, "name": "code", "column": "code", "class": "django.db.models.UUIDField",
         "default": {"kind": "callable", "path": "uuid.uuid4"}},
        {**title, "name": "slug", "column": "slug", "default": {"kind": "callable", "path": "tests.example.make_slug"}},
        {**title, "name": "ratio", "column": "ratio", "class": "django.db.models.FloatField", "null": True,
         "default": {"kind": "constant", "value": 1e20}},
        {**title, "name": "tags", "column": "tags", "class": "django.db.models.JSONField",
         "default": {"kind": "constant", "value": {"a\"b": ["\\", None, True, 1.5]}}},
        {**title, "name": "items", "column": "items", "class": "django.db.models.JSONField",
         "default": {"kind": "callable", "path": "builtins.list"}},
        {**title, "name": "since", "column": "since", "class": "django.db.models.DateField", "auto_now_add": True},
        {**title, "name": "big", "column": "big", "class": "django.db.models.IntegerField",
         "default": {"kind": "constant", "value": 2 ** 40}},
        {**title, "name": "blob", "column": "blob", "class": "django.db.models.BinaryField",
         "default": {"kind": "opaque", "repr": "b'\\x00\\n'"}},
        {**title, "name": "part", "column": "part", "default": {"kind": "callable", "path": None,
                                                                "of": "functools.partial"}},
        {**title, "name": "naive", "column": "naive", "class": "django.db.models.DateTimeField",
         "default": {"kind": "constant", "type": "datetime", "value": "2000-01-01T00:00:00"}},
        {**title, "name": "at", "column": "at", "class": "django.db.models.TimeField",
         "default": {"kind": "constant", "type": "time", "value": "12:30:00.000005"}},
        {**title, "name": "far", "column": "far", "class": "django.contrib.gis.db.models.PointField",
         "db_type": "geometry(POINT,4326)",
         "default": {"kind": "constant", "type": "point", "value": {"x": 1.0, "y": 2.0, "srid": 3857}}},
        {**title, "name": "line", "column": "line", "class": "django.contrib.gis.db.models.LineStringField",
         "db_type": "geometry(LINESTRING,4326)",
         "default": {"kind": "opaque", "repr": "GEOSGeometry('SRID=4326;LINESTRING (0 0, 1 1)')"}},
    ]
    return desc


def test_supported_and_python_only_defaults():
    src = render(with_more_defaults()).always["src/generated/shop/product.rs"]
    assert "        model.code = sea_orm::ActiveValue::Set(django_orm_bridge::__private::uuid4());\n" in src
    assert "    // default tests.example.make_slug is Python-only: set this column yourself (slug)\n" in src
    assert "model.slug =" not in src
    assert "    // default 1099511627776 has no Rust value of i32: set this column yourself (big)\n" in src
    assert "model.big =" not in src
    assert "        model.ratio = sea_orm::ActiveValue::Set(Some(1e+20));\n" in src
    assert ('        model.tags = sea_orm::ActiveValue::Set(serde_json::json!({"a\\"b": ["\\\\", null, true, 1.5]}));\n'
            ) in src
    assert "        model.items = sea_orm::ActiveValue::Set(serde_json::json!([]));\n" in src
    assert "    if insert {\n        model.since = sea_orm::ActiveValue::Set(django_orm_bridge::__private::today());\n" in src
    assert "        model.at = sea_orm::ActiveValue::Set(Time::from_hms_micro_opt(12, 30, 0, 5).unwrap());\n" in src


def test_defaults_without_a_rust_value_are_comments():
    src = render(with_more_defaults()).always["src/generated/shop/product.rs"]
    for comment in [
        "// default b'\\x00\\n' has no Rust value: set this column yourself (blob)",
        "// default <a functools.partial> is Python-only: set this column yourself (part)",
        # a naive datetime's instant depends on Django's TIME_ZONE
        "// default datetime '2000-01-01T00:00:00' has no Rust value of django_orm_bridge::types::DateTime: "
        "set this column yourself (naive)",
        # Django would transform a point of another SRID into the column's
        "// default point {'x': 1.0, 'y': 2.0, 'srid': 3857} has no Rust value of django_orm_bridge::Geometry: "
        "set this column yourself (far)",
        "// default GEOSGeometry('SRID=4326;LINESTRING (0 0, 1 1)') has no Rust value: set this column yourself (line)",
    ]:
        assert f"    {comment}\n" in src, comment
    for name in ("blob", "part", "naive", "far", "line"):
        assert f"model.{name} =" not in src, name
    assert _shown({"kind": "opaque", "repr": "<A\nB\r>"}) == "<A\\nB\\r>"   # a comment stays on one line


@pytest.mark.rust
def test_more_defaults_compile(tmp_path):
    write(render(with_more_defaults()), tmp_path)
    write_native_members(tmp_path)
    result = cargo(tmp_path, "clippy", "--all-targets", *SEAORM, "--", "-D", "warnings", bridge_path=REPO / "rust")
    assert result.returncode == 0, result.stderr
    assert "warning" not in result.stderr, result.stderr


def test_delete_cascade(crate):
    src = (crate / "src/generated/shop/shop.rs").read_text()
    assert "pub async fn delete_cascade<C: sea_orm::TransactionTrait>(db: &C, pk: i64)" in src
    assert "// shop.Product.shop: CASCADE\n" in src
    assert "// shop.Shop_categories.shop: CASCADE\n" in src
    user = (crate / "src/generated/auth/user.rs").read_text()
    assert ('return Err(django_orm_bridge::BridgeError::Protected { model: "auth.User", by: "shop.Shop.owner" });'
            ) in user
    category = (crate / "src/generated/shop/category.rs").read_text()
    assert "pub async fn delete_cascade<C: sea_orm::TransactionTrait>(db: &C, pk: String)" in category
    assert "// shop.Category.parent: SET_NULL\n" in category
    assert "// shop.Shop_categories.category: CASCADE\n" in category


def test_protect_is_checked_before_anything_else(crate):
    src = (crate / "src/generated/rules/holder.rs").read_text()
    assert src.index("// rules.X.b: PROTECT") < src.index("// rules.X.a: CASCADE")
    assert 'state.delete_of("rules.Holder", move |db| {' in src   # nothing is written while collecting


def test_a_relation_to_a_model_that_is_not_exported_stops():
    desc = describe()
    relation(desc, "shop.Product", "shop")["to"] = "shop.Gone"
    with pytest.raises(TargetError, match=r"^shop\.Product\.shop points to shop\.Gone, which is not exported$"):
        get_target("rust").render(desc, crate_name="x", bridge_crate="{}")


def with_other_on_deletes():
    """Product.shop as SET_DEFAULT with a constant default, a RESTRICT and a CASCADE self relation
    through a non-key field, and a relation left to the database."""
    desc = describe()
    product = model(desc, "shop.Product")
    shop_id = field(desc, "shop.Product", "shop_id")
    shop_id["default"] = {"kind": "constant", "value": 1}
    relation(desc, "shop.Product", "shop")["on_delete"] = "SET_DEFAULT"
    title = field(desc, "shop.Product", "title")
    product["fields"] += [
        {**title, "name": "base_title", "column": "base_title", "null": True, "class": "django.db.models.ForeignKey",
         "target_class": "django.db.models.CharField"},
        {**shop_id, "name": "keeper_id", "column": "keeper_id", "null": True, "default": {"kind": "none"}},
        {**shop_id, "name": "mirror_id", "column": "mirror_id", "null": True, "default": {"kind": "none"}},
    ]
    base = {"kind": "foreign_key", "null": True, "db_on_delete": False, "related_name": None}
    product["relations"] += [
        {**base, "name": "base", "column": "base_title", "to": "shop.Product", "to_field": "title",
         "on_delete": "CASCADE"},
        {**base, "name": "keeper", "column": "keeper_id", "to": "shop.Shop", "to_field": "id", "on_delete": "RESTRICT"},
        {**base, "name": "mirror", "column": "mirror_id", "to": "shop.Shop", "to_field": "id", "on_delete": "CASCADE",
         "db_on_delete": True},
    ]
    return desc


def test_other_on_deletes():
    rendered = render(with_other_on_deletes())
    shop = rendered.always["src/generated/shop/shop.rs"]
    assert "// shop.Product.shop: SET_DEFAULT\n" in shop
    assert ".col_expr(crate::generated::shop::product::Column::ShopId, Expr::value(1i64))" in shop
    assert "// shop.Product.keeper: RESTRICT\n" in shop
    assert 'state.restrict("shop.Shop", "shop.Product.keeper", "shop.Product", ' in shop
    assert "// shop.Product.mirror: left to the database\n" in shop
    product = rendered.always["src/generated/shop/product.rs"]
    assert "// shop.Product.base: CASCADE\n" in product
    assert ".column(Column::Title)" in product   # the rows are found by the field the relation points to


@pytest.mark.rust
def test_other_on_deletes_compile(tmp_path):
    write(render(with_other_on_deletes()), tmp_path)
    write_native_members(tmp_path)
    result = cargo(tmp_path, "clippy", "--all-targets", *SEAORM, "--", "-D", "warnings", bridge_path=REPO / "rust")
    assert result.returncode == 0, result.stderr
    assert "warning" not in result.stderr, result.stderr


def test_set_default_without_a_constant_default_stops():
    desc = describe()
    relation(desc, "shop.Product", "shop")["on_delete"] = "SET_DEFAULT"
    with pytest.raises(TargetError, match=r"^shop\.Product\.shop: on_delete SET_DEFAULT needs a constant default"):
        render(desc)


@pytest.mark.parametrize(("cls", "null", "value", "rust"), [
    ("django.db.models.IntegerField", False, 3, "3i32"),
    ("django.db.models.BigIntegerField", True, -1, "Some(-1i64)"),
    ("django.db.models.SmallIntegerField", False, -32768, "-32768i16"),
    ("django.db.models.SmallIntegerField", False, 32768, None),
    ("django.db.models.IntegerField", False, 2 ** 31, None),
    ("django.db.models.BigIntegerField", False, -(2 ** 63) - 1, None),
    ("django.db.models.BooleanField", False, True, "true"),
    ("django.db.models.FloatField", False, 2, "2.0"),
    ("django.db.models.FloatField", False, float("nan"), None),
    ("django.db.models.CharField", True, None, "None"),
    ("django.db.models.CharField", False, None, None),
    ("django.db.models.CharField", False, "tab\there ł", '"tab\\there ł".to_owned()'),
    ("django.db.models.DecimalField", False, "1.50", '"1.50".parse::<Decimal>().unwrap()'),
    ("django.db.models.DecimalField", False, "x", None),
    ("django.db.models.UUIDField", False, "12345678-1234-5678-1234-567812345678",
     "Uuid::from_u128(0x12345678123456781234567812345678)"),
    ("django.db.models.JSONField", False, [1, {"k": float("inf")}], None),
    ("django.db.models.DateField", False, "2020-01-01", None),
])
def test_constant_defaults(cls, null, value, rust):
    f = {"name": "f", "column": "f", "class": cls, "null": null, "db_type": "numeric(5, 2)", "max_length": None,
         "pk": False, "target_class": None}
    assert constant(SimpleNamespace(label="shop.Product"), f, value) == rust


@pytest.mark.parametrize(("cls", "null", "tag", "value", "rust"), [
    ("django.db.models.DecimalField", False, "decimal", "0.00", '"0.00".parse::<Decimal>().unwrap()'),
    ("django.db.models.DecimalField", True, "decimal", "1E+2", 'Some("100".parse::<Decimal>().unwrap())'),
    ("django.db.models.DecimalField", False, "decimal", "NaN", None),
    ("django.db.models.UUIDField", False, "uuid", "12345678-1234-5678-1234-567812345678",
     "Uuid::from_u128(0x12345678123456781234567812345678)"),
    ("django.db.models.CharField", False, "uuid", "12345678-1234-5678-1234-567812345678", None),
    ("django.db.models.DateField", False, "date", "2000-01-02", "Date::from_ymd_opt(2000, 1, 2).unwrap()"),
    ("django.db.models.DateTimeField", False, "date", "2000-01-02", None),
    ("django.db.models.TimeField", False, "time", "01:02:03", "Time::from_hms_micro_opt(1, 2, 3, 0).unwrap()"),
    ("django.db.models.TimeField", False, "time", "01:02:03+01:00", None),
    ("django.db.models.DateTimeField", False, "datetime", "2000-01-03T04:05:06.000007+02:00",
     'django_orm_bridge::types::DateTime::parse_from_rfc3339("2000-01-03T04:05:06.000007+02:00").unwrap()'),
    ("django.db.models.DateTimeField", False, "datetime", "2000-01-03T04:05:06+00:00:30", None),
    ("django.db.models.DateTimeField", False, "datetime", "2000-01-03T04:05:06", None),
    ("django.contrib.gis.db.models.PointField", True, "point", {"x": -0.5, "y": 1e+20, "srid": 4326},
     "Some(django_orm_bridge::Geometry::point(-0.5, 1e+20, 4326))"),
    ("django.contrib.gis.db.models.PointField", False, "point", {"x": float("inf"), "y": 0.0, "srid": 4326}, None),
    ("django.contrib.gis.db.models.PointField", False, "point", {"x": 0.0, "y": 0.0, "srid": None}, None),
])
def test_constant_defaults_with_a_type(cls, null, tag, value, rust):
    f = {"name": "f", "column": "f", "class": cls, "null": null, "db_type": "numeric(5, 2)", "max_length": None,
         "pk": False, "target_class": None}
    if "gis" in cls:
        f["db_type"] = "geography(POINT,4326)"
    assert constant(SimpleNamespace(label="shop.Product"), f, value, tag) == rust
