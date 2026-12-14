"""The rows of the end-to-end database, written through the Django ORM before the crate's tests run.

They make the translated members interesting: file URLs joined to `MEDIA_URL` (with a space),
an empty file name, URLs and NULLs; prices that divide to exact and inexact floats, zero and below
zero, on both sides of the premium tier; titles with unicode, quotes and braces.
"""

from django.contrib.gis.geos import Point

from tests.example.shop.models import Product, Shop

SHOPS = [
    {"location": Point(21.0122, 52.2297, srid=4326), "logo": "logos/a b.png", "last_ip": "192.168.0.1"},
    {"location": Point(-0.1276, 51.5072, srid=4326), "logo_url": "https://example.com/l.png", "type": "café"},
    {"location": Point(0.1, 0.2, srid=4326), "logo": "", "logo_url": "https://example.com/empty.png"},
    {"location": Point(0, 0, srid=4326), "logo": "logos/ł ó/x.png", "logo_url": "https://example.com/unused.png"},
    {"location": Point(-180, -90, srid=4326), "type": ""},
]
PRODUCTS = [
    ("Tea", 250),
    ("Zażółć gęślą jaźń", 0),
    ('He said "hi"', 9999),
    ("it's", 10000),
    ("{braces} \\ back", -5),
    ("pizza 🍕", 12345),
    ("", 1),
    ("third", 333),
]


def load():
    shops = [Shop.objects.create(**values) for values in SHOPS]
    for i, (title, price) in enumerate(PRODUCTS):
        Product.objects.create(shop=shops[i % 2], title=title, price_cents=price)
