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


# The keys of the shops and products, given in an order that is not the keys': the rows are in the
# table (the heap) in another order than by key, so a result whose order Django leaves to the
# database cannot pass for one ordered by key (the recheck of 0.4 found such a case this way).
SHOP_KEYS = [4, 2, 5, 1, 3]
PRODUCT_KEYS = [6, 3, 8, 1, 7, 2, 5, 4]


def _reset_sequences(*models):
    from django.core.management.color import no_style
    from django.db import connection

    with connection.cursor() as cursor:
        for sql in connection.ops.sequence_reset_sql(no_style(), models):
            cursor.execute(sql)


def load():
    shops = [Shop.objects.create(id=pk, **values) for pk, values in zip(SHOP_KEYS, SHOPS)]
    for i, (title, price) in enumerate(PRODUCTS):
        Product.objects.create(id=PRODUCT_KEYS[i], shop=shops[i % 2], title=title, price_cents=price)
    _reset_sequences(Shop, Product)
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
    review_rows()
    second_review_rows()
    member_rows(shops)


def review_rows():
    """Review 2: rows for SQL-translation probes (appended; models without shared members, so the
    parity counts stay)."""
    from tests.example.shapes.models import Club, Membership, Person
    # ties and NULLs on a nullable ordering key; extreme 64-bit keys
    for value, maybe in [(5.0, None), (5.0, 2.0), (1.0, 2.0), (7.0, 2.0), (2.0, None)]:
        Reading.objects.create(value=value, maybe=maybe)
    Reading.objects.create(id=9223372036854775807, value=11.0, maybe=9.0)
    Reading.objects.create(id=-9223372036854775808, value=12.0, maybe=None)
    Reading.objects.create(id=9223372036854775806, value=13.0, maybe=9.0)
    # a self-referential chain and a slug ending in a backslash
    a = Category.objects.create(slug="ra")
    b = Category.objects.create(slug="rb", parent=a)
    Category.objects.create(slug="rc", parent=b)
    Category.objects.create(slug="ends\\")
    Category.objects.create(slug="under_score")
    # a symmetrical self-referential many-to-many and an explicit through model
    ann, bo, cy = (Person.objects.create(name=n) for n in ("Ann", "Bo", "Cy"))
    Person.objects.create(name="Lonely")
    ann.friends.add(bo)
    bo.friends.add(cy)
    chess = Club.objects.create(name="Chess")
    Club.objects.create(name="Go")
    Membership.objects.create(person=ann, club=chess, role="chair")
    Membership.objects.create(person=bo, club=chess, invited_by=ann)
    # decimals with places
    for price in ("12.34", "-0.01", "999999.99", "0.01"):
        Defaults.objects.create(price=price)


def second_review_rows():
    """For the fix round: a staff account and a third token (booleans and UUIDs ordered), a 0.0
    beside the -0.0 reading, a Greek letter with ypogegrammeni."""
    Account.objects.create(username="cid", email="cid@example.com", is_staff=True)
    Token.objects.create(code="c")
    Reading.objects.create(value=0.0, maybe=None)
    Category.objects.create(slug="ᾳ")


def member_rows(shops):
    """For the members that use the database (the parity proof): notes on some products (a NULL, a
    text and an empty text in the looked-up column), a second product starting with T on the first
    shop, a third shop with one product, a category
    under `food` that `shops[2]` has (a leaf with a parent), and `drinks` on the shop without
    products."""
    Product.objects.filter(title="Tea").update(note="green")
    Product.objects.filter(title="pizza 🍕").update(note="")
    Product.objects.create(shop=shops[2], title="Tonic", price_cents=150, note="dry")
    Product.objects.create(shop=shops[0], title="Toast", price_cents=450)   # a second "T" of shops[0]
    juice = Category.objects.create(slug="juice", parent=Category.objects.get(slug="food"))
    shops[2].categories.add(juice)
    shops[3].categories.add(Category.objects.get(slug="drinks"))
    # a club with two fans, one without (Club.fan_count reads through the user model's UserManager)
    from tests.example.shapes.models import Account, Club
    Club.objects.get(name="Chess").fans.add(*Account.objects.filter(username__in=["ann", "bob"]))
