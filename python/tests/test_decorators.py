import pytest
from django.db import models
from django.db.models import Count

from django_orm_bridge import expression, members_of, shared
from tests.conftest import make_product, make_shop
from tests.example.shapes.models import Club, Membership, Person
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


class _Base(models.Model):
    class Meta:
        abstract = True

    @property
    @shared
    def one(self) -> int:
        return 1

    @property
    @shared
    def two(self) -> int:
        return 2

    @expression(Count("products"))
    def total(self) -> int: ...


class _Child(_Base):
    class Meta:
        abstract = True

    @property
    @shared
    def three(self) -> int:
        return 3

    @property
    def two(self):
        return 22


def test_members_are_inherited_and_the_subclass_wins():
    assert [m.name for m in members_of(_Base)] == ["one", "two", "total"]
    assert [m.name for m in members_of(_Child)] == ["one", "total", "three"]


def test_expression_on_an_unsaved_row_says_so():
    with pytest.raises(AttributeError, match=r"Shop\.product_count needs a saved row"):
        Shop().product_count
    assert not hasattr(Shop(), "product_count")


@pytest.mark.parametrize("decorate", [lambda: shared(rust="nativ"), lambda: expression(Count("x"), rust="Native")])
def test_rust_must_be_generated_or_native(decorate):
    with pytest.raises(ValueError, match=r'^rust must be "generated" or "native", not \'(nativ|Native)\'$'):
        decorate()


def test_an_expression_reads_rows_its_default_manager_leaves_out(db):
    # the export compiles the expression on `_base_manager`, and so does reading it
    hidden = Club.objects.create(name="")
    assert not Club.objects.filter(pk=hidden.pk).exists()
    Membership.objects.create(club=hidden, person=Person.objects.create(name="p"))
    assert hidden.member_count == 1
