"""A test-only app with a nested squash: B (`0001_squashed_0003_third`) replaces the squash A
(`0001_squashed_0002_more`, replacing 0001 and 0002) and 0003 (`tests/test_export.py`)."""

from django.db import models


class Item(models.Model):
    a = models.CharField(max_length=8, default="")
    b = models.CharField(max_length=8, default="")
