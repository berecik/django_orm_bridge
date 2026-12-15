"""Models with the unusual shapes a real project has: multi-table inheritance, a user-like model,
keys that are not integers, relations to itself, through a model and to a proxy, constant defaults
that are not JSON, geography and polygons, odd column and field names. The module postpones its
annotations (`from __future__ import annotations`), so every member's return type is a string.

`Place` is written exactly as the real model the generator was built for."""

from __future__ import annotations

import datetime
import decimal
import uuid

from django.contrib.auth.models import AbstractUser, Group, Permission
from django.contrib.gis.db.models import PointField, PolygonField
from django.contrib.gis.geos import Point
from django.db import models
from django.db.models import Count
from django.db.models.functions import Lower

from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel


class Base(models.Model):
    """A concrete parent: its child keeps its own columns in a table of its own."""
    name = models.CharField(max_length=32, default="base")

    @property
    @shared
    def shout(self) -> str:
        return self.name.upper()


class Child(Base):
    extra = models.CharField(max_length=32, default="extra")

    @property
    @shared
    def whisper(self) -> str:
        return self.extra.lower()

    # the inherited member reads the parent's row, which the child's entity does not hold
    @property
    @shared(rust="native")
    def shout(self) -> str:
        return self.name.upper()


class Account(AbstractUser, SharedModel):
    """The field mix of a custom user model; not AUTH_USER_MODEL (there is one per project). A
    SharedModel: its default manager is Django's UserManager, which a member reads through."""
    email = models.EmailField("email address", unique=True)
    groups = models.ManyToManyField(Group, blank=True, related_name="accounts")
    user_permissions = models.ManyToManyField(Permission, blank=True, related_name="accounts")

    USERNAME_FIELD = "email"
    REQUIRED_FIELDS = []

    @property
    @shared
    def handle(self) -> str | None:
        return self.email.lower() if self.email else None


class AccountProxy(Account):
    class Meta:
        proxy = True


class Token(SharedModel):
    id = models.UUIDField(primary_key=True, default=uuid.uuid4)
    code = models.CharField(max_length=8, unique=True)
    order = models.IntegerField(db_column="Order By", default=0)
    match = models.CharField(max_length=8, default="a")
    owner = models.ForeignKey(AccountProxy, null=True, on_delete=models.SET_NULL, related_name="tokens")

    @property
    @shared
    def label(self) -> str:
        return f"{self.match}-{self.order}"


class Profile(SharedModel):
    """A one-to-one primary key."""
    token = models.OneToOneField(Token, primary_key=True, on_delete=models.CASCADE)
    bio = models.TextField(default="")


class Person(models.Model):
    name = models.CharField(max_length=32)
    friends = models.ManyToManyField("self")
    clubs = models.ManyToManyField("Club", through="Membership", through_fields=("person", "club"))


class Named(models.Manager):
    """A default manager that leaves rows out: what `@expression` reads must not depend on it."""

    def get_queryset(self):
        return super().get_queryset().exclude(name="")


class Club(SharedModel):
    name = models.CharField(max_length=32)
    fans = models.ManyToManyField(Account, blank=True, related_name="fan_clubs")

    objects = Named()

    @property
    @shared
    def fan_count(self) -> int:
        """A relation to a user model, read through its UserManager."""
        return self.fans.count()

    @expression(Count("membership"))
    def member_count(self) -> int: ...


class Membership(models.Model):
    """An explicit through model with columns of its own."""
    person = models.ForeignKey(Person, on_delete=models.CASCADE)
    club = models.ForeignKey(Club, on_delete=models.CASCADE)
    invited_by = models.ForeignKey(Person, null=True, on_delete=models.SET_NULL, related_name="+")
    role = models.CharField(max_length=16, default="member")
    since = models.DateField(default=datetime.date(2000, 1, 1))


class Defaults(models.Model):
    """Constant defaults that JSON has no value for."""
    price = models.DecimalField(max_digits=8, decimal_places=2, default=decimal.Decimal("0.00"))
    day = models.DateField(default=datetime.date(2000, 1, 2))
    moment = models.DateTimeField(default=datetime.datetime(2000, 1, 3, 4, 5, 6, tzinfo=datetime.UTC))
    ref = models.UUIDField(default=uuid.UUID("12345678-1234-5678-1234-567812345678"))
    spot = PointField(default=Point(1.5, -2.25, srid=4326))


class Place(SharedModel):
    title = models.CharField(max_length=1024)
    location = PointField(geography=True, default=Point(0.0, 0.0))
    type = models.CharField(max_length=128, null=True, blank=True, db_index=True)
    image_file = models.ImageField(upload_to="places/images/", null=True, blank=True)
    created_date = models.DateTimeField(auto_now_add=True, null=True)

    @property
    @shared
    def longitude(self) -> float:
        """Get the longitude."""
        return self.location.x

    @property
    @shared
    def latitude(self) -> float:
        return self.location.y


class Area(models.Model):
    shape = PolygonField()
    place = models.ForeignKey(Place, null=True, on_delete=models.SET_NULL, related_name="+")


class Mod(models.Model):
    """A model whose module would be `mod`, the name of a module's own file. Its `Meta.ordering` is
    an expression, which is not carried to Rust."""
    name = models.CharField(max_length=32, default="")

    class Meta:
        ordering = [Lower("name")]


class Reading(models.Model):
    """Floats in a column: their JSON form must carry every double exactly."""
    value = models.FloatField()
    maybe = models.FloatField(null=True)

    class Meta:
        # a nullable key first: NULLs last ascending, as PostgreSQL orders them
        ordering = ["maybe", "-value"]
