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

import django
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


# Django 6.1 changed `exclude(f__in=[None, ...])`: it keeps the None as `OR f IS NULL`
# (`NOT (f IN (...) OR f IS NULL)`); 5.2 and 6.0 drop it (`NOT (f IN (...) AND f IS NOT NULL)`).
NONE_KEPT_UNDER_EXCLUDE = django.VERSION >= (6, 1)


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
    found += review_cases(top)
    found += second_review_cases()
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
                total, by_model = queryset.delete()
                transaction.set_rollback(True)
            return {"total": total, "by_model": {label: n for label, n in sorted(by_model.items()) if n}}
        except (ProtectedError, RestrictedError):
            return {"error": "Refused"}
        except TypeError:   # Django refuses a sliced queryset
            return {"error": "Sliced"}
    if call == "update_empty":
        try:
            with transaction.atomic():
                n = queryset.update()
                transaction.set_rollback(True)
            return n
        except TypeError:
            return {"error": "Sliced"}
    raise ValueError(call)


def write(path):
    entries = []
    for name, model, queryset, query, *call in cases():
        call = call[0] if call else "list"
        entries.append({"name": name, "model": model, "query": query, "call": call,
                        "result": answer(queryset, call), "ordered": queryset.ordered})
    with open(path, "w", encoding="utf-8") as out:
        json.dump(entries, out, ensure_ascii=False, indent=1)


def review_cases(top):
    """Review 2: SQL-translation risks."""
    from tests.example.shapes.models import Person
    P, S, C, R, D_ = Product.objects, Shop.objects, Category.objects, Reading.objects, Defaults.objects
    third = S.order_by("id")[2]
    plus9 = datetime.timezone(datetime.timedelta(hours=9))
    minus330 = datetime.timezone(-datetime.timedelta(hours=3, minutes=30))
    big, small = 9223372036854775807, -9223372036854775808
    T = lambda f: lookup("type", "exact", f)  # noqa: E731
    return [
        # Not / Or nesting, NULL on a field and on a member
        ("r: exclude(Q|Q) on a nullable field", "shop.Shop", S.exclude(Q(type="café") | Q(type__startswith="x")).order_by("id"),
         {"filter": {"not": {"or": [T("café"), lookup("type", "startswith", "x")]}}, "order": by("id")}),
        ("r: ~Q(field) | Q(member)", "shop.Shop", top.filter(~Q(type="café") | Q(t__gt=100000)).order_by("id"),
         {"filter": {"or": [{"not": T("café")}, member("top_price", "gt", 100000)]}, "order": by("id")}),
        ("r: exclude(member & field isnull)", "shop.Shop", top.exclude(Q(t__gt=100) & Q(type__isnull=True)).order_by("id"),
         {"filter": {"not": {"and": [member("top_price", "gt", 100), lookup("type", "isnull", True)]}}, "order": by("id")}),
        ("r: exclude(member | field)", "shop.Shop", top.exclude(Q(t__gt=100) | Q(type="café")).order_by("id"),
         {"filter": {"not": {"or": [member("top_price", "gt", 100), T("café")]}}, "order": by("id")}),
        ("r: ~member | field isnull", "shop.Shop", top.filter(~Q(t__gt=100) | Q(type__isnull=True)).order_by("id"),
         {"filter": {"or": [{"not": member("top_price", "gt", 100)}, lookup("type", "isnull", True)]}, "order": by("id")}),
        ("r: exclude(~Q & ~Q) on a nullable field", "shop.Shop", S.exclude(~Q(type="") & ~Q(type="café")).order_by("id"),
         {"filter": {"not": {"and": [{"not": T("")}, {"not": T("café")}]}}, "order": by("id")}),
        ("r: exclude(~member)", "shop.Shop", top.exclude(~Q(t__lt=5000)).order_by("id"),
         {"filter": {"not": {"not": member("top_price", "lt", 5000)}}, "order": by("id")}),
        ("r: Not(Not(field) & member)", "shop.Shop", top.exclude(~Q(type="café") & Q(t__gt=0)).order_by("id"),
         {"filter": {"not": {"and": [{"not": T("café")}, member("top_price", "gt", 0)]}}, "order": by("id")}),
        # EXISTS correlation: forward, reverse, many-to-many, self-referential, two steps, Not in Or
        ("r: exclude across a forward key", "shop.Product", P.exclude(shop__type="café").order_by("id"),
         {"filter": {"not": via("shop", T("café"))}, "order": by("id")}),
        ("r: forward key, field isnull", "shop.Product", P.filter(shop__type__isnull=True).order_by("id"),
         {"filter": {"or": [via("shop", lookup("type", "isnull", True)), no("shop")]}, "order": by("id")}),
        ("r: self forward", "shop.Category", C.filter(parent__slug="ra"), {"filter": via("parent", lookup("slug", "exact", "ra"))}),
        ("r: self forward, parent of parent via parent_id", "shop.Category", C.filter(parent__parent_id="ra"),
         {"filter": via("parent", lookup("parent_id", "exact", "ra"))}),
        ("r: self reverse", "shop.Category", C.filter(children__slug="rc"), {"filter": via("children", lookup("slug", "exact", "rc"))}),
        ("r: self reverse excluded", "shop.Category", C.exclude(children__isnull=False), {"filter": no("children")}),
        ("r: self forward or reverse", "shop.Category", C.filter(Q(parent__slug="drinks") | Q(children__slug="rb")).distinct(),
         {"filter": {"or": [via("parent", lookup("slug", "exact", "drinks")), via("children", lookup("slug", "exact", "rb"))]}}),
        ("r: self m2m, symmetrical", "shapes.Person", Person.objects.filter(friends__name="Bo").distinct(),
         {"filter": via("friends", lookup("name", "exact", "Bo"))}),
        ("r: self m2m, none", "shapes.Person", Person.objects.filter(friends__isnull=True),
         {"filter": no("friends")}),
        ("r: self m2m excluded", "shapes.Person", Person.objects.exclude(friends__name="Ann"),
         {"filter": {"not": via("friends", lookup("name", "exact", "Ann"))}}),
        ("r: m2m through a model", "shapes.Person", Person.objects.filter(clubs__name="Chess").distinct(),
         {"filter": via("clubs", lookup("name", "exact", "Chess"))}),
        ("r: reverse to a through model", "shapes.Person", Person.objects.filter(membership__role="chair"),
         {"filter": via("membership_set", lookup("role", "exact", "chair"))}),
        ("r: two different relations, one call", "shop.Shop",
         S.filter(products__price_cents__gt=1000, categories__slug="food").distinct().order_by("id"),
         {"filter": {"and": [via("products", lookup("price_cents", "gt", 1000)), via("categories", lookup("slug", "exact", "food"))]},
          "order": by("id")}),
        ("r: Not(m2m) inside Or", "shop.Shop", S.filter(Q(type__isnull=True) | ~Q(categories__slug="food")).order_by("id"),
         {"filter": {"or": [lookup("type", "isnull", True), {"not": via("categories", lookup("slug", "exact", "food"))}]},
          "order": by("id")}),
        ("r: Not(Or[via, via])", "shop.Shop", S.exclude(Q(products__title="Tea") | Q(categories__slug="food")).order_by("id"),
         {"filter": {"not": {"or": [via("products", lookup("title", "exact", "Tea")), via("categories", lookup("slug", "exact", "food"))]}},
          "order": by("id")}),
        # in
        # a None in an `in` list: dropped by Django's filter; under exclude, Django 6.1 keeps it as
        # `OR f IS NULL`, Django 5.2 and 6.0 drop it there too (the contract's table, by version)
        ("r: in with a NULL", "shop.Shop", S.exclude(type__in=[None, "café"]).order_by("id"),
         {"filter": {"not": {"or": [lookup("type", "in", ["café"]), lookup("type", "isnull", True)]}}
          if NONE_KEPT_UNDER_EXCLUDE else {"not": lookup("type", "in", ["café"])}, "order": by("id")}),
        ("r: filter in with a NULL", "shop.Shop", S.filter(type__in=[None, "café"]).order_by("id"),
         {"filter": lookup("type", "in", ["café"]), "order": by("id")}),
        ("r: in only NULL", "shop.Product", P.filter(note__in=[None]), {"filter": lookup("note", "in", [])}),
        ("r: exclude in only NULL", "shop.Product", P.exclude(note__in=[None]).order_by("id"),
         {"filter": {"not": lookup("note", "isnull", True)} if NONE_KEPT_UNDER_EXCLUDE
          else {"not": lookup("note", "in", [])}, "order": by("id")}),
        ("r: in many values", "shop.Product", P.filter(price_cents__in=list(range(-5, 70000, 1))).order_by("id"),
         {"filter": lookup("price_cents", "in", list(range(-5, 70000, 1))), "order": by("id")}),
        # range
        ("r: range reversed", "shop.Product", P.filter(price_cents__range=(1000, 0)), {"filter": lookup("price_cents", "range", [1000, 0])}),
        ("r: not range reversed", "shop.Product", P.exclude(price_cents__range=(1000, 0)),
         {"filter": {"not": lookup("price_cents", "range", [1000, 0])}}, "count"),
        # LIKE
        ("r: contains a backslash", "shop.Product", P.filter(title__contains="\\ ").order_by("id"),
         {"filter": lookup("title", "contains", "\\ "), "order": by("id")}),
        ("r: endswith a backslash", "shop.Category", C.filter(slug__endswith="\\"), {"filter": lookup("slug", "endswith", "\\")}),
        ("r: iendswith a backslash", "shop.Category", C.filter(slug__iendswith="S\\"), {"filter": lookup("slug", "iendswith", "S\\")}),
        ("r: startswith _", "shop.Category", C.filter(slug__startswith="under_"), {"filter": lookup("slug", "startswith", "under_")}),
        ("r: contains _ only where literal", "shop.Category", C.filter(slug__contains="r_s"), {"filter": lookup("slug", "contains", "r_s")}),
        ("r: contains empty", "shop.Category", C.filter(slug__contains=""), {"filter": lookup("slug", "contains", "")}),
        ("r: icontains %", "shop.Category", C.filter(slug__icontains="%"), {"filter": lookup("slug", "icontains", "%")}),
        # case folding
        ("r: iexact dotless i against I", "shop.Category", C.filter(slug__iexact="I"), {"filter": lookup("slug", "iexact", "I")}),
        ("r: iendswith final sigma", "shop.Category", C.filter(slug__iendswith="ς"), {"filter": lookup("slug", "iendswith", "ς")}),
        ("r: iexact ss", "shop.Category", C.filter(slug__iexact="ss"), {"filter": lookup("slug", "iexact", "ss")}),
        ("r: exclude iexact on a nullable field", "shop.Shop", S.exclude(type__iexact="CAFÉ").order_by("id"),
         {"filter": {"not": lookup("type", "iexact", "CAFÉ")}, "order": by("id")}),
        # ordering by a nullable column, slices, the pk tie-break
        ("r: nullable asc, sliced", "shapes.Reading", R.order_by("maybe", "id")[2:6], {"order": by("maybe", "id"), "offset": 2, "limit": 4}),
        ("r: nullable desc, sliced", "shapes.Reading", R.order_by("-maybe", "-id")[1:5], {"order": by("-maybe", "-id"), "offset": 1, "limit": 4}),
        ("r: Meta.ordering sliced", "shapes.Reading", R.all()[3:7], {"offset": 3, "limit": 4}),
        ("r: Meta.ordering, last", "shapes.Reading", R.filter(maybe__isnull=False), {"filter": lookup("maybe", "isnull", False)}, "last"),
        ("r: nullable asc, first", "shapes.Reading", R.order_by("maybe", "value"), {"order": by("maybe", "value")}, "first"),
        ("r: nullable asc, last", "shapes.Reading", R.order_by("maybe", "value"), {"order": by("maybe", "value")}, "last"),
        ("r: sliced count", "shapes.Reading", R.order_by("maybe", "id")[3:100], {"order": by("maybe", "id"), "offset": 3, "limit": 97}, "count"),
        ("r: offset beyond", "shop.Product", P.order_by("id")[100:], {"order": by("id"), "offset": 100}),
        ("r: exists beyond", "shop.Product", P.order_by("id")[100:], {"order": by("id"), "offset": 100}, "exists"),
        # members NULL for some rows
        ("r: member isnull", "shop.Shop", top.filter(t__isnull=True).order_by("id"), {"filter": member("top_price", "isnull", True), "order": by("id")}),
        ("r: member not isnull", "shop.Shop", top.exclude(t__isnull=True).order_by("id"), {"filter": {"not": member("top_price", "isnull", True)}, "order": by("id")}),
        ("r: member desc sliced", "shop.Shop", top.order_by("-t", "id")[1:3],
         {"order": [{"member": {"name": "top_price", "desc": True}}, *by("id")], "offset": 1, "limit": 2}),
        ("r: member in", "shop.Shop", top.filter(t__in=[12345, 7]).order_by("id"), {"filter": member("top_price", "in", [12345, 7]), "order": by("id")}),
        ("r: Not member in", "shop.Shop", top.exclude(t__in=[12345, 7]).order_by("id"), {"filter": {"not": member("top_price", "in", [12345, 7])}, "order": by("id")}),
        # distinct with ordering and slicing
        ("r: distinct ordered sliced", "shop.Shop", S.filter(products__price_cents__gte=0).distinct().order_by("-type", "id")[1:3],
         {"filter": via("products", lookup("price_cents", "gte", 0)), "distinct": True, "order": by("-type", "id"), "offset": 1, "limit": 2}),
        ("r: distinct by member", "shop.Shop", top.filter(products__price_cents__gte=0).distinct().order_by("t", "id"),
         {"filter": via("products", lookup("price_cents", "gte", 0)), "distinct": True,
          "order": [{"member": {"name": "top_price", "desc": False}}, *by("id")]}),
        ("r: distinct count across m2m", "shop.Category", C.filter(shops__id__gt=0).distinct(), {"filter": via("shops", lookup("id", "gt", 0)), "distinct": True}, "count"),
        # geography
        ("r: dwithin geography excluded", "shapes.Place", Place.objects.exclude(location__dwithin=(WARSAW, D(m=270_000))).order_by("id"),
         {"filter": {"not": lookup("location", "dwithin", {"point": WARSAW_JSON, "metres": 270_000})}, "order": by("id")}),
        ("r: geography distance desc sliced", "shapes.Place", Place.objects.annotate(d=Distance("location", WARSAW)).order_by("-d", "id")[1:3],
         {"order": [{"distance": {"field": "location", "point": WARSAW_JSON, "desc": True}}, *by("id")], "offset": 1, "limit": 2}),
        ("r: geometry distance_lte excluded", "shop.Shop", S.exclude(location__distance_lte=(WARSAW, D(m=1_500_000))).order_by("id"),
         {"filter": {"not": lookup("location", "distance_lte", {"point": WARSAW_JSON, "metres": 1_500_000})}, "order": by("id")}),
        ("r: geometry distance asc first", "shop.Shop", S.annotate(d=Distance("location", WARSAW)).order_by("d"),
         {"order": [{"distance": {"field": "location", "point": WARSAW_JSON, "desc": False}}]}, "first"),
        # datetimes in another offset
        ("r: datetime lt, +09:00", "shop.Shop", S.filter(opened__lt=third.opened.astimezone(plus9)).order_by("id"),
         {"filter": lookup("opened", "lt", third.opened.astimezone(plus9).isoformat()), "order": by("id")}),
        ("r: datetime exact, -03:30", "shop.Shop", S.filter(opened=third.opened.astimezone(minus330)),
         {"filter": lookup("opened", "exact", third.opened.astimezone(minus330).isoformat())}, "get"),
        ("r: datetime range reversed", "shop.Shop", S.filter(opened__range=(third.opened, third.opened - datetime.timedelta(days=1))),
         {"filter": lookup("opened", "range", [third.opened.isoformat(), (third.opened - datetime.timedelta(days=1)).isoformat()])}),
        ("r: datetime exact moment, other offset", "shapes.Defaults",
         D_.filter(moment=datetime.datetime(2000, 1, 3, 6, 5, 6, tzinfo=datetime.timezone(datetime.timedelta(hours=2)))).order_by("id"),
         {"filter": lookup("moment", "exact", "2000-01-03T06:05:06+02:00"), "order": by("id")}),
        # decimals with more places than the column
        ("r: decimal exact 12.340", "shapes.Defaults", D_.filter(price="12.340"), {"filter": lookup("price", "exact", "12.340")}),
        ("r: decimal exact 12.345", "shapes.Defaults", D_.filter(price="12.345"), {"filter": lookup("price", "exact", "12.345")}),
        ("r: decimal gt 12.335", "shapes.Defaults", D_.filter(price__gt="12.335").order_by("id"), {"filter": lookup("price", "gt", "12.335"), "order": by("id")}),
        ("r: decimal lte -0.001", "shapes.Defaults", D_.filter(price__lte="-0.001").order_by("id"), {"filter": lookup("price", "lte", "-0.001"), "order": by("id")}),
        ("r: decimal in", "shapes.Defaults", D_.filter(price__in=["0.010", "0.005", "999999.990"]).order_by("id"),
         {"filter": lookup("price", "in", ["0.010", "0.005", "999999.990"]), "order": by("id")}),
        ("r: decimal range fine", "shapes.Defaults", D_.filter(price__range=("0.001", "0.0100000001")).order_by("id"),
         {"filter": lookup("price", "range", ["0.001", "0.0100000001"]), "order": by("id")}),
        ("r: decimal order desc", "shapes.Defaults", D_.order_by("-price", "id"), {"order": by("-price", "id")}),
        ("r: decimal larger than the column", "shapes.Defaults", D_.filter(price__lt="12345678901234567890.5"),
         {"filter": lookup("price", "lt", "12345678901234567890.5")}, "count"),
        # 64-bit keys at the limits
        ("r: id gte i64 max - 1", "shapes.Reading", R.filter(id__gte=big - 1).order_by("id"), {"filter": lookup("id", "gte", big - 1), "order": by("id")}),
        ("r: id in limits", "shapes.Reading", R.filter(id__in=[big, small, 1]).order_by("id"), {"filter": lookup("id", "in", [big, small, 1]), "order": by("id")}),
        ("r: id lt i64 min + 1", "shapes.Reading", R.filter(id__lt=small + 1), {"filter": lookup("id", "lt", small + 1)}),
        ("r: get i64 max", "shapes.Reading", R.filter(id=big), {"filter": lookup("id", "exact", big)}, "get"),
        ("r: last by key", "shapes.Reading", R.order_by("id"), {"order": by("id")}, "last"),
        ("r: first by key desc", "shapes.Reading", R.order_by("-id"), {"order": by("-id")}, "first"),
        ("r: count all", "shapes.Reading", R.all(), {}, "count"),
        # writes as Django
        ("r: delete self chain SET_NULL", "shop.Category", C.filter(slug__in=["ra", "rb"]), {"filter": lookup("slug", "in", ["ra", "rb"])}, "delete"),
        ("r: delete through m2m self", "shapes.Person", Person.objects.filter(name="Bo"), {"filter": lookup("name", "exact", "Bo")}, "delete"),
        ("r: delete nothing", "shop.Product", P.filter(title="nope"), {"filter": lookup("title", "exact", "nope")}, "delete"),
    ]


def second_review_cases():
    """The fix round after the store review: writes refused or empty, the order of booleans, UUIDs
    and -0.0, and the simple upper case of a Greek letter with ypogegrammeni."""
    from tests.example.shapes.models import Account, Token
    P, R = Product.objects, Reading.objects
    return [
        ("update on a slice", "shop.Product", P.order_by("id")[:2], {"order": by("id"), "limit": 2}, "update_empty"),
        ("update without changes", "shop.Product", P.all(), {}, "update_empty"),
        ("delete on a slice", "shop.Product", P.order_by("id")[:2], {"order": by("id"), "limit": 2}, "delete"),
        ("booleans ordered", "shapes.Account", Account.objects.order_by("is_staff", "id"), {"order": by("is_staff", "id")}),
        ("booleans ordered, descending", "shapes.Account", Account.objects.order_by("-is_staff", "id"),
         {"order": by("-is_staff", "id")}),
        ("UUIDs ordered", "shapes.Token", Token.objects.order_by("id"), {"order": by("id")}),
        ("UUIDs ordered, descending", "shapes.Token", Token.objects.order_by("-id"), {"order": by("-id")}),
        ("-0.0 equals 0.0, ordered", "shapes.Reading", R.order_by("value", "id"), {"order": by("value", "id")}),
        ("-0.0 equals 0.0", "shapes.Reading", R.filter(value=0.0).order_by("id"),
         {"filter": lookup("value", "exact", 0.0), "order": by("id")}),
        ("iexact, ypogegrammeni", "shop.Category", Category.objects.filter(slug__iexact="ᾼ"),
         {"filter": lookup("slug", "iexact", "ᾼ")}),
        ("in, 70 000 values", "shop.Product", P.filter(id__in=list(range(1, 70_001))).order_by("id"),
         {"filter": lookup("id", "in", list(range(1, 70_001))), "order": by("id")}),
    ]
