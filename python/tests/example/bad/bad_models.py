"""A model whose shared members the translator must refuse; its app is not installed by default."""

from django.db import models

from django_orm_bridge import shared
from tests.example.shop.models import Shop


class BadProduct(models.Model):
    shop = models.ForeignKey(Shop, on_delete=models.CASCADE, related_name="+")
    title = models.CharField(max_length=64)
    note = models.TextField(null=True)
    manual = models.FileField(upload_to="manuals/")
    released = models.DateTimeField(null=True)

    class Meta:
        app_label = "bad"

    # first: the export stops at the first refusal, and its test expects this one
    @property
    @shared
    def bad_none(self) -> str:
        return self.note.upper()

    @property
    @shared
    def bad_loop(self) -> int:
        for _ in self.title:
            return 1
        return 0

    @property
    @shared
    def bad_call(self) -> int:
        return len(self.title)

    @property
    @shared
    def bad_relation(self) -> str:
        return self.shop.name

    @property
    @shared
    def bad_attr(self) -> str:
        return self.nope

    @property
    @shared
    def bad_return(self) -> str:
        return self.note
