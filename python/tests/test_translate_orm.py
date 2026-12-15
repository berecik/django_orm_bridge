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


def define(source, **names):
    """The function `f` of `source`, with a source `inspect` can read (as the translator does)."""
    filename = f"<test_translate_orm {next(_defined)}>"
    linecache.cache[filename] = (len(source), None, source.splitlines(True), filename)
    exec(compile(source, filename, "exec"), names)   # noqa: S102 - the test's own source
    return names["f"]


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
        "    if n > 10i64 { let m = n * 2i64; m } else { n }\n}")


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
    assert refused("def f(self) -> int:\n    return Club.objects.count()\n", Club=Club) == \
        "Club.objects is a custom manager, whose rows Rust does not know: use Club.shared"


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
