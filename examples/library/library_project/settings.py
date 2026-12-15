"""Settings of the example project: one app, `library`, on PostgreSQL.

The server is the repository's throw-away PostGIS (`docker compose up -d db`, 127.0.0.1:5444) unless
`BRIDGE_DB_HOST`, `BRIDGE_DB_PORT`, `BRIDGE_DB_USER` and `BRIDGE_DB_PASSWORD` say otherwise; the
database is `LIBRARY_DB_NAME` (default `library_example`).
"""

import os

SECRET_KEY = "example"
USE_TZ = True
TIME_ZONE = "UTC"
DEFAULT_AUTO_FIELD = "django.db.models.BigAutoField"

INSTALLED_APPS = [
    "django_orm_bridge",
    "library",
]

DATABASES = {
    "default": {
        "ENGINE": "django.db.backends.postgresql",
        "HOST": os.environ.get("BRIDGE_DB_HOST", "127.0.0.1"),
        "PORT": os.environ.get("BRIDGE_DB_PORT", "5444"),
        "NAME": os.environ.get("LIBRARY_DB_NAME", "library_example"),
        "USER": os.environ.get("BRIDGE_DB_USER", "postgres"),
        "PASSWORD": os.environ.get("BRIDGE_DB_PASSWORD", "postgres"),
    }
}

# Only the example's own models go to Rust.
ORM_BRIDGE = {"INCLUDE": ["library"]}
