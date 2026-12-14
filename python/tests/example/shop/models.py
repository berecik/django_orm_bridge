from django.conf import settings
from django.contrib.contenttypes.fields import GenericForeignKey
from django.contrib.contenttypes.models import ContentType
from django.contrib.gis.db import models as gis
from django.db import models
from django.db.models import Count

from django_orm_bridge import expression, shared


class Category(models.Model):
    slug = models.CharField(primary_key=True, max_length=32)
    parent = models.ForeignKey("self", null=True, on_delete=models.SET_NULL, related_name="children")


class Shop(models.Model):
    name = models.CharField(max_length=64, default='The "Corner" \\ Café')
    type = models.CharField(max_length=16, null=True)
    location = gis.PointField(srid=4326)
    opened = models.DateTimeField(auto_now_add=True)
    changed = models.DateTimeField(auto_now=True)
    meta = models.JSONField(default=dict)
    last_ip = models.GenericIPAddressField(null=True)
    logo = models.ImageField(upload_to="logos/", null=True)
    logo_url = models.URLField(null=True, db_column="logoUrl")
    categories = models.ManyToManyField(Category, related_name="shops")
    owner = models.OneToOneField(settings.AUTH_USER_MODEL, null=True, on_delete=models.PROTECT)

    @property
    @shared
    def lon(self) -> float:
        return self.location.x

    @property
    @shared
    def lat(self) -> float:
        return self.location.y

    @expression(Count("products"))
    def product_count(self) -> int: ...


class Product(models.Model):
    shop = models.ForeignKey(Shop, on_delete=models.CASCADE, related_name="products")
    title = models.CharField(max_length=64)
    price_cents = models.IntegerField(default=0)
    note = models.TextField(null=True)

    @property
    @shared
    def label(self) -> str:
        return f"{self.title} ({self.price_cents / 100})"


class Tagged(models.Model):
    content_type = models.ForeignKey(ContentType, on_delete=models.CASCADE)
    object_id = models.PositiveIntegerField()
    target = GenericForeignKey()
