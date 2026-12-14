"""Django's write-time behaviour in the generated crate: defaults, auto_now, bulk writes, on_delete."""

import os
import shutil
import subprocess
import sys
import uuid
from pathlib import Path
from types import SimpleNamespace
from urllib.parse import quote

import psycopg
import pytest
from django.conf import settings

from django_orm_bridge.export import describe
from django_orm_bridge.generate import write
from django_orm_bridge.targets import TargetError, get_target
from django_orm_bridge.targets.seaorm.writes import constant
from tests.helpers import REPO, cargo, field, model, relation, render, write_native_members

PYTHON = Path(__file__).resolve().parents[1]


def test_a_string_default_is_one_rust_literal(crate):
    assert '"The \\"Corner\\" \\\\ Café"' in (crate / "src/generated/shop/shop.rs").read_text()


def test_write_defaults(crate):
    src = (crate / "src/generated/shop/shop.rs").read_text()
    assert "pub fn apply_write_defaults(model: &mut ActiveModel, insert: bool) {\n" in src
    assert ("    if insert && model.name.is_not_set() {\n"
            '        model.name = sea_orm::ActiveValue::Set("The \\"Corner\\" \\\\ Café".to_owned());\n'
            "    }\n") in src
    assert "        model.meta = sea_orm::ActiveValue::Set(serde_json::json!({}));\n" in src
    assert "        model.opened = sea_orm::ActiveValue::Set(now);\n" in src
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
    assert "use super::{ActiveModel, Model, ShopShared, apply_write_defaults};" in src
    assert ("#[async_trait]\nimpl ActiveModelBehavior for ActiveModel {\n"
            "    async fn before_save<C: ConnectionTrait>(mut self, _db: &C, insert: bool) -> Result<Self, DbErr> {\n"
            "        apply_write_defaults(&mut self, insert);\n        Ok(self)\n    }\n}\n") in src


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
    ]
    return desc


def test_supported_and_python_only_defaults():
    src = render(with_more_defaults()).always["src/generated/shop/product.rs"]
    assert "        model.code = sea_orm::ActiveValue::Set(django_orm_bridge::uuid4());\n" in src
    assert "    // default tests.example.make_slug is Python-only: set this column yourself (slug)\n" in src
    assert "model.slug =" not in src
    assert "    // default 1099511627776 has no Rust value of i32: set this column yourself (big)\n" in src
    assert "model.big =" not in src
    assert "        model.ratio = sea_orm::ActiveValue::Set(Some(1e+20));\n" in src
    assert ('        model.tags = sea_orm::ActiveValue::Set(serde_json::json!({"a\\"b": ["\\\\", null, true, 1.5]}));\n'
            ) in src
    assert "        model.items = sea_orm::ActiveValue::Set(serde_json::json!([]));\n" in src
    assert "        model.since = sea_orm::ActiveValue::Set(django_orm_bridge::today());\n" in src


@pytest.mark.rust
def test_more_defaults_compile(tmp_path):
    write(render(with_more_defaults()), tmp_path)
    write_native_members(tmp_path)
    result = cargo(tmp_path, "clippy", "--all-targets", "--", "-D", "warnings", bridge_path=REPO / "rust")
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
    assert "state.delete(move |db| {" in src   # nothing is written while collecting


def test_a_relation_to_a_model_that_is_not_exported_stops():
    desc = describe()
    relation(desc, "shop.Product", "shop")["to"] = "shop.Gone"
    with pytest.raises(TargetError, match=r"^shop\.Product\.shop points to shop\.Gone, which is not exported$"):
        get_target("seaorm").render(desc, crate_name="x", bridge_crate="{}")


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
    result = cargo(tmp_path, "clippy", "--all-targets", "--", "-D", "warnings", bridge_path=REPO / "rust")
    assert result.returncode == 0, result.stderr
    assert "warning" not in result.stderr, result.stderr


def test_set_default_without_a_constant_default_stops():
    desc = describe()
    relation(desc, "shop.Product", "shop")["on_delete"] = "SET_DEFAULT"
    with pytest.raises(TargetError, match=r"^shop\.Product\.shop: on_delete SET_DEFAULT needs a constant default"):
        render(desc)


# --- against a database ---------------------------------------------------------------------------


@pytest.fixture
def migrated_database():
    """A fresh database on the test server, migrated for the example project; its URL. The Rust
    process cannot see the rows of pytest-django's test transaction, so it gets a database of its own."""
    server = settings.DATABASES["default"]
    name = f"bridge_writes_{uuid.uuid4().hex[:12]}"
    connect = {"host": server["HOST"], "port": server["PORT"], "user": server["USER"], "password": server["PASSWORD"]}
    with psycopg.connect(dbname="postgres", autocommit=True, **connect) as admin:
        admin.execute(f'CREATE DATABASE "{name}"')
        try:
            env = {**os.environ, "BRIDGE_DB_NAME": name, "DJANGO_SETTINGS_MODULE": "tests.example.settings",
                   "PYTHONPATH": str(PYTHON)}
            migrate = subprocess.run([sys.executable, "-m", "django", "migrate", "--no-input"],
                                     cwd=PYTHON, env=env, capture_output=True, text=True, check=False)
            assert migrate.returncode == 0, migrate.stderr
            yield (f"postgres://{quote(server['USER'], safe='')}:{quote(server['PASSWORD'], safe='')}"
                   f"@{server['HOST']}:{server['PORT']}/{name}")
        finally:
            admin.execute(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)')


@pytest.mark.rust
def test_writes_against_the_database(crate, migrated_database):
    write_native_members(crate)
    (crate / "tests").mkdir()
    for name in ("writes", "deletes"):
        shutil.copy(PYTHON / f"tests/e2e/{name}.rs", crate / f"tests/{name}.rs")
    result = cargo(crate, "test", "--test", "writes", "--test", "deletes", bridge_path=REPO / "rust",
                   env={"DATABASE_URL": migrated_database})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "warning" not in result.stderr, result.stderr
    assert "test result: ok. 8 passed" in result.stdout, result.stdout   # writes.rs
    assert "test result: ok. 9 passed" in result.stdout, result.stdout   # deletes.rs, as tests/test_delete_rules.py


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
