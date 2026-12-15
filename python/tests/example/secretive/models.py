"""Secret fields declared where the column does not live: an abstract base with two children. The
app is installed only by tests/test_secret_fields.py, and has no tables."""

from django.db import models


class Keyed(models.Model):
    """The base declares the secret; each child has the column in its own table."""
    key_hash = models.CharField(max_length=64)

    ORM_BRIDGE_SECRET_FIELDS = ["key_hash"]

    class Meta:
        abstract = True


class DeviceKey(Keyed):
    device = models.CharField(max_length=32)


class ApiKey(Keyed):
    scope = models.CharField(max_length=32)
