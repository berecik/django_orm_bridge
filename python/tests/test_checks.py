"""The system checks: each id raised by a fixture model that deserves it (tests/example/checked) and
by none of the example apps; no database touched."""

import re
import time

import pytest
from django.apps import apps
from django.core import checks
from django.core.management import call_command
from django.db import connection
from django.test.utils import CaptureQueriesContext

from django_orm_bridge.checks import check_model, database_use
from tests.helpers import member

IDS = ("orm_bridge.E001", "orm_bridge.E002", "orm_bridge.E003", "orm_bridge.W001")


@pytest.fixture
def checked(settings):
    settings.INSTALLED_APPS = [*settings.INSTALLED_APPS, "tests.example.checked"]
    return {m.__name__: m for m in apps.get_app_config("checked").get_models()}


def ids(messages):
    return sorted(m.id for m in messages)


def test_the_example_apps_raise_none():
    found = [m for m in checks.run_checks(tags=["orm_bridge"]) if m.id in IDS]
    assert found == []
    call_command("check", "--tag", "orm_bridge", "--fail-level", "WARNING")   # SystemCheckError on a warning


def test_the_checks_are_registered_under_their_tag():
    assert "orm_bridge" in checks.registry.registry.tags_available()


def test_e001_a_member_the_translator_refuses(checked):
    found = check_model(checked["Untranslatable"])
    assert ids(found) == ["orm_bridge.E001"]
    assert re.fullmatch(r"checked\.Untranslatable\.looped cannot be translated: .*checked/models\.py:\d+: "
                        r"unsupported construct: For", found[0].msg), found[0].msg
    assert found[0].obj is checked["Untranslatable"]


def test_e002_a_member_reaching_a_model_that_is_not_shared(checked):
    # from the translator's tree (0.4): the relation it follows, not a refusal of relations (E001)
    found = check_model(checked["Reaching"])
    assert ids(found) == ["orm_bridge.E002"]
    e002 = next(m for m in found if m.id == "orm_bridge.E002")
    assert re.fullmatch(r"checked\.Reaching\.plain_name reaches checked\.Plain, which is not a SharedModel "
                        r"\(.*checked/models\.py:\d+: self\.plain\)", e002.msg), e002.msg


def test_w001_a_member_using_the_database_on_a_model_that_is_not_shared(checked):
    found = check_model(checked["UsesDatabase"])
    assert ids(found) == ["orm_bridge.W001"]   # once: the native member is not checked
    assert re.fullmatch(r"checked\.UsesDatabase\.siblings uses the database \(.*checked/models\.py:\d+: "
                        r"UsesDatabase\.objects\) but checked\.UsesDatabase is not a SharedModel", found[0].msg)
    assert isinstance(found[0], checks.Warning)


def test_manage_py_check_reports_them(checked):
    found = ids(m for m in checks.run_checks(tags=["orm_bridge"]) if m.id in IDS)
    assert found == ["orm_bridge.E001", "orm_bridge.E002", "orm_bridge.E002", "orm_bridge.E003", "orm_bridge.W001",
                     "orm_bridge.W001"]
    assert ids(checks.run_checks(app_configs=[apps.get_app_config("checked")], tags=["orm_bridge"])) == found


def test_e002_through_a_filter_and_w001_through_a_member(checked):
    # a lookup across a relation reaches the model too; an @expression member read is a use
    found = check_model(checked["Filtering"])
    assert ids(found) == ["orm_bridge.E002"]
    assert re.fullmatch(r"checked\.Filtering\.named reaches checked\.Plain, which is not a SharedModel "
                        r"\(.*checked/models\.py:\d+: plain__name\)", found[0].msg), found[0].msg
    found = check_model(checked["Counting"])
    assert ids(found) == ["orm_bridge.W001"]
    assert re.fullmatch(r"checked\.Counting\.many uses the database \(.*checked/models\.py:\d+: self\.total\) "
                        r"but checked\.Counting is not a SharedModel", found[0].msg), found[0].msg


def test_database_use_reads_the_source(checked):
    from tests.example.shop.models import Product, Shop

    assert database_use(member(Product, "tier"), Product) == []
    uses = database_use(member(checked["Reaching"], "plain_name"), checked["Reaching"])
    assert [(u.what, u.model) for u in uses] == [("self.plain", checked["Plain"])]
    # a native member's source is read too, when asked (the checks do not ask)
    uses = database_use(member(Shop, "score"), Shop)
    assert [(u.what, u.model) for u in uses] == [("self.products", Product)]


def test_the_checks_do_not_touch_the_database_and_are_fast(checked):
    with CaptureQueriesContext(connection) as queries:
        started = time.perf_counter()
        checks.run_checks(tags=["orm_bridge"])
        took = time.perf_counter() - started
    assert len(queries) == 0
    assert took < 1.0, took
