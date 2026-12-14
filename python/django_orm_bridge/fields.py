"""Facts about Django field classes shared by the export and the translator."""

from django.apps import apps
from django.db import models


def class_path(cls) -> str:
    """The dotted name of a field class: its public `models` name when it has one."""
    modules = [models]
    if apps.is_installed("django.contrib.gis"):
        from django.contrib.gis.db import models as gis_models

        modules.append(gis_models)
    for module in modules:
        if getattr(module, cls.__name__, None) is cls:
            return f"{module.__name__}.{cls.__name__}"
    return f"{cls.__module__}.{cls.__qualname__}"
