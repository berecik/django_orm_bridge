"""Querysets on the example apps, each written twice: as a Django queryset and as a query in the JSON
form of `django_orm_bridge::Query`. `write(path)` runs the Django ones on the rows of
`tests/e2e/rows.py` and writes `[{"name", "model", "query", "call", "result", "ordered"}]`: for a
`list` the pks in Django's order, else what `count`, `exists`, `first`, `last`, `get` (or its
error), `values_list:<field>` or `delete` (the number of rows deleted, in a rolled-back
transaction) answered. Both Rust stores must answer the same (a `list` as a set where `ordered` is
false): the in-memory store in `tests/e2e/queries.rs`, the SQL store in `tests/e2e/queryset.rs`,
both through `tests/e2e/proof/mod.rs`.

How Django's lookups across a relation become conditions is the table in the module documentation
of `rust/src/query.rs`; the cases here prove it.

A filter across a multi-valued relation repeats a row in Django once per matching related row,
unless the queryset is `distinct()`; a store gives each row once (a relation step is existential,
see the query contract), so those Django querysets are written with `distinct()`.

The categories of the case-folding rows are compared as sets: their order is the collation's.
Text is ordered only among values whose order is the same in code point order (the in-memory
store) and in the example database's collation (`en_US.utf8`). Distances: the places and shops lie
far from every threshold (more than 0.5 %), so the sphere and the spheroid agree.
"""

import datetime
import json

from django.contrib.gis.db.models.functions import Distance
from django.contrib.gis.geos import Point
from django.contrib.gis.measure import D
from django.core.exceptions import MultipleObjectsReturned, ObjectDoesNotExist
from django.db import transaction
from django.db.models import Count, Max, Q
from django.db.models.deletion import ProtectedError, RestrictedError

from tests.example.shapes.models import Defaults, Mod, Place, Reading
from tests.example.shop.models import Category, Product, Shop

WARSAW = Point(21.0122, 52.2297, srid=4326)
WARSAW_JSON = {"srid": 4326, "wkt": "POINT (21.0122 52.2297)"}


def lookup(field, op, value):
    return {"lookup": {"field": field, "op": op, "value": value}}


def via(relation, cond):
    return {"via": {"relation": relation, "cond": cond}}


ALL = "all"


def no(relation):
    """`Not(via(relation, All))`: no related row."""
    return {"not": via(relation, ALL)}


def member(name, op, value):
    return {"member": {"name": name, "op": op, "value": value}}


def by(*keys):
    return [{"field": {"name": k.removeprefix("-"), "desc": k.startswith("-")}} for k in keys]


def cases():
    """(name, model label, Django queryset, query JSON, ordered)."""
    P, S = Product.objects, Shop.objects
    shop_ids = list(S.order_by("id").values_list("id", flat=True))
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
    top = S.annotate(t=Max("products__price_cents"))
    C = Category.objects
    found += [
        # a relation and a missing related row (Django's LEFT JOIN), for a reverse relation, a
        # nullable forward relation and a many-to-many
        ("rel__f__isnull, reverse", "shop.Shop", S.filter(products__note__isnull=True).distinct().order_by("id"),
         {"filter": {"or": [via("products", lookup("note", "isnull", True)), no("products")]}, "order": by("id")}),
        ("rel__f__isnull, nullable forward", "shop.Category", C.filter(parent__slug__isnull=True),
         {"filter": {"or": [via("parent", lookup("slug", "isnull", True)), no("parent")]}}),
        ("rel__f__isnull, many-to-many", "shop.Category", C.filter(shops__type__isnull=True).distinct(),
         {"filter": {"or": [via("shops", lookup("type", "isnull", True)), no("shops")]}}),
        ("rel__isnull, reverse", "shop.Shop", S.filter(products__isnull=True).order_by("id"),
         {"filter": no("products"), "order": by("id")}),
        ("rel__isnull, nullable forward", "shop.Category", C.filter(parent__isnull=True),
         {"filter": no("parent")}),
        ("rel__isnull, many-to-many", "shop.Category", C.filter(shops__isnull=True),
         {"filter": no("shops")}),
        ("rel__isnull=False, reverse", "shop.Shop", S.filter(products__isnull=False).distinct().order_by("id"),
         {"filter": via("products", ALL), "order": by("id")}),
        ("exclude across a nullable forward relation", "shop.Category", C.exclude(parent__slug="drinks"),
         {"filter": {"not": via("parent", lookup("slug", "exact", "drinks"))}}),
        ("exclude across a many-to-many", "shop.Shop", S.exclude(categories__slug="food").order_by("id"),
         {"filter": {"not": via("categories", lookup("slug", "exact", "food"))}, "order": by("id")}),
        ("exclude two lookups across one multi-valued relation", "shop.Shop",
         S.exclude(products__price_cents__gt=1000, products__title__startswith="T").order_by("id"),
         {"filter": {"not": {"and": [via("products", lookup("price_cents", "gt", 1000)),
                                     via("products", lookup("title", "startswith", "T"))]}}, "order": by("id")}),
        ("Not(via) inside Or", "shop.Shop", S.filter(Q(type="café") | ~Q(products__price_cents__gt=9000)).order_by("id"),
         {"filter": {"or": [lookup("type", "exact", "café"), {"not": via("products", lookup("price_cents", "gt", 9000))}]},
          "order": by("id")}),
        # an @expression member that is NULL for some rows: three-valued
        ("exclude on a NULL member", "shop.Shop", top.exclude(t__gt=10000).order_by("id"),
         {"filter": {"not": member("top_price", "gt", 10000)}, "order": by("id")}),
        ("a NULL member ordered", "shop.Shop", top.order_by("t", "id"),
         {"order": [{"member": {"name": "top_price", "desc": False}}, *by("id")]}),
        ("a NULL member ordered, descending", "shop.Shop", top.order_by("-t", "id"),
         {"order": [{"member": {"name": "top_price", "desc": True}}, *by("id")]}),
        # case-insensitive as PostgreSQL's UPPER; wildcards taken literally
        ("iexact ß", "shop.Category", C.filter(slug__iexact="ß"), {"filter": lookup("slug", "iexact", "ß")}),
        ("icontains i (İ, ı)", "shop.Category", C.filter(slug__icontains="i"),
         {"filter": lookup("slug", "icontains", "i")}),
        ("iexact, final sigma", "shop.Category", C.filter(slug__iexact="οδος"), {"filter": lookup("slug", "iexact", "οδος")}),
        ("iexact, the Kelvin sign", "shop.Category", C.filter(slug__iexact="k"), {"filter": lookup("slug", "iexact", "k")}),
        ("istartswith, dotless i", "shop.Category", C.filter(slug__istartswith="I"),
         {"filter": lookup("slug", "istartswith", "I")}),
        ("contains %_", "shop.Category", C.filter(slug__contains="%_"),
         {"filter": lookup("slug", "contains", "%_")}),
        ("contains _", "shop.Category", C.filter(slug__contains="_"),
         {"filter": lookup("slug", "contains", "_")}),
        ("endswith a backslash and x", "shop.Category", C.filter(slug__endswith="\\x"),
         {"filter": lookup("slug", "endswith", "\\x")}),
        ("icontains %_OFF", "shop.Category", C.filter(slug__icontains="0%_OFF"),
         {"filter": lookup("slug", "icontains", "0%_OFF")}),
        # decimals never rounded
        ("a decimal finer than the field", "shapes.Defaults", Defaults.objects.filter(price="0.001"),
         {"filter": lookup("price", "exact", "0.001")}),
        ("lt a decimal finer than the field", "shapes.Defaults", Defaults.objects.filter(price__lt="0.001").order_by("id"),
         {"filter": lookup("price", "lt", "0.001"), "order": by("id")}),
        ("JSON exact", "shop.Shop", S.filter(meta={}).order_by("id"), {"filter": lookup("meta", "exact", {}), "order": by("id")}),
        ("distance order on a geometry in 4326", "shop.Shop",
         S.annotate(d=Distance("location", WARSAW)).order_by("-d", "id"),
         {"order": [{"distance": {"field": "location", "point": WARSAW_JSON, "desc": True}}, *by("id")]}),
        # what else a queryset answers
        ("count across a multi-valued relation", "shop.Shop", S.filter(products__price_cents__gt=0).distinct(),
         {"filter": via("products", lookup("price_cents", "gt", 0))}, "count"),
        ("count, Meta.ordering not carried", "shapes.Mod", Mod.objects.all(), {}, "count"),
        ("exists", "shop.Product", P.filter(title="Tea"), {"filter": lookup("title", "exact", "Tea")}, "exists"),
        ("exists, none", "shop.Product", P.filter(title="nope"), {"filter": lookup("title", "exact", "nope")}, "exists"),
        ("first, unordered", "shop.Product", P.all(), {}, "first"),
        ("first, ordered", "shop.Product", P.order_by("-price_cents"), {"order": by("-price_cents")}, "first"),
        ("last, ordered", "shop.Product", P.order_by("-price_cents"), {"order": by("-price_cents")}, "last"),
        ("last, unordered", "shop.Shop", S.all(), {}, "last"),
        ("last, Meta.ordering", "shapes.Reading", Reading.objects.all(), {}, "last"),
        ("get", "shop.Product", P.filter(title="Tea"), {"filter": lookup("title", "exact", "Tea")}, "get"),
        ("get, does not exist", "shop.Product", P.filter(title="nope"), {"filter": lookup("title", "exact", "nope")}, "get"),
        ("get, more than one", "shop.Product", P.filter(price_cents__gt=0), {"filter": lookup("price_cents", "gt", 0)}, "get"),
        ("values_list", "shop.Product", P.order_by("id"), {"order": by("id")}, "values_list:title"),
        ("delete, CASCADE through a reverse relation and a many-to-many", "shop.Shop", S.filter(id=shop_ids[1]),
         {"filter": lookup("id", "exact", shop_ids[1])}, "delete"),
        ("delete, SET_NULL", "shop.Category", C.filter(slug="drinks"), {"filter": lookup("slug", "exact", "drinks")},
         "delete"),
        ("delete, several rows in one collector", "shop.Product", P.filter(price_cents__lt=300),
         {"filter": lookup("price_cents", "lt", 300)}, "delete"),
    ]
    third = Shop.objects.order_by("id")[2]
    found.append(("a datetime, as an instant", "shop.Shop", S.filter(opened__gte=third.opened).order_by("id"),
                  {"filter": lookup("opened", "gte", third.opened.astimezone(datetime.UTC).isoformat()),
                   "order": by("id")}))
    return found


def _pk(pk):
    return pk if isinstance(pk, (int, str)) else str(pk)


def answer(queryset, call):
    """What Django answers: the pks of the rows in order, or the result of `call`."""
    if call == "list":
        return [_pk(pk) for pk in queryset.values_list("pk", flat=True)]
    if call == "count":
        return queryset.count()
    if call == "exists":
        return queryset.exists()
    if call in ("first", "last"):
        row = getattr(queryset, call)()
        return None if row is None else _pk(row.pk)
    if call == "get":
        try:
            return _pk(queryset.get().pk)
        except ObjectDoesNotExist:
            return {"error": "DoesNotExist"}
        except MultipleObjectsReturned:
            return {"error": "MultipleObjectsReturned"}
    if call.startswith("values_list:"):
        return list(queryset.values_list(call.split(":")[1], flat=True))
    if call == "delete":
        try:
            with transaction.atomic():
                total, _ = queryset.delete()
                transaction.set_rollback(True)
            return total
        except (ProtectedError, RestrictedError):
            return {"error": "Refused"}
    raise ValueError(call)


def write(path):
    entries = []
    for name, model, queryset, query, *call in cases():
        call = call[0] if call else "list"
        entries.append({"name": name, "model": model, "query": query, "call": call,
                        "result": answer(queryset, call), "ordered": queryset.ordered})
    with open(path, "w", encoding="utf-8") as out:
        json.dump(entries, out, ensure_ascii=False, indent=1)
