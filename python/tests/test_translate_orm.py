"""The translator of `@shared` members that use the database (0.4): querysets, relations and other
members, checked against the shared interface (`interface.py`), as trees and as printed Rust.

The members used here are on the example models (`tests/example/shop`), where the end-to-end
parity proof runs them on Django, `SeaOrmStore` and `MemoryStore`; the refusals are written in
this file."""

import itertools
import linecache
import re

import django
import pytest
from django.db import connection
from django.db.models import F, Q, QuerySet

from django_orm_bridge import shared
from django_orm_bridge.export import _member, describe
from django_orm_bridge.translate import TranslationError, database, translate
from django_orm_bridge.targets.rust import crate
from tests.example.shapes.models import Club
from tests.example.shop.models import Category, Product, Shop, Tagged
from tests.helpers import member, tree, tree_of

C = "crate::generated::shop::category"
P = "crate::generated::shop::product"
S = "crate::generated::shop::shop"
STORE = "django_orm_bridge::Store"
ERROR = "django_orm_bridge::StoreError"


_defined = itertools.count()


def define(source, name="f", **names):
    """The function `name` of `source`, with a source `inspect` can read (as the translator does)."""
    filename = f"<test_translate_orm {next(_defined)}>"
    linecache.cache[filename] = (len(source), None, source.splitlines(True), filename)
    exec(compile(source, filename, "exec"), names)   # noqa: S102 - the test's own source
    return names[name]


def refused(source, src_model=Shop, **names):
    """The message of the translator's refusal of `source` (without its file and line)."""
    with pytest.raises(TranslationError) as e:
        translate(shared(define(source, **names)).__orm_bridge__, src_model)
    return str(e.value).split(": ", 1)[1]


def refusal(func, src_model=Shop):
    with pytest.raises(TranslationError) as e:
        tree(func, src_model)
    assert re.match(r".*test_translate_orm\.py:\d+: ", str(e.value)), str(e.value)
    return str(e.value).split(": ", 1)[1]


@pytest.fixture(scope="module")
def paths(django_db_blocker):
    with django_db_blocker.unblock():
        return crate.paths(describe())


def rust(model, name, paths):
    """The method `name` of `model` as `<Model>Shared` gets it."""
    desc = _member(model, member(model, name), connection)
    return crate.shared_method(model._meta.label, desc, paths)


def future(output):
    return (f"impl std::future::Future<Output = Result<{output}, {ERROR}>> + django_orm_bridge::MaybeSend\n"
            "where\n    Self: django_orm_bridge::MaybeSync,\n{\n    async move {\n")


# --- the spec's example -------------------------------------------------------------------------


def test_the_example_as_a_tree():
    t = tree_of(Shop, "leaf_categories")
    assert t["op"] == "let" and t["name"] == "categories"
    assert t["type"] == {"queryset": "shop.Category"}
    source = t["value"]
    assert source["op"] == "qs_call" and source["fn"] == "filter"
    assert source["qs"] == {"op": "queryset", "source": "relation", "relation": "categories",
                            "kind": "many_to_many", "model": "shop.Category",
                            "type": {"queryset": "shop.Category"}}
    # rel__isnull=True across a multi-valued relation: no related row, which repeats no row
    assert source["cond"] == {"cond": "empty", "model": "shop.Category", "relation": "children",
                              "target": "shop.Category"}
    body = t["body"]
    assert body["op"] == "if"
    assert body["test"] == {"op": "truthy", "type": "bool",
                            "x": {"op": "member", "name": "product_count", "kind": "expression",
                                  "model": "shop.Shop", "database": "async", "of": None, "type": "int"}}
    assert body["then"]["cond"] == {"cond": "lookup", "model": "shop.Category", "field": "parent_id",
                                    "class": "django.db.models.ForeignKey", "lookup": "isnull",
                                    "value": {"op": "lit", "value": False, "type": "bool"}}
    assert body["else"] == {"op": "local", "name": "categories", "type": {"queryset": "shop.Category"}}
    assert database(t) == "async"


def test_the_example_as_rust(paths):
    assert rust(Shop, "leaf_categories", paths) == (
        f"fn leaf_categories<'s, S: {STORE}>(&self, store: &'s S) -> "
        + future(f"django_orm_bridge::QuerySet<'s, {C}::Model, S>")
        + f"        let categories = self.categories(store).filter({C}::fields::CHILDREN.is_empty());\n"
        f"        Ok(if self.product_count(store).await? != 0 {{ categories.filter({C}::fields::PARENT_ID.isnull(false)) }}"
        " else { categories })\n    }\n}")


def test_the_description_says_how_a_member_uses_the_database():
    shop = next(m for m in describe()["models"] if m["name"] == "Shop")
    found = {m["name"]: m.get("database") for m in shop["members"] if m["kind"] == "shared"}
    assert found["lon"] == "none" and found["leaf_categories"] == "async"
    assert found["score"] is None   # native: not translated


# --- querysets ----------------------------------------------------------------------------------


def test_a_chain_of_lazy_methods_takes_the_store_and_awaits_nothing(paths):
    # filter().exclude().order_by()[:3]: built, not evaluated
    t = tree_of(Shop, "cheap_products")
    assert [t["fn"], t["qs"]["fn"], t["qs"]["qs"]["fn"], t["qs"]["qs"]["qs"]["fn"]] == \
        ["slice", "order_by", "exclude", "filter"]
    assert (t["start"], t["stop"]) == (0, 3)
    assert t["qs"]["keys"] == [{"field": "price_cents", "model": "shop.Product", "desc": True},
                               {"field": "id", "model": "shop.Product", "desc": False}]
    assert database(t) == "queryset"
    assert rust(Shop, "cheap_products", paths) == (
        f"fn cheap_products<'s, S: {STORE}>(&self, store: &'s S) -> django_orm_bridge::QuerySet<'s, {P}::Model, S> {{\n"
        f"    self.products(store).filter({P}::fields::PRICE_CENTS.lt(300)).exclude({P}::fields::NOTE.isnull(false))"
        f".order_by([{P}::fields::PRICE_CENTS.desc(), {P}::fields::ID.asc()]).slice(0, Some(3))\n}}")


def test_evaluating_methods(paths):
    assert tree_of(Shop, "product_total")["fn"] == "count"
    assert rust(Shop, "product_total", paths) == (
        f"fn product_total<S: {STORE}>(&self, store: &S) -> " + future("i64")
        + "        Ok(self.products(store).count().await? as i64)\n    }\n}")
    # one awaited call is the result itself, not `Ok(call.await?)`
    assert rust(Shop, "has_notes", paths).endswith(
        f"        self.products(store).filter({P}::fields::NOTE.isnull(false) | {P}::fields::TITLE.startswith(\"T\"))"
        ".exists().await\n    }\n}")
    assert rust(Shop, "tea", paths) == (
        f"fn tea<S: {STORE}>(&self, store: &S) -> " + future(f"{P}::Model")
        + f"        self.products(store).get({P}::fields::TITLE.startswith(\"T\")).await\n    }}\n}}")
    assert tree_of(Shop, "last_product")["type"] == {"optional": {"model": "shop.Product"}}
    assert rust(Shop, "last_product", paths) == (
        f"fn last_product<S: {STORE}>(&self, store: &S) -> " + future(f"Option<{P}::Model>")
        + "        self.products(store).last().await\n    }\n}")


def test_first_into_a_local_narrowed_then_read(paths):
    t = tree_of(Shop, "first_title")
    assert t["op"] == "let" and t["value"]["fn"] == "first"
    printed = rust(Shop, "first_title", paths)
    # the None test narrows the local as in Python; Rust unwraps it there, which clippy would question
    assert printed.startswith("#[allow(clippy::unnecessary_unwrap)]\nfn first_title<")
    assert printed.endswith(
        f"        let product = self.products(store).order_by([{P}::fields::PRICE_CENTS.asc()]).first().await?;\n"
        "        Ok(if product.is_none() { None } else { "
        f"Some({P}::ProductLike::title(product.as_ref().unwrap()).to_string()) }})\n    }}\n}}")


def test_values_list(paths):
    t = tree_of(Shop, "prices")
    assert t["type"] == {"list": "int"}
    assert rust(Shop, "prices", paths).endswith(
        f"        Ok(self.products(store).order_by([{P}::fields::PRICE_CENTS.desc(), {P}::fields::ID.asc()])"
        f".values_list({P}::fields::PRICE_CENTS).await?.into_iter().map(i64::from).collect::<Vec<i64>>())\n    }}\n}}")
    assert tree_of(Shop, "titles")["type"] == {"list": "str"}


def test_a_member_calling_an_async_member(paths):
    t = tree_of(Shop, "busy")
    assert t["l"] == {"op": "member", "name": "product_total", "kind": "shared", "model": "shop.Shop",
                      "database": "async", "of": None, "type": "int"}
    assert rust(Shop, "busy", paths).endswith("        Ok(self.product_total(store).await? > 2i64)\n    }\n}")
    # and one returning a queryset, which is awaited, then evaluated
    assert rust(Shop, "leaf_count", paths).endswith(
        "        Ok(self.leaf_categories(store).await?.count().await? as i64)\n    }\n}")


def test_a_manager_an_ordering_by_a_member_and_own_values(paths):
    assert rust(Shop, "ranked", paths) == (
        f"fn ranked<'s, S: {STORE}>(&self, store: &'s S) -> django_orm_bridge::QuerySet<'s, {S}::Model, S> {{\n"
        f"    {S}::Model::objects(store).exclude({S}::fields::ID.exact(self.id()))"
        f".order_by([{S}::expressions::PRODUCT_COUNT.desc(), {S}::fields::ID.asc()]).slice(0, Some(2))\n}}")


# --- relations ----------------------------------------------------------------------------------


def test_a_forward_relation_read(paths):
    t = tree_of(Product, "shop_type")
    assert t["of"] == {"op": "related", "name": "shop", "kind": "forward", "model": "shop.Shop", "null": False,
                       "type": {"model": "shop.Shop"}}
    assert rust(Product, "shop_type", paths).endswith(
        f"        Ok({S}::ShopLike::r#type(&self.shop(store).await?).map(str::to_string))\n    }}\n}}")
    # a pure member and an @expression member of the related row
    assert rust(Product, "shop_lon", paths).endswith(
        f"        Ok({S}::ShopShared::lon(&self.shop(store).await?))\n    }}\n}}")
    assert rust(Product, "shop_size", paths).endswith(
        f"        {S}::ShopLike::product_count(&self.shop(store).await?, store).await\n    }}\n}}")


def test_a_nullable_forward_relation_narrowed(paths):
    t = tree_of(Category, "parent_slug")
    assert t["test"]["x"]["type"] == {"optional": {"model": "shop.Category"}}
    assert t["else"]["of"]["type"] == {"model": "shop.Category"}   # narrowed
    assert rust(Category, "parent_slug", paths).endswith(
        "        Ok(if self.parent(store).await?.is_none() { None } else { "
        f"Some({C}::CategoryLike::slug(&self.parent(store).await?.ok_or_else(|| {ERROR}::DoesNotExist {{ "
        "model: \"shop.Category\".to_owned() })?).to_string()) })\n    }\n}")


def test_a_narrowed_nullable_field_as_a_value(paths):
    assert rust(Category, "same_parent", paths).endswith(
        f"    if self.parent_id().is_none() {{ {C}::Model::objects(store).none() }} else {{ "
        f"{C}::Model::objects(store).filter({C}::fields::PARENT_ID.exact(self.parent_id().unwrap()))"
        f".exclude({C}::fields::SLUG.exact(self.slug())) }}\n}}")


# --- conditions as the mapping table of docs/queries.md -----------------------------------------


def cond_of(model, name):
    return tree_of(model, name)["qs"]["cond"]


def test_several_keywords_in_one_call_are_one_related_row():
    c = tree_of(Category, "one_call")["qs"]["cond"]
    assert c["cond"] == "via" and c["relation"] == "products"
    assert c["inner"]["cond"] == "and" and [a["field"] for a in c["inner"]["args"]] == ["price_cents", "title"]


def test_chained_calls_are_two_related_rows():
    t = tree_of(Category, "two_calls")
    first, second = t["qs"]["qs"]["cond"], t["qs"]["cond"]
    assert first["cond"] == second["cond"] == "via"
    assert first["inner"]["field"] == "price_cents" and second["inner"]["field"] == "title"


def test_exclude_with_several_keywords_is_one_negation_of_two_steps(paths):
    t = tree_of(Category, "excluded")
    assert t["fn"] == "exclude"
    c = t["cond"]
    assert c["cond"] == "and" and [a["cond"] for a in c["args"]] == ["via", "via"]
    assert rust(Category, "excluded", paths) == (
        f"fn excluded<'s, S: {STORE}>(&self, store: &'s S) -> django_orm_bridge::QuerySet<'s, {S}::Model, S> {{\n"
        f"    self.shops(store).exclude({S}::fields::PRODUCTS.via({P}::fields::PRICE_CENTS.gt(1000))"
        f" & {S}::fields::PRODUCTS.via({P}::fields::TITLE.startswith(\"T\")))\n}}")


def test_rel_f_isnull_true_matches_a_missing_related_row(paths):
    c = tree_of(Category, "null_notes")["qs"]["cond"]
    assert c["cond"] == "or" and c["args"][1] == {"cond": "empty", "model": "shop.Shop", "relation": "products",
                                                  "target": "shop.Product"}
    assert f"filter({S}::fields::PRODUCTS.via({P}::fields::NOTE.isnull(true)) | {S}::fields::PRODUCTS.is_empty())" \
        in rust(Category, "null_notes", paths)


def test_rel_isnull(paths):
    assert rust(Category, "bare_shops", paths).endswith(f"filter({S}::fields::PRODUCTS.is_empty())\n}}")
    assert f"filter({S}::fields::PRODUCTS.exists()).distinct().count().await?" in rust(Category, "stocked_shops", paths)


def test_in_with_none_is_translated_for_the_running_django_and_says_which(paths):
    kept = django.VERSION >= (6, 1)
    version = f"{django.VERSION[0]}.{django.VERSION[1]}"
    c = tree_of(Category, "typed_shops")["cond"]
    assert c["lookup"] == "in" and c["django"] == version and [v["value"] for v in c["value"]] == ["café"]
    assert f"filter({S}::fields::TYPE.is_in([\"café\"]))" in rust(Category, "typed_shops", paths)
    c = tree_of(Category, "untyped_shops")["cond"]
    printed = rust(Category, "untyped_shops", paths)
    if kept:
        assert c["cond"] == "or" and c["args"][0]["django"] == version
        assert f"exclude({S}::fields::TYPE.is_in([\"café\"]) | {S}::fields::TYPE.isnull(true))" in printed
    else:
        assert c["cond"] == "lookup" and c["django"] == version
        assert f"exclude({S}::fields::TYPE.is_in([\"café\"]))" in printed


def test_q_objects(paths):
    printed = rust(Product, "siblings", paths)
    assert printed == (
        f"fn siblings<'s, S: {STORE}>(&self, store: &'s S) -> django_orm_bridge::QuerySet<'s, {P}::Model, S> {{\n"
        f"    {P}::Model::objects(store).filter({P}::fields::SHOP_ID.exact(self.shop_id()))"
        f".exclude({P}::fields::ID.exact(self.id()))"
        f".filter({P}::fields::PRICE_CENTS.lt(100) | !{P}::fields::NOTE.isnull(true))"
        f".order_by([{P}::fields::ID.asc()])\n}}")


# --- refusals, each with its message -----------------------------------------------------------


def test_annotate_is_refused_with_the_interface_reason():
    def f(self) -> int:
        return self.products.annotate(n=F("id")).count()
    assert refusal(f) == "QuerySet.annotate is not in the shared interface: use @expression"


@pytest.mark.parametrize("call, entry", [
    ("self.save()", "instance.save()"),
    ("self.refresh_from_db()", "instance.refresh_from_db()"),
    ("self.delete()", "instance.delete()"),
    ("self.products.update(title='x')", "qs.update(**fields)"),
    ("self.products.all().delete()", "qs.delete()"),
    ("Product.shared.create(title='x')", "Model.shared.create(**fields)"),
])
def test_writes_are_refused_in_this_version(call, entry):
    assert refused(f"def f(self) -> int:\n    return {call}\n", Product=Product) == \
        f"{entry} is in the shared interface but not yet translated inside shared members"


def test_a_repeating_filter_without_distinct_is_refused():
    def f(self) -> QuerySet["Shop"]:
        return Shop.shared.filter(products__price_cents__gt=1)
    assert refusal(f, Category) == ("filter(products__price_cents__gt=...) across the multi-valued relation products "
                                    "can repeat a row, which the stores give once: add .distinct()")

    def counted(self) -> int:
        return Shop.shared.filter(products__isnull=False).count()
    assert refusal(counted, Category) == ("filter(products__isnull=...) across the multi-valued relation products "
                                          "can repeat a row, which the stores give once: add .distinct()")


def test_conditions_that_cannot_repeat_a_row_need_no_distinct():
    def f(self) -> QuerySet["Shop"]:
        return Shop.shared.exclude(products__price_cents__gt=1).filter(products__isnull=True)
    assert database(tree(f, Category)) == "queryset"


def test_distinct_anywhere_in_the_chain_is_enough():
    def f(self) -> int:
        return Shop.shared.distinct().filter(products__price_cents__gt=1).count()
    assert database(tree(f, Category)) == "async"


def test_a_member_reaching_a_model_that_is_not_shared_is_refused():
    def f(self) -> str:
        return self.owner.username
    assert refusal(f) == "shop.Shop.f reaches auth.User, which is not a SharedModel (self.owner)"


def test_a_member_using_the_database_on_a_model_that_is_not_shared_is_refused():
    def f(self) -> int:
        return Tagged.objects.count()
    with pytest.raises(TranslationError) as e:
        tree(f, Tagged)
    assert str(e.value).split(": ", 1)[1] == \
        "shop.Tagged.f uses the database (Tagged.objects) but shop.Tagged is not a SharedModel"


@pytest.mark.parametrize("source, message", [
    ("x = self.price_cents\n    x = 1\n    return x", "x is assigned twice; a local is assigned once"),
    ("x = 1\n    x += 1\n    return x", "unsupported construct: AugAssign"),
    ("x, y = 1, 2\n    return x", "unsupported construct: Tuple"),
    ("return y", "y is not a local assigned before it is used"),
    ("x = None\n    return 1", "x = None: a local needs a value whose type is known"),
])
def test_locals(source, message):
    assert refused(f"def f(self) -> int:\n    {source}\n", Product) == message


def test_locals_assigned_on_every_path_before_their_use():
    def f(self) -> int:
        n = self.price_cents
        if n > 10:
            m = n * 2
            return m
        return n
    t = tree(f, Product)
    assert t["op"] == "let" and t["body"]["then"]["op"] == "let"
    assert database(t) == "none"
    assert crate.shared_method("shop.Product", {"name": "f", "returns": "int", "tree": t}) == (
        "fn f(&self) -> i64 {\n    let n = i64::from(self.price_cents());\n"
        "    if n > 10i64 { n * 2i64 } else { n }\n}")   # `m`, returned as it is read, is inlined


@pytest.mark.parametrize("source, message", [
    ("return self.products.count() if self.products else 0", "QuerySet.__bool__ is not in the shared interface: use exists()"),
    ("return self.products.all()[0].price_cents", "QuerySet[0] is not in the shared interface: use [a:b] or first()"),
    ("return self.products.filter(shop__products__price_cents=1).count()",
     "shop__products__price_cents crosses more than one relation, which the shared interface does not"),
    ("return self.products.filter(title__regex='x').count()", "the lookup regex (title__regex) is not in the shared interface"),
    ("return self.products.filter(price_cents=F('id')).count()",
     "F is not in the shared interface: F expressions are not shared; give the value"),
    ("return self.products", "self.products is a manager: use self.products.all()"),
    ("return Product.objects.order_by(Distance('x', 1)).count()",
     "order_by(Distance(...)) is in the shared interface but not yet translated inside shared members"),
    ("return self.categories.filter(shops__type='x').count()",
     "shops__type follows the relation back through self.categories, whose join Django reuses: "
     "filter Category.shared instead"),
])
def test_refusals_name_the_interface(source, message):
    assert refused(f"def f(self) -> int:\n    {source}\n", F=F, Product=Product, Distance=object) == message


def test_a_custom_default_manager_is_refused():
    assert refused("def f(self) -> int:\n    return Club.objects.count()\n", Club=Club) == (
        "Club.objects is a custom manager, whose rows Rust does not know (Named.get_queryset): use Club.shared, or "
        "declare the manager in ORM_BRIDGE['PLAIN_MANAGERS'] if it returns every row")


def test_members_that_call_each_other_are_refused():
    Shop.f = property(shared(define("def f(self) -> int:\n    return self.f\n")))
    try:
        with pytest.raises(TranslationError) as e:
            translate(member(Shop, "f"), Shop)
        assert str(e.value).split(": ", 1)[1] == "self.f: members that call each other are not translated"
    finally:
        del Shop.f


def test_pure_members_keep_their_signature():
    assert database(tree_of(Shop, "lon")) == "none"
    assert crate.shared_method("shop.Shop", {"name": "lon", "returns": "float", "tree": tree_of(Shop, "lon")}) == \
        'fn lon(&self) -> f64 {\n    self.location().x().expect("point")\n}'


# --- the final review of 0.4: the fix wave -------------------------------------------------------

REPEAT = ("filter(products__price_cents__gt=...) across the multi-valued relation products can repeat a row, which "
          "the stores give once: add .distinct()")


@pytest.mark.parametrize("source", [
    # I1: whether a queryset can repeat rows is a property of the value, through a conditional
    "qs = Shop.shared.filter(products__price_cents__gt=1) if self.slug else Shop.shared.all()\n    return qs.count()",
    "return (Shop.shared.filter(products__price_cents__gt=1) if self.slug else Shop.shared.none()).count()",
])
def test_a_conditional_keeps_the_row_once_rule(source):
    assert refused(f"def f(self) -> int:\n    {source}\n", Category, Shop=Shop) == REPEAT


def test_a_conditional_returned_keeps_the_row_once_rule():
    source = ("def f(self) -> QuerySet['Shop']:\n"
              "    return Shop.shared.filter(products__price_cents__gt=1).order_by('id') if self.slug else "
              "Shop.shared.none()\n")
    assert refused(source, Category, Shop=Shop, QuerySet=QuerySet) == REPEAT


def test_values_list_of_a_distinct_queryset_is_refused():
    # I2: Django removes duplicate values there (SELECT DISTINCT on the column); the stores do not
    source = "def f(self) -> list[int]:\n    return list(self.products.distinct().order_by('id').values_list('price_cents', flat=True))\n"
    assert refused(source) == ("values_list('price_cents') of a distinct() queryset is not translated: Django removes "
                               "duplicate values there, the stores give one value per row")


@pytest.mark.parametrize("source, through", [
    # I3: the many-to-many manager's join reaches the next filter through a member and a conditional
    ("return self.categories_all.filter(shops__type='x').distinct().count()",
     "self.categories_all (from self.categories)"),
    ("qs = self.categories.all() if self.name else Category.shared.none()\n    return qs.filter(shops__type='x').distinct().count()",
     "self.categories"),
])
def test_the_join_of_a_many_to_many_manager_is_carried(source, through):
    Shop.categories_all = property(shared(define(
        "def categories_all(self) -> QuerySet['Category']:\n    return self.categories.all()\n",
        name="categories_all", QuerySet=QuerySet)))
    try:
        assert refused(f"def f(self) -> int:\n    {source}\n", Shop, Category=Category) == (
            f"shops__type follows the relation back through {through}, whose join Django reuses: filter "
            "Category.shared instead")
    finally:
        del Shop.categories_all


def test_a_relation_to_a_model_whose_default_manager_filters_is_refused(settings):
    # I4: Django's related manager reads the target's default manager
    from django.apps import apps

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    assert refused("def f(self) -> int:\n    return self.clubs.count()\n", apps.get_model("checked", "Fan")) == (
        "self.clubs reads shapes.Club through its default manager tests.example.shapes.models.Named, a custom manager "
        "whose rows Rust does not know (Named.get_queryset): " + PLAIN_HINT.format(model="Club"))


def test_list_of_a_queryset(paths):
    # I5: list(qs) is the rows, to_vec()
    t = tree_of(Shop, "product_list")
    assert t["fn"] == "list" and t["type"] == {"list": {"model": "shop.Product"}}
    assert rust(Shop, "product_list", paths).endswith(
        f"        self.products(store).order_by([{P}::fields::ID.asc()]).to_vec().await\n    }}\n}}")


def test_a_slice_needs_an_order(settings):
    # I6: Django's rows without an order are the heap's, the stores' by key
    assert refused("def f(self) -> int:\n    return self.products.all()[:2].count()\n") == \
        "a slice of a queryset without an order: add order_by(...) before slicing"
    # Meta.ordering is an order
    from django.apps import apps

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    ordered = apps.get_model("checked", "Ordered")
    assert database(tree(define("def f(self) -> int:\n    return Ordered.shared.all()[1:3].count()\n",
                                Ordered=ordered), ordered)) == "async"


@pytest.mark.parametrize("call, message", [
    # review Minor 5: what Django refuses on a slice
    ("filter(title='x')", "Cannot filter a query once a slice has been taken."),
    ("exclude(title='x')", "Cannot filter a query once a slice has been taken."),
    ("order_by('id')", "Cannot reorder a query once a slice has been taken."),
    ("reverse()", "Cannot reverse a query once a slice has been taken."),
    ("distinct()", "Cannot create distinct fields once a slice has been taken."),
    ("last()", "Cannot reverse a query once a slice has been taken."),
    ("get(title='x')", "Cannot filter a query once a slice has been taken."),
])
def test_what_django_refuses_after_a_slice(call, message):
    source = f"def f(self) -> int:\n    x = self.products.order_by('id')[:2].{call}\n    return 1\n"
    assert refused(source) == message


@pytest.mark.parametrize("source, message", [
    # review Minor 1: writes in statement form name the entry
    ("self.save()\n    return 1", "instance.save() is in the shared interface but not yet translated inside shared members"),
    ("Product.shared.create(title='x')\n    return 1",
     "Model.shared.create(**fields) is in the shared interface but not yet translated inside shared members"),
    # review Minor 3
    ("return self.products.first().price_cents", "self.products.first() can be None here; handle None first"),
    ("if self.top_price is None:\n        return -1\n    return self.top_price",
     "self.top_price is an @expression member, read again each time: assign it to a local and narrow the local"),
])
def test_review_minor_messages(source, message):
    assert refused(f"def f(self) -> int:\n    {source}\n", Product=Product) == message


def test_pk_across_a_relation_and_self_as_a_value(paths):
    # review Minor 2 and 3: `rel__pk` and `rel=self`
    t = tree_of(Category, "shops_by_pk")
    assert t["qs"]["qs"]["cond"]["inner"]["field"] == "slug"
    assert f"{P}::fields::SHOP_ID.exact(self.id())" in rust(Shop, "own_products", paths)


@pytest.mark.parametrize("name", ["Ok", "Some", "Err", "super", "crate", "Self"])
def test_a_local_named_as_rust_reserves_is_renamed(name):
    # review Minor 6
    t = translate(shared(define(f"def f(self) -> int:\n    {name} = self.price_cents\n    return {name} + 1\n")).__orm_bridge__,
                  Product)
    printed = crate.shared_method("shop.Product", {"name": "f", "returns": "int", "tree": t})
    assert f"let {name}_ = " in printed and f"{name}_ + 1i64" in printed


def test_a_returned_local_read_once_is_inlined():
    # review Minor 7: no `let x = ...; x` (clippy's let_and_return)
    t = translate(shared(define("def f(self) -> int:\n    x = self.price_cents\n    return x\n")).__orm_bridge__, Product)
    assert crate.shared_method("shop.Product", {"name": "f", "returns": "int", "tree": t}) == \
        "fn f(&self) -> i64 {\n    i64::from(self.price_cents())\n}"


# Every entry the interface marks translated, through a real member (the final review of 0.4, I5):
# what interface.py, docs/decorators.md and the CHANGELOG promise is accepted.
from django_orm_bridge import interface   # noqa: E402
from tests.example.shapes.models import Profile, Token   # noqa: E402

SWEEP = {
    "all": ("int", "return self.products.all().count()"),
    "filter": ("int", "return self.products.filter(title='x').count()"),
    "exclude": ("int", "return self.products.exclude(title='x').count()"),
    "order_by": ("int", "return self.products.order_by('-id').count()"),
    "reverse": ("int", "return self.products.order_by('id').reverse().count()"),
    "distinct": ("int", "return self.products.distinct().count()"),
    "__getitem__": ("int", "return self.products.order_by('id')[1:3].count()"),
    "none": ("int", "return self.products.none().count()"),
    "get": ("str", "return self.products.get(title='x').title"),
    "first": ("bool", "return self.products.first() is None"),
    "last": ("bool", "return self.products.last() is None"),
    "count": ("int", "return self.products.count()"),
    "exists": ("bool", "return self.products.exists()"),
    "__iter__": ("list['Product']", "return list(self.products.order_by('id'))"),
    "values_list": ("list[str]", "return list(self.products.order_by('id').values_list('title', flat=True))"),
    "@shared": ("float", "return self.lon"),
    "@expression": ("int", "return self.product_count"),
    **{name: ("int", f"return self.products.filter(title__{name}='x').count()")
       for name in ("exact", "iexact", "contains", "icontains", "startswith", "istartswith", "endswith", "iendswith")},
    **{name: ("int", f"return self.products.filter(price_cents__{name}=1).count()") for name in ("gt", "gte", "lt", "lte")},
    "in": ("int", "return self.products.filter(price_cents__in=[1, 2]).count()"),
    "isnull": ("int", "return self.products.filter(note__isnull=True).count()"),
    "range": ("int", "return self.products.filter(price_cents__range=(1, 2)).count()"),
    "&": ("int", "return self.products.filter(Q(title='x') & Q(price_cents=1)).count()"),
    "|": ("int", "return self.products.filter(Q(title='x') | Q(price_cents=1)).count()"),
    "~": ("int", "return self.products.filter(~Q(title='x')).count()"),
    "reverse_relation": ("int", "return self.products.count()"),
    "many_to_many": ("int", "return self.categories.count()"),
    "across": ("int", "return Shop.shared.filter(products__title='x').distinct().count()"),
}
# the relations that start from another model
OTHER = {"forward": (Product, "str", "return self.shop.name"),
         "one_to_one": (Profile, "str", "return self.token.code"),
         "reverse_one_to_one": (Token, "str", "return self.profile.bio")}


def test_every_translated_entry_of_the_interface_is_accepted():
    entries = [e for e in interface.entries() if e.translated]
    for entry in entries:
        key = "reverse_relation" if (entry.kind, entry.name) == ("relation", "reverse") else entry.name
        model, returns, body = OTHER[key] if key in OTHER else (Shop, *SWEEP[key])
        source = f"def f(self) -> {returns}:\n    {body}\n"
        tree(define(source, Q=Q, Shop=Shop, Product=Product), model)   # raises if refused
    assert {e.name for e in entries} <= set(SWEEP) | set(OTHER) | {"reverse"}
    # and what is not translated says so
    assert {e.name for e in interface.entries() if not e.translated} == \
        {"create", "update", "delete", "save", "refresh_from_db", "dwithin", "distance_lte", "Distance"}


def test_the_iteration_entry_promises_list_only():
    assert interface.QUERYSET_EVALUATING["__iter__"].python == "list(qs)"


# --- the recheck of the final wave: the second round --------------------------------------------

DISTINCT_VALUES = ("values_list('price_cents') of a distinct() queryset is not translated: Django removes duplicate "
                   "values there, the stores give one value per row")


@pytest.mark.parametrize("source", [
    # N1: distinct() reaches values_list through a conditional and through a member's result
    "return list((self.products.distinct() if self.name else self.products.all()).order_by('id')"
    ".values_list('price_cents', flat=True))",
    "return list(self.distinct_products.order_by('id').values_list('price_cents', flat=True))",
])
def test_distinct_reaches_values_list_through_a_conditional_and_a_member(source):
    Shop.distinct_products = property(shared(define(
        "def distinct_products(self) -> QuerySet['Product']:\n    return self.products.distinct()\n",
        name="distinct_products", QuerySet=QuerySet)))
    try:
        assert refused(f"def f(self) -> list[int]:\n    {source}\n") == DISTINCT_VALUES
    finally:
        del Shop.distinct_products


def test_every_fact_of_a_queryset_has_a_join_rule():
    # the recheck 2, M1: the facts live in `Facts`, which refuses a name without a join rule by
    # every spelling, and no other working key may sit on a node (checked on every translation)
    from django_orm_bridge.translate import FACTS, Facts, _strip

    assert set(FACTS) == {"repeats", "distinct", "any_distinct", "back", "ordered", "sliced", "manager"}
    for write in (lambda f: f.__setitem__("grouped", 1), lambda f: f.update(grouped=1),
                  lambda f: f.update({"grouped": 1}), lambda f: f.setdefault("grouped", 1),
                  lambda f: f.__ior__({"grouped": 1}), lambda f: Facts(grouped=1)):
        with pytest.raises(KeyError, match="grouped is not a fact"):
            write(Facts())
    with pytest.raises(AssertionError, match="_grouped"):
        _strip({"op": "queryset", "_grouped": True})


@pytest.mark.parametrize("source, message", [
    # N2: a sequence of rows needs an order, as a slice does
    ("return list(self.products.all())", "list(...) of a queryset without an order: add order_by(...) before it"),
    ("return list(self.products.values_list('price_cents', flat=True))",
     "values_list(...) of a queryset without an order: add order_by(...) before it"),
])
def test_a_sequence_of_rows_needs_an_order(source, message):
    returns = "list['Product']" if "values_list" not in source else "list[int]"
    assert refused(f"def f(self) -> {returns}:\n    {source}\n", Product=Product) == message


@pytest.mark.parametrize("source", ["return list(self.products)", "return list(Product.objects)",
                                    "return list(self.products[0:2])"])
def test_list_of_a_manager_is_refused(source):
    # N3: Django raises (a manager is not iterable)
    what = "self.products" if "self" in source else "Product.objects"
    assert refused(f"def f(self) -> list['Product']:\n    {source}\n", Product=Product) == \
        f"{what} is a manager: use {what}.all()"


PLAIN_HINT = "use {model}.shared.filter(...), or declare the manager in ORM_BRIDGE['PLAIN_MANAGERS'] if it returns every row"


def test_a_manager_that_overrides_a_queryset_method_is_refused(settings):
    # N4 and the recheck 2's P1: a default manager is plain only when that is positively known
    from django.apps import apps

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    watcher = apps.get_model("checked", "Watcher")
    for name, model, manager, why in [
            ("sneaky", "Sneaky", "tests.example.checked.models.AllFilters", "AllFilters.all"),
            ("custom_qs", "CustomQs", "django.db.models.manager.FilteringManager", "FilteringQuerySet.filter"),
            # Django's own CurrentSiteManager filters by SITE_ID: not on the allowlist
            ("onsite", "OnSite", "django.contrib.sites.managers.CurrentSiteManager",
             "CurrentSiteManager.__init__")]:
        assert refused(f"def f(self) -> int:\n    return self.{name}.all().count()\n", watcher) == (
            f"self.{name} reads checked.{model} through its default manager {manager}, a custom manager whose rows "
            f"Rust does not know ({why}): " + PLAIN_HINT.format(model=model))
    # a project manager with methods of its own only is plain
    assert database(tree(define("def f(self) -> int:\n    return self.quiets.count()\n"), watcher)) == "async"


def test_what_makes_a_manager_plain():
    from django.db import models
    from django.db.models.manager import BaseManager

    from django_orm_bridge.translate import plain_reason

    def manager(name, **body):
        return type(name, (models.Manager,), {"__module__": "project.managers", **body})()

    def queryset_manager(name, **body):
        return type(name, (models.QuerySet,), {"__module__": "project.managers", **body}).as_manager()

    assert plain_reason(models.Manager()) is None
    assert plain_reason(manager("Extras", use_in_migrations=True, named=lambda self, n: self.filter(n=n))) is None
    assert plain_reason(queryset_manager("ExtraQs", recent=lambda self: self.order_by("-id"))) is None
    for found, expected in [
            (manager("A", get_queryset=lambda self: None), "A.get_queryset"),
            (manager("B", count=lambda self: 0), "B.count"),
            (manager("C", __init__=lambda self: None), "C.__init__"),
            (manager("D", __new__=lambda cls, *a, **k: object.__new__(cls)), "D.__new__"),
            (manager("E", __getattr__=lambda self, n: None), "E.__getattr__"),
            (manager("F", _clone=lambda self: None), "F._clone"),
            (manager("G", _insert=lambda self, *a, **k: None), "G._insert"),
            (queryset_manager("H", _iterable_class=object), "H._iterable_class"),
            (queryset_manager("I", __init__=lambda self, *a, **k: None), "I.__init__"),
            (queryset_manager("J", _fetch_all=lambda self: None), "J._fetch_all")]:
        assert plain_reason(found) == expected, found
    # a class of Django not on the allowlist is not plain
    from django.contrib.sites.managers import CurrentSiteManager
    assert plain_reason(CurrentSiteManager()) == "CurrentSiteManager.__init__"
    # BaseManager has no QuerySet method, so `BaseManager.from_queryset` generates a proxy for each:
    # names of the interface, refused (the fourth round; `Manager.from_queryset` is the usual spelling)
    assert plain_reason(type("K", (BaseManager.from_queryset(models.QuerySet),), {})()) == \
        "BaseManagerFromQuerySet._insert"


def test_plain_managers_the_project_declares(settings):
    from django.apps import apps

    from django_orm_bridge.export import ExportError, describe

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    settings.ORM_BRIDGE = {"PLAIN_MANAGERS": ["tests.example.checked.models.AllFilters"]}
    assert database(tree(define("def f(self) -> int:\n    return self.sneaky.count()\n"),
                         apps.get_model("checked", "Watcher"))) == "async"
    for entry, message in [("no.such.Manager", "which does not import"),
                           ("tests.example.checked.models.Watcher", "which is not a manager class")]:
        settings.ORM_BRIDGE = {"PLAIN_MANAGERS": [entry]}
        with pytest.raises(ExportError, match=re.escape(f"ORM_BRIDGE['PLAIN_MANAGERS'] names '{entry}', {message}")):
            describe()


@pytest.mark.parametrize("model, source, message", [
    # N5: a row as a value only for a relation to its own model, as Django
    ("Shop", "return Product.shared.filter(title=self).count()",
     "title=self: self is a shop.Shop, and title is not a relation to it"),
    ("Shop", "return Product.shared.filter(pk=self).count()",
     "pk=self: self is a shop.Shop, and pk is not a relation to it"),
    ("Shop", "return Product.shared.filter(shop__pk=self).count()",
     "shop__pk=self: self is a shop.Shop, and shop__pk is not a relation to it"),
    ("Category", "return Product.shared.filter(shop=self).count()",
     "shop=self: self is a shop.Category, and shop is a relation to shop.Shop"),
])
def test_self_as_a_value_where_django_takes_it(model, source, message):
    assert refused(f"def f(self) -> int:\n    {source}\n", {"Shop": Shop, "Category": Category}[model],
                   Product=Product) == message


def test_a_relation_to_a_user_model_reads_through_usermanager():
    # Django's UserManager is on the allowlist: a many-to-many to the user model is accepted (and
    # in the proof: shapes.Club.fan_count)
    from tests.example.shapes.models import Account

    assert type(Account._default_manager).__name__ == "UserManager"
    assert database(tree_of(Club, "fan_count")) == "async"


def test_django_generates_no_interface_name_for_manager_from_queryset():
    # The claim the plain rule rests on (the fourth round), read in Django's source on 6.1 and 5.2:
    # `BaseManager._get_queryset_methods` skips every name the manager class has already
    # (`hasattr(cls, name)`), so `Manager.from_queryset` and `as_manager` put no name of Django's
    # Manager or QuerySet in the class they make, only `_queryset_class`, even for a QuerySet that
    # overrides Django's methods. A Django that changes this fails here.
    from django.db import models

    from django_orm_bridge.translate import _taken

    class Extras(models.QuerySet):
        def recent(self):
            return self.order_by("-id")

        def filter(self, *args, **kwargs):
            return super().filter(*args, **kwargs)

        def _clone(self):
            return super()._clone()

    for made in [models.Manager.from_queryset(Extras), type(Extras.as_manager())]:
        assert vars(made)["_queryset_class"] is Extras
        assert "recent" in vars(made)
        assert not set(vars(made)) & _taken(), made


def test_a_class_may_define_only_queryset_class_of_the_interface():
    # R1 of recheck 3: no exemption for a name that looks generated; `_queryset_class` alone is
    # allowed, and the QuerySet class it names is judged by the same rule
    import functools

    from django.db import models

    from django_orm_bridge.translate import plain_reason

    class Extras(models.QuerySet):
        def recent(self):
            return self.order_by("-id")

    generated = models.Manager.from_queryset(Extras)
    assert plain_reason(generated()) is None                       # only extra methods: plain
    assert plain_reason(Extras.as_manager()) is None
    # a hand-written `all` on the manager class
    hand_all = type("HandAll", (generated,), {"__module__": "project.managers",
                                              "all": lambda self: self.get_queryset().filter(id=1)})
    assert plain_reason(hand_all()) == "HandAll.all"
    # a class that sets `_queryset_class` itself and defines an interface name the QuerySet lacks
    lacking = type("Lacking", (models.Manager,), {"__module__": "project.managers", "_queryset_class": Extras,
                                                  "get_queryset": lambda self: super(type(self), self).get_queryset()})
    assert plain_reason(lacking()) == "Lacking.get_queryset"
    # a value with a forged `__wrapped__`
    def fake(self):
        return None
    fake.__wrapped__ = Extras.recent
    wrapped = type("Wrapped", (models.Manager,), {"__module__": "project.managers", "_queryset_class": Extras,
                                                  "filter": fake})
    assert plain_reason(wrapped()) == "Wrapped.filter"

    # `functools.wraps` of the QuerySet's own method, however it is decorated (Python 1, Rust 2)
    class WrapsM(models.Manager):
        _queryset_class = models.QuerySet

        @functools.wraps(models.QuerySet.filter)
        def filter(self, *args, **kwargs):
            return self.get_queryset().filter(*args, **kwargs).filter(visible=True)

    assert plain_reason(WrapsM()) == "WrapsM.filter"
    # the same set on a generated class afterwards
    later = models.Manager.from_queryset(Extras)
    later.filter = functools.wraps(Extras.filter)(lambda self, *a, **k: self.get_queryset().filter(*a, **k))
    assert plain_reason(later()) == "ManagerFromExtras.filter"
    # the QuerySet class a manager names is judged
    late = type("LateM", (models.Manager,), {"__module__": "project.managers"})
    late._queryset_class = type("FilterQS", (models.QuerySet,), {"__module__": "project.managers",
                                                                 "filter": lambda self, *a, **k: self})
    assert plain_reason(late()) == "FilterQS.filter"


def test_a_manager_built_from_basemanager_is_refused(settings):
    # the fourth round's ruling: `BaseManager.from_queryset(QS)` carries a generated proxy for every
    # QuerySet method, all names of the interface: refused (safe), with the way out
    from django.apps import apps

    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    watcher = apps.get_model("checked", "Watcher")
    assert refused("def f(self) -> int:\n    return self.based.count()\n", watcher) == (
        "self.based reads checked.Based through its default manager "
        "django.db.models.manager.BaseManagerFromQuerySet, a custom manager whose rows Rust does not know "
        "(BaseManagerFromQuerySet._insert): " + PLAIN_HINT.format(model="Based"))
    assert refused("def f(self) -> int:\n    return self.wraps.filter(id__gt=0).count()\n", watcher) == (
        "self.wraps reads checked.Wraps through its default manager tests.example.checked.models.WrapsM, "
        "a custom manager whose rows Rust does not know (WrapsM.filter): " + PLAIN_HINT.format(model="Wraps"))


def test_the_manager_instance_is_judged_too():
    # R2 of recheck 3: `vars(manager)` may hold only what Django itself sets on a manager
    import types

    from django.db import models

    from django_orm_bridge.translate import plain_reason

    def shadowed(name):
        objects = models.Manager()
        setattr(objects, name, types.MethodType(lambda self, *a, **k: models.Manager.get_queryset(self).none(),
                                                objects))
        return objects

    for name in ["get_queryset", "all", "filter"]:
        assert plain_reason(shadowed(name)) == f"Manager().{name}"
    # the instance names a plain QuerySet while its class keeps a filtering one
    filtering = type("FilterQS", (models.QuerySet,), {"__module__": "project.managers",
                                                      "filter": lambda self, *a, **k: self})
    inst = models.Manager.from_queryset(filtering)()
    inst._queryset_class = models.QuerySet
    assert plain_reason(inst) == "ManagerFromFilterQS()._queryset_class"
    # what Django sets itself: attached and auto-created managers, db_manager(), as_manager()
    assert plain_reason(Shop._default_manager) is None
    assert plain_reason(Shop._base_manager) is None
    assert set(vars(Shop._base_manager)) <= {"model", "name", "_db", "_hints", "creation_counter",
                                             "_constructor_args", "auto_created", "_built_with_as_manager"}


def test_a_manager_bound_to_a_database_is_not_plain(settings):
    # S1 of recheck 4: `db_manager()` binds a manager to a database (`_db`), or to router hints
    # (`_hints`, which Django passes to `router.db_for_read`); a store reads one database
    from django.apps import apps
    from django.db import models

    from django_orm_bridge.translate import plain_reason

    assert models.Manager()._db is None and plain_reason(models.Manager()) is None
    assert plain_reason(models.Manager().db_manager("other")) == 'Manager()._db = "other"'
    assert plain_reason(Product._default_manager.db_manager(hints={"instance": None})) == \
        "ManagerFromProductQuerySet()._hints = {'instance': None}"
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    watcher, elsewhere = apps.get_model("checked", "Watcher"), apps.get_model("checked", "Elsewhere")
    assert refused("def f(self) -> int:\n    return Elsewhere.objects.filter(watcher=self).count()\n", watcher,
                   Elsewhere=elsewhere) == (
        'Elsewhere.objects is a custom manager, whose rows Rust does not know (Manager()._db = "other"): '
        "use Elsewhere.shared, " + PLAIN_HINT.split(", ", 1)[1])
    assert refused("def f(self) -> int:\n    return self.elsewhere.count()\n", watcher) == (
        "self.elsewhere reads checked.Elsewhere through its default manager django.db.models.manager.Manager, "
        'a custom manager whose rows Rust does not know (Manager()._db = "other"): '
        + PLAIN_HINT.format(model="Elsewhere"))


@pytest.mark.parametrize("source", ["Product.shared.using('other')", "Product.objects.using('other')",
                                    "self.products.using('other')"])
def test_using_is_outside_the_shared_interface(source):
    assert refused(f"def f(self) -> int:\n    return {source}.count()\n", Shop, Product=Product) == \
        "QuerySet.using is not in the shared interface: the store decides the database"


def test_what_typing_adds_to_a_manager_is_plain():
    # R3 of recheck 3: typed managers, and `__repr__` / `__str__`
    import typing

    from django.db import models

    from django_orm_bridge.translate import plain_reason

    T = typing.TypeVar("T")

    class Typed(models.Manager, typing.Generic[T]):
        def named(self, name):
            return self.filter(name=name)

    class Stubbed(models.Manager["Product"]):   # the django-stubs spelling
        pass

    class OwnGetItem(models.Manager):
        def __class_getitem__(cls, item):
            return cls

    assert plain_reason(Typed()) is None
    assert plain_reason(Stubbed()) is None
    assert plain_reason(OwnGetItem()) is None
    for name in ["__repr__", "__str__"]:
        assert plain_reason(type("Shown", (models.Manager,), {name: lambda self: "m"})()) is None
    for name in ["__eq__", "__hash__", "__init_subclass__"]:
        found = type("Odd", (models.Manager,), {name: classmethod(lambda cls, **k: None)
                                                if name == "__init_subclass__" else lambda self, *a: 0})
        assert plain_reason(found()) == f"Odd.{name}"



def test_the_example_reads_products_through_a_genuine_as_manager():
    from django_orm_bridge.translate import plain_reason

    assert type(Product._default_manager).__name__ == "ManagerFromProductQuerySet"
    assert plain_reason(Product._default_manager) is None
    assert database(tree_of(Shop, "product_total")) == "async"   # in the proof
