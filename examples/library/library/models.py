from django.db import models
from django.db.models import Count

from django_orm_bridge import expression, shared


class Author(models.Model):
    name = models.CharField(max_length=100)
    born = models.DateField(null=True)

    @expression(Count("books"))
    def book_count(self) -> int: ...


class Tag(models.Model):
    name = models.SlugField(unique=True)


class Book(models.Model):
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
