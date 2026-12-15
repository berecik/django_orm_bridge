"""Models that deserve each system check of django_orm_bridge; the app is installed only by the
tests of the checks (tests/test_checks.py), and has no tables."""

import functools

from django.contrib.sites.managers import CurrentSiteManager
from django.db import models
from django.db.models.manager import BaseManager
from django.db.models import Count

from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel
from tests.example.shapes.models import Club


class Plain(models.Model):
    """Not a SharedModel."""
    name = models.CharField(max_length=32)


class Untranslatable(SharedModel):
    """orm_bridge.E001: a generated member the translator refuses."""
    title = models.CharField(max_length=32)

    @property
    @shared
    def looped(self) -> int:
        for _ in self.title:
            return 1
        return 0


class Reaching(SharedModel):
    """orm_bridge.E002: a member that reaches a model that is not a SharedModel."""
    plain = models.ForeignKey(Plain, on_delete=models.CASCADE)

    @property
    @shared
    def plain_name(self) -> str:
        return self.plain.name


class UsesDatabase(models.Model):
    """orm_bridge.W001: a member that uses the database, on a model that is not a SharedModel."""
    plain = models.ForeignKey(Plain, on_delete=models.CASCADE, related_name="users")

    @property
    @shared
    def siblings(self) -> int:
        return UsesDatabase.objects.filter(plain_id=self.plain_id).count()

    @shared(rust="native")
    def native(self) -> int:
        return self.plain.users.count()   # native: written in Rust by hand, not checked


class Filtering(SharedModel):
    """orm_bridge.E002: a lookup across a relation to a model that is not a SharedModel."""
    plain = models.ForeignKey(Plain, on_delete=models.CASCADE, related_name="+")

    @property
    @shared
    def named(self) -> int:
        return Filtering.shared.filter(plain__name="x").count()


class Counting(models.Model):
    """orm_bridge.W001: an @expression member read (one query) on a model that is not a SharedModel."""
    plain = models.ForeignKey(Plain, on_delete=models.CASCADE, related_name="counted")

    @expression(Count("plain__counted"))
    def total(self) -> int: ...

    @property
    @shared
    def many(self) -> bool:
        return self.total > 1


class Hiding(SharedModel):
    """orm_bridge.E003: an attribute named `shared` replaces the interface."""
    shared = models.CharField(max_length=8)


class Fan(SharedModel):
    """A many-to-many relation to shapes.Club, whose default manager leaves rows out (review I4)."""
    clubs = models.ManyToManyField(Club, related_name="+")


class Ordered(SharedModel):
    """A model with Meta.ordering: its querysets have an order, which a slice needs."""
    n = models.IntegerField()

    class Meta:
        ordering = ["n"]


class Watcher(SharedModel):
    """Relations to models whose default manager overrides a queryset method (the recheck, N4)."""


class AllFilters(models.Manager):
    def all(self):
        return super().all().filter(visible=True)


class Sneaky(SharedModel):
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="sneaky")
    visible = models.BooleanField(default=True)
    objects = AllFilters()


class FilteringQuerySet(models.QuerySet):
    def filter(self, *args, **kwargs):
        return super().filter(*args, **kwargs).filter(visible=True)


FilteringManager = models.Manager.from_queryset(FilteringQuerySet, "FilteringManager")


class CustomQs(SharedModel):
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="custom_qs")
    visible = models.BooleanField(default=True)
    objects = FilteringManager()


class Helpful(models.Manager):
    """Adds a method of its own, changes nothing the interface reads."""
    def named(self, name):
        return self.filter(name=name)


class Quiet(SharedModel):
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="quiets")
    name = models.CharField(max_length=8)
    objects = Helpful()


class OnSite(SharedModel):
    """Django's own CurrentSiteManager, which filters by SITE_ID (the recheck 2, P1)."""
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="onsite")
    site = models.IntegerField(default=1)
    objects = CurrentSiteManager("site")


class Based(SharedModel):
    """A manager built straight from `BaseManager.from_queryset`: Django generates a proxy for every
    QuerySet method, each a name of the interface; refused (the fourth round)."""
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="based")
    objects = BaseManager.from_queryset(models.QuerySet)()


class WrapsM(models.Manager):
    """An override dressed as the QuerySet's own method (the recheck 3, R1)."""
    _queryset_class = models.QuerySet

    @functools.wraps(models.QuerySet.filter)
    def filter(self, *args, **kwargs):
        return self.get_queryset().filter(*args, **kwargs).filter(visible=True)


class Wraps(SharedModel):
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="wraps")
    visible = models.BooleanField(default=True)
    objects = WrapsM()


class Elsewhere(SharedModel):
    """A manager bound to another database by `db_manager()` (the recheck 4, S1)."""
    watcher = models.ForeignKey(Watcher, on_delete=models.CASCADE, related_name="elsewhere")
    objects = models.Manager().db_manager("other")
