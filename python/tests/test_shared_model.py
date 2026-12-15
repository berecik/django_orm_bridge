"""`SharedModel`: the shared interface in Python (`Model.shared`, `shared_view`), proved against
Django's own results on the example models; and the interface's data, against the Rust support
crate's source."""

import io
import json
import re

import pytest
from django.contrib.admin import AdminSite, ModelAdmin
from django.contrib.gis.db.models.functions import Distance
from django.contrib.gis.geos import Point
from django.contrib.gis.measure import D
from django.core.management import call_command
from django.db.models import F, Q
from django.test import RequestFactory

from django_orm_bridge import interface
from django_orm_bridge.models import NotSharedError, SharedModel, SharedQuerySet, SharedView, shared_view
from tests.conftest import make_product, make_shop
from tests.example.shapes.models import Club, Place, Profile, Token
from tests.example.shop.models import Category, Product, Shop
from tests.helpers import REPO

SHARED = (Category, Shop, Product, Place, Club, Token, Profile)


# --- adopting it ----------------------------------------------------------------------------------


def test_adopting_shared_model_needs_no_migration():
    assert all(issubclass(m, SharedModel) for m in SHARED)
    out = io.StringIO()
    call_command("makemigrations", "--check", "--dry-run", stdout=out)   # SystemExit(1) on a change
    assert "No changes detected" in out.getvalue()


@pytest.mark.parametrize("model", SHARED)
def test_objects_stays_djangos(model):
    assert model._default_manager is model.objects
    assert model._meta.base_manager_name is None and not isinstance(model._base_manager, SharedQuerySet)
    assert [m.name for m in model._meta.managers] == ["objects"]
    assert not isinstance(model.objects, SharedQuerySet)


def test_a_custom_objects_stays_the_default_manager_and_shared_has_every_row():
    Club.objects.model._base_manager.create(name="")
    Club.objects.create(name="chess")
    assert type(Club._default_manager).__name__ == "Named"
    assert Club.objects.count() == 1           # Named leaves the club without a name out
    assert Club.shared.count() == 2            # as Rust's Model::objects(&store): every row


def test_admin_reads_through_objects():
    shop = make_shop(name="Admin")
    make_product(shop)
    admin = ModelAdmin(Product, AdminSite())
    queryset = admin.get_queryset(RequestFactory().get("/"))
    assert queryset.model is Product and str(queryset.query) == str(Product.objects.all().query)


def test_shared_is_not_on_instances():
    product = make_product(make_shop())
    with pytest.raises(AttributeError, match="shared_view"):
        product.shared   # noqa: B018


# --- the brief's cases ----------------------------------------------------------------------------


def test_shared_count_equals_objects():
    shop = make_shop()
    for price in (0, 1, 2, 300):
        make_product(shop, price_cents=price)
    assert Product.shared.filter(price_cents__gt=1).count() == Product.objects.filter(price_cents__gt=1).count() == 2


def test_annotate_is_refused_with_the_reason():
    with pytest.raises(NotSharedError) as e:
        Product.shared.annotate   # noqa: B018
    assert str(e.value) == "QuerySet.annotate is not in the shared interface (django_orm_bridge): use @expression"


@pytest.mark.parametrize("name", ["select_related", "aggregate", "raw", "values", "extra", "nope"])
def test_other_names_are_refused(name):
    with pytest.raises(NotSharedError, match=rf"^QuerySet\.{name} is not in the shared interface"):
        getattr(Product.shared.all(), name)


def test_a_shared_queryset_is_a_wrapper():
    assert not isinstance(Product.shared, type(Product.objects.all()))
    with pytest.raises(NotSharedError, match="use exists"):
        bool(Product.shared.all())
    with pytest.raises(NotSharedError, match="use \\[a:b\\] or first"):
        Product.shared.all()[0]
    with pytest.raises(NotSharedError):
        Product.shared.all()[::2]


@pytest.mark.parametrize("call, message", [
    (lambda: Product.shared.filter(title__regex="x"), "the lookup regex"),
    (lambda: Product.shared.filter(price_cents__icontains="1"), "does not apply to the field price_cents"),
    (lambda: Product.shared.filter(shop__categories__slug="x"), "crosses more than one relation"),
    (lambda: Shop.shared.filter(owner__username="x"), "reaches auth.User, which is not a SharedModel"),
    (lambda: Product.shared.filter(price_cents__gt=F("shop_id")), "is a F, which is not in the shared interface"),
    (lambda: Product.shared.update(price_cents=F("price_cents") + 1), "not in the shared interface"),
    (lambda: Product.shared.filter(price_cents__in=Product.objects.values("price_cents")), "give a value"),
    (lambda: Product.shared.filter(Q(title="a") ^ Q(title="b")), "use &, \\| and ~"),
    (lambda: Product.shared.order_by("?"), "order_by\\('\\?'\\)"),
    (lambda: Product.shared.order_by("shop__name"), "no relation path"),
    (lambda: Product.shared.values_list("title"), "values_list\\(field, flat=True\\)"),
    (lambda: Product.shared.values_list("title", "note", flat=True), "values_list\\(field, flat=True\\)"),
    (lambda: Product.shared.distinct("title"), "use distinct\\(\\)"),
    (lambda: Product.shared.create(nope=1), "nope is not a field"),
    (lambda: Product.shared.filter(shop__type__in=[None, "x"]), "None in an __in list across a relation"),
])
def test_outside_the_interface_raises(call, message):
    with pytest.raises(NotSharedError, match=message):
        call()


def test_none_in_an_in_list_of_an_own_field_is_django_s(rows):
    # the translator carries it as the Django that runs the export does (docs/queries.md)
    assert Product.shared.filter(note__in=[None, "strong"]).count() == 1
    assert Product.shared.exclude(note__in=[None, "strong"]).count() == Product.objects.exclude(
        note__in=[None, "strong"]).count()


# --- every entry, once ----------------------------------------------------------------------------


@pytest.fixture
def rows():
    tea, coffee = Category.objects.create(slug="tea"), Category.objects.create(slug="coffee")
    corner = make_shop(19.9354, 50.054, name="Corner", type="cafe")
    corner.categories.add(tea)
    market = make_shop(21.0122, 52.2297, name="Market")
    market.categories.add(tea, coffee)
    for shop, title, price, note in [(corner, "Green tea", 250, None), (corner, "Black tea", 350, "strong"),
                                     (market, "Espresso", 500, None), (market, "Cake", 900, "sweet")]:
        make_product(shop, title=title, price_cents=price, note=note)
    near = Place.objects.create(title="Near", location=Point(19.94, 50.06, srid=4326), type="city")
    far = Place.objects.create(title="Far", location=Point(2.35, 48.86, srid=4326))
    token = Token.objects.create(code="t1", order=1)
    Profile.objects.create(token=token, bio="hello")
    return {"corner": corner, "market": market, "tea": tea, "near": near, "far": far, "token": token}


HERE = Point(19.9354, 50.054, srid=4326)


def ids(queryset):
    return [row.pk for row in queryset]


def _lazy(rows):
    return {
        "all": lambda: ids(Product.shared.all()) == ids(Product.objects.all()),
        "filter": lambda: ids(Product.shared.filter(price_cents__lt=600).order_by("pk"))
        == ids(Product.objects.filter(price_cents__lt=600).order_by("pk")),
        "exclude": lambda: ids(Product.shared.exclude(note__isnull=True).order_by("pk"))
        == ids(Product.objects.exclude(note__isnull=True).order_by("pk")),
        "order_by": lambda: ids(Product.shared.order_by("-price_cents", "title"))
        == ids(Product.objects.order_by("-price_cents", "title")),
        "reverse": lambda: ids(Product.shared.order_by("title").reverse())
        == ids(Product.objects.order_by("title").reverse()),
        "distinct": lambda: ids(Shop.shared.filter(categories__slug="tea").distinct().order_by("pk"))
        == ids(Shop.objects.filter(categories__slug="tea").distinct().order_by("pk")),
        "__getitem__": lambda: ids(Product.shared.order_by("pk")[1:3]) == ids(Product.objects.order_by("pk")[1:3]),
        "none": lambda: ids(Product.shared.none()) == [],
    }


def _evaluating(rows):
    cheap = Product.objects.get(title="Green tea")
    return {
        "get": lambda: Product.shared.get(title="Green tea") == cheap,
        "first": lambda: Product.shared.order_by("price_cents").first() == cheap,
        "last": lambda: Product.shared.order_by("-price_cents").last() == cheap,
        "count": lambda: Product.shared.count() == Product.objects.count() == 4,
        "exists": lambda: Product.shared.filter(title="Cake").exists() and not Product.shared.filter(title="x").exists(),
        "__iter__": lambda: [p.title for p in Product.shared.order_by("pk")]
        == list(Product.objects.order_by("pk").values_list("title", flat=True)),
        "values_list": lambda: Product.shared.order_by("pk").values_list("title", flat=True)
        == list(Product.objects.order_by("pk").values_list("title", flat=True)),
    }


def _writes(rows):
    def create():
        made = Product.shared.create(shop=rows["corner"], title="Mint", price_cents=10)
        return Product.objects.get(pk=made.pk).title == "Mint"

    def update():
        return Product.shared.filter(title="Cake").update(price_cents=950) == 1 and \
            Product.objects.get(title="Cake").price_cents == 950

    def delete():
        gone = Product.shared.filter(title="Espresso").delete()
        return gone == (1, {"shop.Product": 1}) and not Product.objects.filter(title="Espresso").exists()

    return {"create": create, "update": update, "delete": delete}


def _instance(rows):
    def save():
        view = shared_view(Product.objects.get(title="Black tea"))
        view.price_cents = 360
        view.save()
        return Product.objects.get(title="Black tea").price_cents == 360

    def delete():
        view = shared_view(Product.shared.get(title="Green tea"))
        return view.delete() == (1, {"shop.Product": 1})

    def refresh_from_db():
        view = shared_view(Product.objects.get(title="Cake"))
        Product.objects.filter(title="Cake").update(note="changed")
        view.refresh_from_db()
        return view.note == "changed"

    def shared_member():
        view = shared_view(Product.objects.get(title="Cake"))
        return view.tier == Product.objects.get(title="Cake").tier == "standard" and view.label == "Cake (9.0)"

    def expression_member():
        busy = Shop.shared.filter(product_count__gte=2).order_by("-product_count", "pk")
        return ids(busy) == ids(Shop.objects.order_by("pk")) and \
            shared_view(rows["market"]).product_count == 2 and \
            ids(Shop.shared.exclude(cheap_count__gt=0).order_by("pk")) == ids(Shop.objects.order_by("pk"))

    return {"save": save, "delete": delete, "refresh_from_db": refresh_from_db, "@shared": shared_member,
            "@expression": expression_member}


def _lookups(rows):
    def same(**kwargs):
        return ids(Product.shared.filter(**kwargs).order_by("pk")) == ids(Product.objects.filter(**kwargs).order_by("pk"))

    def q(*conds):
        return ids(Product.shared.filter(*conds).order_by("pk")) == ids(Product.objects.filter(*conds).order_by("pk"))

    found = {name: (lambda name=name: same(**{f"title__{name}": "tea"}))
             for name in ("iexact", "contains", "icontains", "startswith", "istartswith", "endswith", "iendswith")}
    return {
        **found,
        "exact": lambda: same(title="Cake") and same(title__exact="Cake"),
        "gt": lambda: same(price_cents__gt=350), "gte": lambda: same(price_cents__gte=350),
        "lt": lambda: same(price_cents__lt=350), "lte": lambda: same(price_cents__lte=350),
        "in": lambda: same(price_cents__in=[250, 900]),
        "isnull": lambda: same(note__isnull=True),
        "range": lambda: same(price_cents__range=(300, 600)),
        "&": lambda: q(Q(price_cents__gt=300) & Q(note__isnull=False)),
        "|": lambda: q(Q(price_cents__lt=300) | Q(title="Cake")),
        "~": lambda: q(~Q(title__icontains="tea")),
    }


def _relations(rows):
    def forward():
        shop = shared_view(Product.objects.get(title="Cake")).shop
        return isinstance(shop, SharedView) and shop.name == "Market"

    def reverse():
        products = shared_view(rows["corner"]).products
        return isinstance(products, SharedQuerySet) and products.count() == 2 and \
            products.filter(price_cents__gt=300).count() == 1

    def many_to_many():
        categories = shared_view(rows["market"]).categories
        return isinstance(categories, SharedQuerySet) and \
            sorted(categories.values_list("slug", flat=True)) == ["coffee", "tea"]

    def one_to_one():
        profile = Profile.objects.get()
        return shared_view(profile).token.code == "t1"

    def reverse_one_to_one():
        return shared_view(rows["token"]).profile.bio == "hello"

    def across():
        return ids(Product.shared.filter(shop__name="Corner").order_by("pk")) == \
            ids(Product.objects.filter(shop__name="Corner").order_by("pk")) and \
            ids(Shop.shared.filter(products__price_cents__gt=800)) == [rows["market"].pk]

    return {"forward": forward, "reverse": reverse, "many_to_many": many_to_many, "one_to_one": one_to_one,
            "reverse_one_to_one": reverse_one_to_one, "across": across}


def _geographic(rows):
    def dwithin():
        return ids(Place.shared.filter(location__dwithin=(HERE, D(m=2000)))) == [rows["near"].pk]

    def distance_lte():
        return ids(Place.shared.filter(location__distance_lte=(HERE, D(km=2)))) == [rows["near"].pk]

    def distance():
        near_first = Place.shared.order_by(Distance("location", HERE))
        far_first = Place.shared.order_by(Distance("location", HERE).desc())
        return ids(near_first) == [rows["near"].pk, rows["far"].pk] == ids(far_first)[::-1]

    return {"dwithin": dwithin, "distance_lte": distance_lte, "Distance": distance}


EXERCISES = {"lazy": _lazy, "evaluating": _evaluating, "write": _writes, "instance": _instance,
             "lookup": _lookups, "relation": _relations, "geographic": _geographic}


@pytest.mark.parametrize("entry", interface.entries(), ids=lambda e: f"{e.kind}:{e.name}")
def test_every_interface_entry_works_through_shared(entry, rows):
    exercises = EXERCISES[entry.kind](rows)
    assert entry.name in exercises, f"no exercise for {entry.kind} {entry.name}"
    assert exercises[entry.name]() is True


def test_every_exercise_is_an_entry(rows):
    for kind, make in EXERCISES.items():
        assert set(make(rows)) == set(interface.TABLES[kind]), kind


# --- the view of an instance ----------------------------------------------------------------------


def test_a_view_refuses_what_is_not_shared(rows):
    view = shared_view(Product.objects.get(title="Cake"))
    with pytest.raises(NotSharedError, match=r"^Product\.full_clean is not in the shared interface"):
        view.full_clean   # noqa: B018
    with pytest.raises(NotSharedError, match="reaches auth.User, which is not a SharedModel"):
        shared_view(rows["corner"]).owner   # noqa: B018
    with pytest.raises(NotSharedError):
        view.price_cents = F("price_cents") + 1
    with pytest.raises(NotSharedError, match="auth.User is not a SharedModel"):
        from django.contrib.auth.models import User
        shared_view(User(username="x"))


def test_a_member_runs_against_the_view(rows):
    """A `@shared` member read on the view gets the view as `self`: what it reaches is what Rust has."""
    from django_orm_bridge import shared

    seen = []

    @shared
    def probe(self) -> int:
        seen.append(type(self))
        return 1

    Product.probe = probe
    try:
        assert shared_view(Product.objects.get(title="Cake")).probe() == 1
    finally:
        del Product.probe
    assert seen == [SharedView]


def test_instances_out_of_shared_are_plain(rows):
    row = Product.shared.get(title="Cake")
    assert type(row) is Product and row.shop.name == "Market"


# --- the interface's data, the command and the docs -----------------------------------------------


def _rust_items() -> dict[str, set[str]]:
    """The support crate's items by type: an enum's variants, the methods of a type's impls and of
    a trait."""
    found: dict[str, set[str]] = {}
    for path in (REPO / "rust/src").glob("*.rs"):
        text = path.read_text(encoding="utf-8")
        for head in re.finditer(r"^(?:pub )?(enum|trait) (\w+)[^{;]*\{|^impl(?:<[^>]*>)? (\w+)(?:<[^{]*)?\s*\{",
                                text, re.M):
            kind, name = (head[1], head[2]) if head[2] else ("impl", head[3])
            depth, i = 1, head.end()
            while depth:
                depth += {"{": 1, "}": -1}.get(text[i], 0)
                i += 1
            body = text[head.end():i - 1]
            names = found.setdefault(name, set())
            names |= set(re.findall(r"\bfn (\w+)", body))
            if kind == "enum":
                names |= set(re.findall(r"^    (\w+)\b", body, re.M))
    return found


def test_every_rust_counterpart_exists_in_the_support_crate():
    items = _rust_items()
    for entry in interface.entries():
        if entry.rust is None:
            continue
        owner, name = entry.rust.split("::")
        assert name in items.get(owner, set()), f"{entry.kind} {entry.name}: no {entry.rust} in rust/src"


# The counterparts whose name is not the Python name, each by meaning (review of Task 10, M13).
RENAMED = {"__getitem__": "QuerySet::slice", "__iter__": "QuerySet::to_vec", "refresh_from_db": "Store::get",
           "forward": "RelationKind::ForeignKey", "&": "Cond::And", "|": "Cond::Or", "~": "Cond::Not",
           "@expression": "Cond::Member", "across": "Cond::Via", "Distance": "Order::Distance",
           "reverse": "QuerySet::reverse"}


def _camel(name: str) -> str:
    return "".join(part.capitalize() for part in name.split("_"))


def test_every_rust_counterpart_means_its_entry():
    # the names must agree by rule, not only exist: `exists` on `QuerySet::one` would pass the
    # existence test above; here it fails
    for entry in interface.entries():
        if entry.rust is None:
            continue
        if entry.name in RENAMED and not (entry.kind == "relation" and entry.name == "reverse"):
            expected = RENAMED[entry.name]
        elif entry.kind in ("lazy", "evaluating", "write"):
            expected = f"QuerySet::{entry.name}"
        elif entry.kind == "instance":
            expected = f"Store::{entry.name}"
        elif entry.kind in ("lookup", "geographic"):
            expected = f"Op::{_camel(entry.name)}"
        else:   # relations: the kind of RelationMeta
            expected = f"RelationKind::{_camel(entry.name)}"
        assert entry.rust == expected, f"{entry.kind} {entry.name}: {entry.rust}, by its meaning {expected}"


def test_every_lookup_of_the_rust_crate_is_in_the_interface():
    ops = {e.rust for e in interface.entries() if e.rust and e.rust.startswith("Op::")}
    text = (REPO / "rust/src/query.rs").read_text(encoding="utf-8")
    variants = re.search(r"pub const ALL: \[Op; \d+\] = \[(.*?)\];", text, re.S)[1]
    assert {v.strip() for v in variants.split(",") if v.strip()} == ops


def test_lookup_by_name():
    assert interface.queryset_method("count").rust == "QuerySet::count"
    assert interface.queryset_method("__iter__").rust == "QuerySet::to_vec"
    assert interface.queryset_method("values_list").rust == "QuerySet::values_list"
    assert interface.queryset_method("delete").kind == "write"
    assert interface.instance_method("delete").rust == "Store::delete"
    assert interface.queryset_method("annotate") is None
    assert interface.lookup("icontains").rust == "Op::Icontains"
    assert interface.lookup("dwithin").kind == "geographic"
    assert interface.lookup("regex") is None
    assert interface.reason("annotate") == "use @expression"
    assert interface.message("QuerySet", "annotate") == \
        "QuerySet.annotate is not in the shared interface (django_orm_bridge): use @expression"


def test_the_interface_command():
    out = io.StringIO()
    call_command("orm_bridge", "interface", stdout=out)
    assert out.getvalue() == interface.markdown()
    assert "| Queryset, evaluating | `qs.count()` | `QuerySet::count` |" in out.getvalue()
    out = io.StringIO()
    call_command("orm_bridge", "interface", "--format", "json", stdout=out)
    found = json.loads(out.getvalue())
    assert found == interface.as_json()
    assert found["refused"]["annotate"] == "use @expression"
    assert {"name": "count", "kind": "evaluating", "python": "qs.count()", "rust": "QuerySet::count", "note": "",
            "translated": True} in found["entries"]["evaluating"]
    # the writes are in the interface, not yet translated inside shared members (0.4): it says so
    assert {e["name"]: e["translated"] for e in found["entries"]["write"]} == \
        {"create": False, "update": False, "delete": False}
    assert [e["translated"] for e in found["entries"]["instance"]] == [False, False, False, True, True]
    assert "| Instance | `instance.save()` | `Store::save` | generated as `model.save(&store)`; not yet translated " \
           "inside shared members |" in interface.markdown()


def test_the_docs_table_is_the_interface():
    page = (REPO / "docs/shared-model.md").read_text(encoding="utf-8")
    start = "<!-- interface: the output of `manage.py orm_bridge interface` -->\n"
    assert start in page
    table = page.split(start, 1)[1].split("<!-- /interface -->", 1)[0]
    assert table == interface.markdown(), (
        "docs/shared-model.md: the interface table is stale; paste the output of "
        "`manage.py orm_bridge interface` between its markers")


# --- the review of Task 10, I1: a view (and a related view) is a value ----------------------------


def test_a_view_and_a_related_view_are_values(rows):
    corner = Shop.objects.get(name="Corner")
    view = shared_view(corner)
    # self.rel.filter(owner=self): a member filtering its own relation by self
    assert view.products.filter(shop=view).count() == 2
    assert Product.shared.filter(shop__in=[view]).count() == 2
    assert Product.shared.filter(Q(shop=view) | Q(title="none")).count() == 2
    # Model.shared.filter(parent=self.parent): by a related row of the view
    product = shared_view(Product.objects.filter(shop=corner).first())
    assert Product.shared.filter(shop=product.shop).count() == 2
    assert Product.shared.exclude(shop=product.shop).get(title="Cake").title == "Cake"
    # create and update with a view as the value
    created = Product.shared.create(shop=view, title="Made")
    assert created.shop_id == corner.pk
    market = shared_view(Shop.objects.get(name="Market"))
    assert Product.shared.filter(title="Made").update(shop=market) == 1
    assert Product.objects.get(title="Made").shop_id == market.instance.pk


def test_a_member_run_through_the_view_filters_by_self(rows):
    def siblings(self) -> int:
        return Product.shared.filter(shop=self.shop).exclude(pk=self.pk).count()

    product = Product.objects.get(title="Green tea")
    view = shared_view(product)
    assert siblings(view) == siblings(product) == 1


def test_django_probing_a_view_gets_attribute_error():
    view = shared_view(Shop(name="x", location=HERE))
    assert not hasattr(view, "resolve_expression")
    assert not hasattr(view, "_prepare")
    with pytest.raises(NotSharedError):
        view.annotate   # a name of the interface's kind still says why


# --- the review of Task 10, minors ---------------------------------------------------------------


def test_shared_reads_every_row_whatever_the_base_manager(monkeypatch):
    # M2: a Meta.base_manager_name that filters is not followed (Rust has every row)
    Club.objects.model._base_manager.create(name="")
    Club.objects.create(name="chess")
    monkeypatch.setitem(Club._meta.__dict__, "base_manager", Club.objects)
    assert Club._base_manager.count() == 1
    assert Club.shared.count() == 2


def test_a_field_named_shared_on_a_shared_model_is_a_check_error(settings):
    # M3: it would replace the interface silently
    from django_orm_bridge.checks import check_model
    from django.apps import apps

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    found = check_model(apps.get_model("checked", "Hiding"))
    assert [m.id for m in found] == ["orm_bridge.E003"]
    assert found[0].msg == ("checked.Hiding.shared is not the shared interface (django_orm_bridge): a field, a "
                            "relation or an attribute of the model replaces it; rename it")


@pytest.mark.parametrize("call, message", [
    # M4: a lookup on an @expression member is checked against the member's kind
    (lambda: Shop.shared.filter(product_count__icontains="2"),
     "the lookup icontains does not apply to the @expression member product_count \\(int\\)"),
    # M5: Distance takes a field and a point, nothing else
    (lambda: Place.shared.order_by(Distance("location", HERE, spheroid=True)),
     "Distance\\(...\\)\\) takes a geometry field of shapes.Place and a point, and nothing else \\(no spheroid\\)"),
    # M6: a Q child that is not a lookup
    (lambda: Shop.shared.filter(Q(Q(name="x") | Q(name="y"), F("name"))), "a condition is a Q object or a lookup"),
    # M7: a transform names itself
    (lambda: Shop.shared.filter(opened__date__gt="2020-01-01"), "the transform date \\(opened__date__gt\\) is not in "
                                                                 "the shared interface"),
])
def test_review_minors_refused(call, message):
    with pytest.raises(NotSharedError, match=message):
        call()


# --- the final review of 0.4, I3: the view must not change a result ------------------------------


def test_a_view_keeps_the_join_of_a_many_to_many_manager(rows):
    # Django's `self.categories.all()` is the manager's queryset; its next filter reuses the
    # manager's join (sticky). The view gave one `.all()` more, which drops it.
    for shop in Shop.objects.all():
        plain = list(shop.categories.all().filter(shops__name="Market").values_list("slug", flat=True))
        viewed = shared_view(shop).categories.all().filter(shops__name="Market").values_list("slug", flat=True)
        assert sorted(viewed) == sorted(plain), shop.name


def test_a_views_relation_is_not_iterable_as_djangos_manager(rows):
    # the recheck, N3: `list(self.products)` raises in Django; the view must not answer it
    shop = Shop.objects.get(name="Corner")
    for subject in (shop, shared_view(shop)):
        with pytest.raises(TypeError, match="object is not iterable"):
            list(subject.products)
        with pytest.raises(TypeError, match="object is not subscriptable"):
            subject.products[0:1]
    assert len(list(shared_view(shop).products.all())) == 2
