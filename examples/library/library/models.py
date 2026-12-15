from django.db import models
from django.db.models import Count

from django_orm_bridge import expression, shared
from django_orm_bridge.models import SharedModel


class Author(SharedModel):
    name = models.CharField(max_length=100)
    born = models.DateField(null=True)

    @expression(Count("books"))
    def book_count(self) -> int: ...

    @property
    @shared
    def latest_title(self) -> str | None:
        book = self.books.filter(published__isnull=False).order_by("-published").first()
        if book is None:
            return None
        return book.display_title


class Tag(models.Model):
    name = models.SlugField(unique=True)


class Book(SharedModel):
    author = models.ForeignKey(Author, on_delete=models.CASCADE, related_name="books")
    title = models.CharField(max_length=200)
    subtitle = models.CharField(max_length=200, null=True)
    price = models.DecimalField(max_digits=8, decimal_places=2)
    published = models.DateTimeField(null=True)
    tags = models.ManyToManyField(Tag, related_name="books")

    @property
    @shared
    def display_title(self) -> str:
        if self.subtitle:
            return f"{self.title}: {self.subtitle}"
        return self.title
