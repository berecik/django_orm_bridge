from django.conf import settings
from django.contrib.contenttypes.fields import GenericForeignKey
from django.contrib.contenttypes.models import ContentType
from django.contrib.gis.db import models as gis
from django.db import models
from django.db.models import Count, Max, Q, QuerySet

from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel


class Category(SharedModel):
    """Its members are the parity proof of the lookups across a relation (docs/queries.md)."""
    slug = models.CharField(primary_key=True, max_length=32)
    parent = models.ForeignKey("self", null=True, on_delete=models.SET_NULL, related_name="children")

    @property
    @shared
    def parent_slug(self) -> str | None:
        if self.parent is None:
            return None
        return self.parent.slug

    @property
    @shared
    def same_parent(self) -> QuerySet["Category"]:
        if self.parent_id is None:
            return Category.shared.none()
        return Category.shared.filter(parent_id=self.parent_id).exclude(slug=self.slug)

    @property
    @shared
    def one_call(self) -> QuerySet["Shop"]:
        return self.shops.filter(products__price_cents__gt=1000, products__title__startswith="T").distinct()

    @property
    @shared
    def two_calls(self) -> QuerySet["Shop"]:
        return self.shops.filter(products__price_cents__gt=1000).filter(products__title__startswith="T").distinct()

    @property
    @shared
    def excluded(self) -> QuerySet["Shop"]:
        return self.shops.exclude(products__price_cents__gt=1000, products__title__startswith="T")

    @property
    @shared
    def null_notes(self) -> QuerySet["Shop"]:
        return self.shops.filter(products__note__isnull=True).distinct()

    @property
    @shared
    def bare_shops(self) -> QuerySet["Shop"]:
        return Shop.shared.filter(products__isnull=True)

    @property
    @shared
    def stocked_shops(self) -> int:
        return Shop.shared.filter(products__isnull=False).distinct().count()

    @property
    @shared
    def typed_shops(self) -> QuerySet["Shop"]:
        return Shop.shared.filter(type__in=[None, "café"])

    @property
    @shared
    def shops_by_pk(self) -> int:
        return Shop.shared.filter(categories__pk=self.pk).distinct().count()

    @property
    @shared
    def untyped_shops(self) -> QuerySet["Shop"]:
        return Shop.shared.exclude(type__in=[None, "café"])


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

    @property
    @shared
    def leaf_categories(self) -> QuerySet["Category"]:
        """The spec's example in the form of these models (`Place.available_descriptions`)."""
        categories = self.categories.filter(children__isnull=True)
        if self.product_count:
            return categories.filter(parent__isnull=False)
        return categories

    @property
    @shared
    def cheap_products(self) -> QuerySet["Product"]:
        return self.products.filter(price_cents__lt=300).exclude(note__isnull=False).order_by("-price_cents", "id")[:3]

    @property
    @shared
    def product_total(self) -> int:
        return self.products.count()

    @property
    @shared
    def busy(self) -> bool:
        return self.product_total > 2

    @property
    @shared
    def leaf_count(self) -> int:
        return self.leaf_categories.count()

    @property
    @shared
    def has_notes(self) -> bool:
        return self.products.filter(Q(note__isnull=False) | Q(title__startswith="T")).exists()

    @property
    @shared
    def first_title(self) -> str | None:
        product = self.products.order_by("price_cents").first()
        if product is None:
            return None
        return product.title

    @property
    @shared
    def titles(self) -> list[str]:
        return list(self.products.order_by("id").values_list("title", flat=True))

    @property
    @shared
    def prices(self) -> list[int]:
        return list(self.products.order_by("-price_cents", "id").values_list("price_cents", flat=True))

    @property
    @shared
    def tea(self) -> "Product":
        return self.products.get(title__startswith="T")

    @property
    @shared
    def last_product(self) -> "Product | None":
        return self.products.last()

    @property
    @shared
    def product_list(self) -> list["Product"]:
        return list(self.products.order_by("id"))

    @property
    @shared
    def own_products(self) -> int:
        return Product.shared.filter(shop=self).count()

    @property
    @shared
    def own_products_in(self) -> int:
        return Product.shared.filter(shop__in=[self]).count()

    @property
    @shared
    def distinct_either(self) -> int:
        products = self.products.distinct() if self.type is None else self.products.all()
        return products.count()

    @property
    @shared
    def cheap_or_none(self) -> int:
        products = self.products.filter(price_cents__lt=300) if self.type is None else self.products.none()
        return products.count()

    @property
    @shared
    def ranked(self) -> QuerySet["Shop"]:
        return Shop.shared.exclude(pk=self.pk).order_by("-product_count", "id")[:2]

    @expression(Count("products"))
    def product_count(self) -> int: ...

    @expression(Count("products", filter=Q(products__price_cents__lt=500, products__title__startswith="it's")))
    def cheap_count(self) -> int: ...

    @expression(Max("products__price_cents"))
    def top_price(self) -> int | None: ...


class ProductQuerySet(models.QuerySet):
    """A QuerySet with a method of its own only: its manager (as_manager) is plain, so the members
    that read `self.products` go through it (the proof compares them with Django)."""

    def cheap(self):
        return self.filter(price_cents__lt=300)


class Product(SharedModel):
    shop = models.ForeignKey(Shop, on_delete=models.CASCADE, related_name="products")
    title = models.CharField(max_length=64)
    price_cents = models.IntegerField(default=0)
    note = models.TextField(null=True)

    objects = ProductQuerySet.as_manager()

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

    @property
    @shared
    def shop_type(self) -> str | None:
        return self.shop.type

    @property
    @shared
    def shop_lon(self) -> float:
        return self.shop.lon

    @property
    @shared
    def shop_size(self) -> int:
        return self.shop.product_count

    @property
    @shared
    def siblings(self) -> QuerySet["Product"]:
        return (Product.shared.filter(shop_id=self.shop_id).exclude(id=self.id)
                .filter(Q(price_cents__lt=100) | ~Q(note__isnull=True)).order_by("id"))


class Tagged(models.Model):
    content_type = models.ForeignKey(ContentType, on_delete=models.CASCADE)
    object_id = models.PositiveIntegerField()
    target = GenericForeignKey()
