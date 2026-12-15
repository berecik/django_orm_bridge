"""Models that deserve each system check of django_orm_bridge; the app is installed only by the
tests of the checks (tests/test_checks.py), and has no tables."""

from django.db import models

from django_orm_bridge import shared
from django_orm_bridge.models import SharedModel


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
    """orm_bridge.E002 (and E001, as the translator of 0.3 follows no relation): a member that
    reaches a model that is not a SharedModel."""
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
