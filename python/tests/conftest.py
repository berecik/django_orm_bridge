import os
import subprocess
import sys
import uuid
from dataclasses import dataclass
from urllib.parse import quote

import psycopg
import pytest
from django.conf import settings
from django.contrib.gis.geos import Point

from tests.example.shop.models import Product, Shop
from tests.helpers import PYTHON, generate


def make_shop(x=0.0, y=0.0, **kwargs):
    return Shop.objects.create(location=Point(x, y, srid=4326), **kwargs)


def make_product(shop, **kwargs):
    kwargs.setdefault("title", "Thing")
    return Product.objects.create(shop=shop, **kwargs)


@pytest.fixture(autouse=True)
def _database(db):
    """Compiling an @expression to SQL needs a database connection, so every test has one."""


@pytest.fixture
def crate(tmp_path):
    """The example project's crate, generated into a fresh directory."""
    out = tmp_path / "models"
    generate(out)
    return out


@dataclass
class MigratedDatabase:
    name: str
    url: str   # for DATABASE_URL

    def django(self, *args: str) -> subprocess.CompletedProcess:
        """`python -m django <args>` for the example project, connected to this database."""
        env = {**os.environ, "BRIDGE_DB_NAME": self.name, "DJANGO_SETTINGS_MODULE": "tests.example.settings",
               "PYTHONPATH": str(PYTHON)}
        return subprocess.run([sys.executable, "-m", "django", *args],
                              cwd=PYTHON, env=env, capture_output=True, text=True, check=False)


@pytest.fixture
def migrated_database():
    """A fresh database on the test server, migrated for the example project. The Rust process
    cannot see the rows of pytest-django's test transaction, so it gets a database of its own."""
    server = settings.DATABASES["default"]
    name = f"bridge_e2e_{uuid.uuid4().hex[:12]}"
    connect = {"host": server["HOST"], "port": server["PORT"], "user": server["USER"], "password": server["PASSWORD"]}
    with psycopg.connect(dbname="postgres", autocommit=True, **connect) as admin:
        admin.execute(f'CREATE DATABASE "{name}"')
        try:
            database = MigratedDatabase(name, f"postgres://{quote(server['USER'], safe='')}:"
                                              f"{quote(server['PASSWORD'], safe='')}"
                                              f"@{server['HOST']}:{server['PORT']}/{name}")
            migrate = database.django("migrate", "--no-input")
            assert migrate.returncode == 0, migrate.stderr
            yield database
        finally:
            admin.execute(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)')
