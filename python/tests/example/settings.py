import os
from pathlib import Path

SECRET_KEY = "example"
USE_TZ = True
DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"

INSTALLED_APPS = [
    "django.contrib.contenttypes",
    "django.contrib.auth",
    "django.contrib.gis",
    "django_orm_bridge",
    "tests.example.shop",
    "tests.example.rules",
    "tests.example.shapes",
]

DATABASES = {
    "default": {
        "ENGINE": "django.contrib.gis.db.backends.postgis",
        "HOST": os.environ.get("BRIDGE_DB_HOST", "127.0.0.1"),
        "PORT": os.environ.get("BRIDGE_DB_PORT", "5444"),
        "NAME": os.environ.get("BRIDGE_DB_NAME", "bridge"),
        "USER": os.environ.get("BRIDGE_DB_USER", "postgres"),
        "PASSWORD": os.environ.get("BRIDGE_DB_PASSWORD", "postgres"),
    },
    # another vendor, which the commands refuse (tests/test_explain.py)
    "sqlite": {"ENGINE": "django.db.backends.sqlite3", "NAME": ":memory:"},
}

# GeoDjango does not find Homebrew's libraries by itself; elsewhere it does.
for _name, _lib in (("GDAL", "libgdal.dylib"), ("GEOS", "libgeos_c.dylib")):
    _path = os.environ.get(f"{_name}_LIBRARY_PATH") or str(Path("/opt/homebrew/lib") / _lib)
    if Path(_path).exists():
        globals()[f"{_name}_LIBRARY_PATH"] = _path

# The parity test sets the same base in Rust (`BRIDGE_MEDIA_URL`), so file URLs compare equal.
MEDIA_URL = "https://cdn.example/media/"

# The smoke test's sample of a field whose check constraint the invented value would break.
ORM_BRIDGE = {"SAMPLES": {"rules.Limited.level": 10}}
