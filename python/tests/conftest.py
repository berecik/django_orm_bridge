import pytest
from django.contrib.gis.geos import Point

from tests.example.shop.models import Product, Shop
from tests.helpers import generate


def make_shop(x=0.0, y=0.0, **kwargs):
    return Shop.objects.create(location=Point(x, y, srid=4326), **kwargs)


def make_product(shop, **kwargs):
    kwargs.setdefault("title", "Thing")
    return Product.objects.create(shop=shop, **kwargs)


@pytest.fixture(autouse=True)
def _database(db):
    """Compiling an @expression to SQL needs a database connection, so every test has one."""


@pytest.fixture
def crate(tmp_path):
    """The example project's crate, generated into a fresh directory."""
    out = tmp_path / "models"
    generate(out)
    return out
