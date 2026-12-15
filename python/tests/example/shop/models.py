from django.conf import settings
from django.contrib.contenttypes.fields import GenericForeignKey
from django.contrib.contenttypes.models import ContentType
from django.contrib.gis.db import models as gis
from django.db import models
from django.db.models import Count, Max, Q

from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel


class Category(SharedModel):
    slug = models.CharField(primary_key=True, max_length=32)
    parent = models.ForeignKey("self", null=True, on_delete=models.SET_NULL, related_name="children")


class Shop(SharedModel):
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

    @property
    @shared
    def picture(self) -> str | None:
        return self.logo.url if self.logo else self.logo_url

    @shared(rust="native")
    def score(self) -> float:
        prices = [product.price_cents for product in self.products.all()]
        total = 0
        for price in prices:
            total += price
        return total / len(prices) if prices else 0.0

    @expression(Count("products"))
    def product_count(self) -> int: ...

    @expression(Count("products", filter=Q(products__price_cents__lt=500, products__title__startswith="it's")))
    def cheap_count(self) -> int: ...

    @expression(Max("products__price_cents"))
    def top_price(self) -> int | None: ...


class Product(SharedModel):
    shop = models.ForeignKey(Shop, on_delete=models.CASCADE, related_name="products")
    title = models.CharField(max_length=64)
    price_cents = models.IntegerField(default=0)
    note = models.TextField(null=True)

    @property
    @shared
    def label(self) -> str:
        return f"{self.title} ({self.price_cents / 100})"

    @property
    @shared
    def tier(self) -> str:
        if self.price_cents >= 10000:
            return "premium"
        else:
            return "standard"


class Tagged(models.Model):
    content_type = models.ForeignKey(ContentType, on_delete=models.CASCADE)
    object_id = models.PositiveIntegerField()
    target = GenericForeignKey()
