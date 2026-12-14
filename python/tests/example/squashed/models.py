"""A test-only app that ships a squashed migration (`tests/test_export.py`, `tests/test_generate.py`)."""

from django.db import models


class Thing(models.Model):
    name = models.CharField(max_length=32)
    note = models.CharField(max_length=32, default="")
