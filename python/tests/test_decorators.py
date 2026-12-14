import pytest

from django_orm_bridge import members_of, shared
from tests.conftest import make_product, make_shop
from tests.example.shop.models import Shop


def test_shared_leaves_python_behaviour_alone(db):
    assert make_shop(x=21.0, y=52.0).lon == 21.0


def test_members_are_found_in_order():
    assert [m.name for m in members_of(Shop)][:2] == ["lon", "lat"]
    assert members_of(Shop)[-1].kind == "expression"


def test_expression_runs_one_query_for_a_plain_row(db, django_assert_num_queries):
    shop = make_shop()
    make_product(shop)
    make_product(shop)
    fresh = Shop.objects.get(pk=shop.pk)
    with django_assert_num_queries(1):
        assert fresh.product_count == 2


def test_expression_uses_the_annotation_when_loaded_with_it(db, django_assert_num_queries):
    shop = make_shop()
    make_product(shop)
    row = Shop.objects.annotate(product_count=Shop.product_count.expr).get(pk=shop.pk)
    with django_assert_num_queries(0):
        assert row.product_count == 1


def test_annotation_is_required():
    with pytest.raises(TypeError, match="a return type annotation is required"):
        shared(lambda self: 1)
