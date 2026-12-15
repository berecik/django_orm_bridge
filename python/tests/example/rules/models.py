"""Models that exist to exercise `on_delete`: the generated `delete_cascade` must do what Django's
collector does on each of these shapes (`tests/test_delete_rules.py`, `tests/e2e/deletes.rs`)."""

from django.db import models


class Node(models.Model):
    """A self-referential CASCADE: two nodes can point to each other, a cycle."""
    name = models.CharField(max_length=32)
    parent = models.ForeignKey("self", null=True, on_delete=models.CASCADE, related_name="children")


# RESTRICT, Django's documented shape: deleting an artist deletes its songs through `Song.artist`,
# so `Song.album` does not restrict that delete; deleting an album alone is refused.
class Artist(models.Model):
    name = models.CharField(max_length=32)


class Album(models.Model):
    artist = models.ForeignKey(Artist, on_delete=models.CASCADE)


class Song(models.Model):
    artist = models.ForeignKey(Artist, on_delete=models.CASCADE)
    album = models.ForeignKey(Album, on_delete=models.RESTRICT)


class Keeper(models.Model):
    slug = models.CharField(primary_key=True, max_length=32)


class Pet(models.Model):
    """SET_DEFAULT with a constant default: a pet whose keeper is deleted goes to "nobody"."""
    keeper = models.ForeignKey(Keeper, default="nobody", on_delete=models.SET_DEFAULT)


class Person(models.Model):
    name = models.CharField(max_length=32)


class Passport(models.Model):
    """A one-to-one CASCADE."""
    person = models.OneToOneField(Person, on_delete=models.CASCADE)


# A three-level cascade: country -> region -> city.
class Country(models.Model):
    name = models.CharField(max_length=32)


class Region(models.Model):
    country = models.ForeignKey(Country, on_delete=models.CASCADE)


class City(models.Model):
    region = models.ForeignKey(Region, on_delete=models.CASCADE)


class Holder(models.Model):
    name = models.CharField(max_length=32)


class X(models.Model):
    """Two relations to one parent: `a` CASCADE, then `b` PROTECT. Django refuses to delete a holder
    that an X protects even when the same delete would remove that X through `a`."""
    a = models.ForeignKey(Holder, on_delete=models.CASCADE, related_name="as_a")
    b = models.ForeignKey(Holder, on_delete=models.PROTECT, related_name="as_b")


class Limited(models.Model):
    """A check constraint the smoke test's invented values break (its `level` sample would be 1):
    the example settings give the field a sample (`ORM_BRIDGE['SAMPLES']`)."""
    level = models.IntegerField()
    note = models.CharField(max_length=16, default="")

    class Meta:
        constraints = [models.CheckConstraint(condition=models.Q(level__gte=10), name="level_at_least_10")]
