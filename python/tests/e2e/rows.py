"""The rows of the end-to-end database, written through the Django ORM before the crate's tests run.

They make the translated members interesting: file URLs joined to `MEDIA_URL` (with a space),
an empty file name, URLs and NULLs; prices that divide to exact and inexact floats, zero and below
zero, on both sides of the premium tier; titles with unicode, quotes and braces. The unusual
shapes of `tests/example/shapes`: a parent row on its own and under children, a user-like row with
and without an email, rows keyed by UUIDs, places on a geography column (one at the real model's
default point), a row of every constant default left as Django writes it, and awkward floats. Their
JSON form (the serde test) carries floats in a float column and in a JSON column, a decimal with
trailing zeros and datetimes off UTC.
"""

from django.contrib.gis.geos import Point, Polygon

from tests.example.shapes.models import Account, Area, Base, Child, Defaults, Place, Reading, Token
from tests.example.shop.models import Category, Product, Shop

SHOPS = [
    {"location": Point(21.0122, 52.2297, srid=4326), "logo": "logos/a b.png", "last_ip": "192.168.0.1",
     "meta": {"rating": 0.1, "big": 1e300, "mixed": [1, 2.5, None, "x"]}},
    {"location": Point(-0.1276, 51.5072, srid=4326), "logo_url": "https://example.com/l.png", "type": "café"},
    {"location": Point(0.1, 0.2, srid=4326), "logo": "", "logo_url": "https://example.com/empty.png"},
    {"location": Point(0, 0, srid=4326), "logo": "logos/ł ó/x.png", "logo_url": "https://example.com/unused.png"},
    {"location": Point(-180, -90, srid=4326), "type": ""},
]
# doubles whose shortest text is long, tiny, huge, negative, an integer, and a NULL
READINGS = [(0.1, None), (0.1 + 0.2, 1e-7), (1.7976931348623157e308, -2.5e-300), (-0.0, 5e-324), (-123.456, 3.0)]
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

# Kraków, Gdańsk and Berlin are about 252, 284 and 517 km from Warsaw: no threshold of the queries
# lies within 0.5 % of a distance
PLACES = [("Kraków", 19.9450, 50.0647), ("Gdańsk", 18.6466, 54.3520), ("Berlin", 13.4050, 52.5200)]


# ẞ (no simple lower/upper pair with ß), İ (whose lower case is two code points in Rust), dotless
# ı, a final sigma, the Kelvin sign; then %, _ and \ in a value
CASE_SLUGS = ["ẞ", "İstanbul", "ı", "ΟΔΟΣ", "\u212a", "50%_off\\x", "50 off"]


def load():
    shops = [Shop.objects.create(**values) for values in SHOPS]
    for i, (title, price) in enumerate(PRODUCTS):
        Product.objects.create(shop=shops[i % 2], title=title, price_cents=price)
    # the first rows of Defaults and Place: tests/e2e/writes.rs compares rows Rust inserts with them
    Defaults.objects.create()
    Place.objects.create(title="django defaults")
    Place.objects.create(title="Warsaw", location=Point(21.0122, 52.2297, srid=4326), type="city")
    Area.objects.create(shape=Polygon(((0, 0), (1, 0), (1, 1), (0, 0)), srid=4326))
    Base.objects.create(name="Plain")
    Child.objects.create(name="Kid", extra="EXTRA")
    Child.objects.create(name="ünïcode", extra="Mixed Case")
    owner = Account.objects.create(username="ann", email="Ann@Example.com")
    Account.objects.create(username="bob", email="")
    Token.objects.create(code="a", order=-3, match="b", owner=owner)
    Token.objects.create(code="b")
    for value, maybe in READINGS:
        Reading.objects.create(value=value, maybe=maybe)
    # for the queries (tests/e2e/queries.py): categories on shops, more places
    drinks = Category.objects.create(slug="drinks")
    food = Category.objects.create(slug="food", parent=drinks)
    Category.objects.create(slug="empty")
    # case-insensitive lookups as PostgreSQL upper-cases (tests/e2e/queries.py), and LIKE's
    # wildcards and escape taken literally
    for slug in CASE_SLUGS:
        Category.objects.create(slug=slug)
    shops[0].categories.add(drinks, food)
    shops[1].categories.add(food)
    for title, x, y in PLACES:
        Place.objects.create(title=title, location=Point(x, y, srid=4326), type="city")
