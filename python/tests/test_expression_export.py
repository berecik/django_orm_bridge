import pytest
from django.db import connection
from django.db.models import Count

from django_orm_bridge import expression
from django_orm_bridge.export import ExportError, _member, describe, dumps
from tests.conftest import make_product, make_shop
from tests.example.shop.models import Shop
from tests.helpers import member, member_desc


@pytest.fixture
def desc():
    return describe()


def test_sql_is_a_correlated_scalar_subquery(desc):
    sql = member_desc(desc, "shop.Shop", "product_count")["sql"]
    assert sql.startswith("(SELECT") and '"shop_shop"."id"' in sql and "%s" not in sql


def test_sql_gives_the_same_value_as_python():
    shop = make_shop(); make_product(shop); make_product(shop); other = make_shop()
    sql = member_desc(describe(), "shop.Shop", "product_count")["sql"]
    with connection.cursor() as c:
        c.execute(f'SELECT id, {sql} FROM shop_shop ORDER BY {sql} DESC')
        assert c.fetchall() == [(shop.pk, 2), (other.pk, 0)]
        c.execute(f'SELECT id FROM shop_shop WHERE {sql} = 0')
        assert c.fetchall() == [(other.pk,)]


def test_literal_parameters_are_inlined(desc):
    sql = member_desc(desc, "shop.Shop", "cheap_count")["sql"]
    assert "500" in sql and "'it''s%'" in sql and "%s" not in sql


def test_description_stays_deterministic():
    assert dumps(describe()) == dumps(describe())


def test_native_expression_keeps_sql_and_a_failure_drops_it():
    class Broken:
        def as_sql(self, compiler, connection):
            raise ValueError("boom")

    def make(rust):
        @expression(Count("products"), rust=rust)
        def total(self) -> int: ...
        return total.member

    assert "sql" in _member(Shop, make("native"), connection)

    # an expression the secret check cannot analyse is refused, native or not (it fails closed;
    # before 0.5 a native one whose SQL failed was exported without it)
    bad = make("native"); bad.expr = Broken()
    with pytest.raises(ExportError, match=r"shop\.Shop\.total: the expression cannot be checked for secret fields"):
        _member(Shop, bad, connection)
    bad.rust = "generated"
    with pytest.raises(ExportError, match=r"shop\.Shop\.total: the expression cannot be checked for secret fields"):
        _member(Shop, bad, connection)
