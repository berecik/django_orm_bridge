"""Querysets on the example apps, each written twice: as a Django queryset and as a query in the JSON
form of `django_orm_bridge::Query`. `write(path)` runs the Django ones on the rows of
`tests/e2e/rows.py` and writes `[{"name", "model", "query", "pks", "ordered"}]`, the pks in Django's
order; a Rust store must give the same pks in the same order for every query (as a set where
`ordered` is false). The in-memory store reads the file in `tests/e2e/queries.rs`; the SQL store
will read the same file.

A filter across a multi-valued relation repeats a row in Django once per matching related row,
unless the queryset is `distinct()`; a store gives each row once (a relation step is existential,
see the query contract), so those Django querysets are written with `distinct()`.

Text is ordered only among values whose order is the same in code point order (the in-memory
store) and in the example database's collation (`en_US.utf8`). Distances: the places and shops lie
far from every threshold (more than 0.5 %), so the sphere and the spheroid agree.
"""

import datetime
import json

from django.contrib.gis.db.models.functions import Distance
from django.contrib.gis.geos import Point
from django.contrib.gis.measure import D
from django.db.models import Count, Q

from tests.example.shapes.models import Defaults, Place, Reading
from tests.example.shop.models import Category, Product, Shop

WARSAW = Point(21.0122, 52.2297, srid=4326)
WARSAW_JSON = {"srid": 4326, "wkt": "POINT (21.0122 52.2297)"}


def lookup(field, op, value):
    return {"lookup": {"field": field, "op": op, "value": value}}


def via(relation, cond):
    return {"via": {"relation": relation, "cond": cond}}


def by(*keys):
    return [{"field": {"name": k.removeprefix("-"), "desc": k.startswith("-")}} for k in keys]


def cases():
    """(name, model label, Django queryset, query JSON, ordered)."""
    P, S = Product.objects, Shop.objects
    found = [
        ("exact", "shop.Product", P.filter(title="Tea").order_by("id"),
         {"filter": lookup("title", "exact", "Tea"), "order": by("id")}),
        ("iexact", "shop.Product", P.filter(title__iexact="TEA").order_by("id"),
         {"filter": lookup("title", "iexact", "TEA"), "order": by("id")}),
        ("contains", "shop.Product", P.filter(title__contains="i").order_by("id"),
         {"filter": lookup("title", "contains", "i"), "order": by("id")}),
        ("icontains, not ASCII", "shop.Product", P.filter(title__icontains="ZAŻÓŁĆ").order_by("id"),
         {"filter": lookup("title", "icontains", "ZAŻÓŁĆ"), "order": by("id")}),
        ("startswith", "shop.Product", P.filter(title__startswith="pi").order_by("id"),
         {"filter": lookup("title", "startswith", "pi"), "order": by("id")}),
        ("istartswith", "shop.Product", P.filter(title__istartswith="PI").order_by("id"),
         {"filter": lookup("title", "istartswith", "PI"), "order": by("id")}),
        ("endswith", "shop.Product", P.filter(title__endswith="s").order_by("id"),
         {"filter": lookup("title", "endswith", "s"), "order": by("id")}),
        ("iendswith", "shop.Product", P.filter(title__iendswith="IRD").order_by("id"),
         {"filter": lookup("title", "iendswith", "IRD"), "order": by("id")}),
        ("contains takes % literally", "shop.Product", P.filter(title__contains="%").order_by("id"),
         {"filter": lookup("title", "contains", "%"), "order": by("id")}),
        ("gt", "shop.Product", P.filter(price_cents__gt=250).order_by("id"),
         {"filter": lookup("price_cents", "gt", 250), "order": by("id")}),
        ("gte", "shop.Product", P.filter(price_cents__gte=250).order_by("id"),
         {"filter": lookup("price_cents", "gte", 250), "order": by("id")}),
        ("lt", "shop.Product", P.filter(price_cents__lt=1).order_by("id"),
         {"filter": lookup("price_cents", "lt", 1), "order": by("id")}),
        ("lte", "shop.Product", P.filter(price_cents__lte=1).order_by("id"),
         {"filter": lookup("price_cents", "lte", 1), "order": by("id")}),
        ("in", "shop.Product", P.filter(price_cents__in=[250, 0, 7]).order_by("id"),
         {"filter": lookup("price_cents", "in", [250, 0, 7]), "order": by("id")}),
        ("in nothing", "shop.Product", P.filter(price_cents__in=[]).order_by("id"),
         {"filter": lookup("price_cents", "in", []), "order": by("id")}),
        ("not in nothing", "shop.Product", P.exclude(price_cents__in=[]).order_by("id"),
         {"filter": {"not": lookup("price_cents", "in", [])}, "order": by("id")}),
        ("isnull", "shop.Shop", S.filter(type__isnull=True).order_by("id"),
         {"filter": lookup("type", "isnull", True), "order": by("id")}),
        ("range", "shop.Product", P.filter(price_cents__range=(0, 9999)).order_by("id"),
         {"filter": lookup("price_cents", "range", [0, 9999]), "order": by("id")}),
        ("and, or", "shop.Product",
         P.filter(Q(price_cents__gt=100, price_cents__lt=10000) | Q(title="")).order_by("id"),
         {"filter": {"or": [{"and": [lookup("price_cents", "gt", 100), lookup("price_cents", "lt", 10000)]},
                            lookup("title", "exact", "")]}, "order": by("id")}),
        ("exclude, NULL kept", "shop.Shop", S.exclude(type="café").order_by("id"),
         {"filter": {"not": lookup("type", "exact", "café")}, "order": by("id")}),
        ("forward relation", "shop.Product", P.filter(shop__type="café").order_by("id"),
         {"filter": via("shop", lookup("type", "exact", "café")), "order": by("id")}),
        ("reverse relation, each shop once", "shop.Shop", S.filter(products__title__icontains="t").distinct().order_by("id"),
         {"filter": via("products", lookup("title", "icontains", "t")), "order": by("id")}),
        ("two steps, two rows", "shop.Shop",
         S.filter(products__price_cents__gt=1000).filter(products__title__startswith="T").distinct().order_by("id"),
         {"filter": {"and": [via("products", lookup("price_cents", "gt", 1000)),
                             via("products", lookup("title", "startswith", "T"))]}, "order": by("id")}),
        ("one step, one row", "shop.Shop",
         S.filter(products__price_cents__gt=1000, products__title__startswith="T").distinct().order_by("id"),
         {"filter": via("products", {"and": [lookup("price_cents", "gt", 1000),
                                             lookup("title", "startswith", "T")]}), "order": by("id")}),
        ("exclude across a multi-valued relation", "shop.Shop",
         S.exclude(products__price_cents__gt=9000).order_by("id"),
         {"filter": {"not": via("products", lookup("price_cents", "gt", 9000))}, "order": by("id")}),
        ("many-to-many", "shop.Shop", S.filter(categories__slug="food").distinct().order_by("id"),
         {"filter": via("categories", lookup("slug", "exact", "food")), "order": by("id")}),
        ("many-to-many, the other side", "shop.Category", Category.objects.filter(shops__type="café").distinct().order_by("slug"),
         {"filter": via("shops", lookup("type", "exact", "café")), "order": by("slug")}),
        ("ordering with NULLs", "shop.Shop", S.order_by("type", "id"), {"order": by("type", "id")}),
        ("ordering with NULLs, descending", "shop.Shop", S.order_by("-type", "id"), {"order": by("-type", "id")}),
        ("text ordering", "shop.Product", P.filter(title__in=["Tea", "third"]).order_by("-title"),
         {"filter": lookup("title", "in", ["Tea", "third"]), "order": by("-title")}),
        ("Meta.ordering", "shapes.Reading", Reading.objects.all(), {}),
        ("Meta.ordering reversed", "shapes.Reading", Reading.objects.reverse(), {"reversed": True}),
        ("a slice", "shop.Product", P.order_by("id")[2:5], {"order": by("id"), "offset": 2, "limit": 3}),
        ("a slice of a slice", "shop.Product", P.order_by("id")[5:][:2], {"order": by("id"), "offset": 5, "limit": 2}),
        ("distinct", "shop.Shop", S.filter(products__price_cents__gt=0).distinct().order_by("id"),
         {"filter": via("products", lookup("price_cents", "gt", 0)), "order": by("id"), "distinct": True}),
        ("nothing matches", "shop.Product", P.filter(title="nope"), {"filter": lookup("title", "exact", "nope")}),
        ("none()", "shop.Product", P.none(), {"empty": True}),
        ("dwithin, geography", "shapes.Place",
         Place.objects.filter(location__dwithin=(WARSAW, D(m=270_000))).order_by("id"),
         {"filter": lookup("location", "dwithin", {"point": WARSAW_JSON, "metres": 270_000}), "order": by("id")}),
        ("distance_lte, geography", "shapes.Place",
         Place.objects.filter(location__distance_lte=(WARSAW, D(m=400_000))).order_by("id"),
         {"filter": lookup("location", "distance_lte", {"point": WARSAW_JSON, "metres": 400_000}),
          "order": by("id")}),
        ("distance_lte, geometry in 4326", "shop.Shop",
         S.filter(location__distance_lte=(WARSAW, D(m=2_000_000))).order_by("id"),
         {"filter": lookup("location", "distance_lte", {"point": WARSAW_JSON, "metres": 2_000_000}),
          "order": by("id")}),
        ("distance order", "shapes.Place",
         Place.objects.annotate(d=Distance("location", WARSAW)).order_by("d", "id"),
         {"order": [{"distance": {"field": "location", "point": WARSAW_JSON, "desc": False}}, *by("id")]}),
        ("an @expression member", "shop.Shop",
         S.annotate(n=Count("products")).filter(n__gt=0).order_by("-n", "id"),
         {"filter": {"member": {"name": "product_count", "op": "gt", "value": 0}},
          "order": [{"member": {"name": "product_count", "desc": True}}, *by("id")]}),
        ("a decimal", "shapes.Defaults", Defaults.objects.filter(price=0).order_by("id"),
         {"filter": lookup("price", "exact", "0"), "order": by("id")}),
    ]
    third = Shop.objects.order_by("id")[2]
    found.append(("a datetime, as an instant", "shop.Shop", S.filter(opened__gte=third.opened).order_by("id"),
                  {"filter": lookup("opened", "gte", third.opened.astimezone(datetime.UTC).isoformat()),
                   "order": by("id")}))
    return found


def write(path):
    entries = []
    for name, model, queryset, query, *ordered in cases():
        entries.append({"name": name, "model": model, "query": query,
                        "pks": [pk if isinstance(pk, (int, str)) else str(pk)
                                for pk in queryset.values_list("pk", flat=True)],
                        "ordered": queryset.ordered})
    with open(path, "w", encoding="utf-8") as out:
        json.dump(entries, out, ensure_ascii=False, indent=1)
