"""The runnable example `examples/library/`, kept honest: its committed crate and rows file are what
the commands of its README produce, and its two programs print what the README says they print,
the PostgreSQL one against a fresh database the example's Django project migrated and filled."""

import os
import re
import shutil
import subprocess
import sys
import uuid
from urllib.parse import quote

import django
import psycopg
import pytest
from django.conf import settings

from tests.helpers import REPO

EXAMPLE = REPO / "examples" / "library"
APP = EXAMPLE / "app"
CRATE = EXAMPLE / "models_rs"
# The arguments of the README's generate command, run in the example's directory.
GENERATE = ("orm_bridge", "generate", "--target", "rust", "--out", "models_rs", "--crate-name", "library_models",
            "--bridge-crate", '{ path = "../../../rust" }')
WASM = "wasm32-unknown-unknown"
# The Django release the committed crate was generated with: the SQL of an @expression member is
# compiled by the installed Django, and releases write it differently (5.2: `U0."id"`, 6.1:
# `"U0"."id"`), so `generate --check` holds only on this release.
GENERATED_WITH = (6, 1)


def expected_output(name: str, page=EXAMPLE / "README.md") -> str:
    """The fenced block that follows `<!-- output: <name> -->` on a page (the example's README)."""
    text = page.read_text(encoding="utf-8")
    found = re.search(rf"<!-- output: {name} -->\n```text\n(.*?)```", text, re.DOTALL)
    assert found, f"no output block {name!r} in {page}"
    return found[1]


class Example:
    def __init__(self, database: str):
        self.database = database
        server = settings.DATABASES["default"]
        self.url = (f"postgres://{quote(server['USER'], safe='')}:{quote(server['PASSWORD'], safe='')}"
                    f"@{server['HOST']}:{server['PORT']}/{database}")

    def django(self, *args: str) -> subprocess.CompletedProcess:
        """`manage.py <args>` of the example project, on this database."""
        env = {**os.environ, "LIBRARY_DB_NAME": self.database}
        env.pop("DJANGO_SETTINGS_MODULE", None)
        return subprocess.run([sys.executable, "manage.py", *args], cwd=EXAMPLE, env=env,
                              capture_output=True, text=True, check=False)

    @staticmethod
    def cargo(cwd, *args: str, env=None) -> subprocess.CompletedProcess:
        """Cargo in a crate of the example, in the target directory the generated crates share."""
        inherited = {k: v for k, v in os.environ.items()
                     if k not in ("DATABASE_URL", "BRIDGE_ROWS_FILE", "BRIDGE_PARITY_FILE", "BRIDGE_MEDIA_URL")}
        return subprocess.run(["cargo", *args], cwd=cwd, text=True, capture_output=True, check=False,
                              env={**inherited, **(env or {}), "CARGO_TARGET_DIR": str(REPO / "target" / "generated")})


def serve_and_connect(example) -> tuple[str, str]:
    """The example's `server` on the example's database, on a free port of this machine, and its
    `client` against it: what each printed (the server's port written `<port>`). The server is
    stopped by its own process id, never by name."""
    done = example.cargo(APP, "build", "--locked", "--quiet", "--features", "remote", "--bin", "server",
                         "--bin", "client")
    assert done.returncode == 0, done.stderr
    assert "warning" not in done.stderr, done.stderr
    binaries = REPO / "target" / "generated" / "debug"
    env = {k: v for k, v in os.environ.items() if k != "DATABASE_URL"}
    server = subprocess.Popen([binaries / "server", "127.0.0.1:0"], env={**env, "DATABASE_URL": example.url},
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    try:
        first = server.stdout.readline()
        found = re.fullmatch(r"Serving the library on (ws://127\.0\.0\.1:(\d+))\n", first)
        assert found, first + server.stderr.read() if server.poll() is not None else first
        client = subprocess.run([binaries / "client", found[1]], env=env, capture_output=True, text=True,
                                timeout=120, check=False)
        assert client.returncode == 0, client.stdout + client.stderr
        assert client.stderr == "", client.stderr
    finally:
        server.terminate()
        _, errors = server.communicate(timeout=30)
    assert errors == "", errors   # every connection ended without an error
    return first.replace(f":{found[2]}", ":<port>"), client.stdout


@pytest.fixture
def example():
    """A fresh database of its own for the example (never the tests' `test_bridge`), migrated and
    filled with the example's fixture."""
    server = settings.DATABASES["default"]
    name = f"library_example_{uuid.uuid4().hex[:12]}"
    connect = {"host": server["HOST"], "port": server["PORT"], "user": server["USER"], "password": server["PASSWORD"]}
    with psycopg.connect(dbname="postgres", autocommit=True, **connect) as admin:
        admin.execute(f'CREATE DATABASE "{name}"')
        try:
            found = Example(name)
            for args in (("migrate", "--no-input"), ("loaddata", "library")):
                done = found.django(*args)
                assert done.returncode == 0, done.stderr
            yield found
        finally:
            admin.execute(f'DROP DATABASE IF EXISTS "{name}" WITH (FORCE)')


@pytest.mark.rust
def test_the_committed_crate_is_what_generate_writes(example):
    if django.VERSION[:2] != GENERATED_WITH:
        pytest.skip(f"the committed crate was generated with Django {GENERATED_WITH[0]}.{GENERATED_WITH[1]}, whose "
                    f"@expression SQL differs from Django {django.get_version()}'s")
    done = example.django(*GENERATE, "--check")
    assert done.returncode == 0, done.stdout + done.stderr


@pytest.mark.rust
def test_models_without_auto_fields_generate_as_0_5_0_did_on_a_lock_at_0_5_0(example, tmp_path):
    """The committed crate is what 0.5.0 generated, and the library has no `auto_now` field: a
    project like it, on crates.io's support crate and locked to 0.5.0, generates with 0.5.1
    without a stop or a note, and every file is byte for byte what 0.5.0 wrote."""
    if django.VERSION[:2] != GENERATED_WITH:
        pytest.skip(f"the committed crate was generated with Django {GENERATED_WITH[0]}.{GENERATED_WITH[1]}")
    crate = tmp_path / "models_rs"
    shutil.copytree(CRATE, crate, ignore=shutil.ignore_patterns("target", "Cargo.lock"))
    manifest = crate / "Cargo.toml"
    text = manifest.read_text(encoding="utf-8")
    assert 'django_orm_bridge = { path = "../../../rust" }' in text
    manifest.write_text(text.replace('django_orm_bridge = { path = "../../../rust" }', 'django_orm_bridge = "0.5"'),
                        encoding="utf-8")
    (crate / "Cargo.lock").write_text(
        'version = 4\n\n[[package]]\nname = "django_orm_bridge"\nversion = "0.5.0"\n'
        'source = "registry+https://github.com/rust-lang/crates.io-index"\n', encoding="utf-8")
    generated = sorted(p.relative_to(CRATE) for p in CRATE.rglob("*.rs"))
    # every generated file made stale, so that this run writes them all
    for rel in generated:
        if "generated" in rel.parts:
            (crate / rel).write_text((crate / rel).read_text(encoding="utf-8") + "// stale\n", encoding="utf-8")
    done = example.django("orm_bridge", "generate", "--target", "rust", "--out", str(crate),
                          "--crate-name", "library_models")
    assert done.returncode == 0, done.stdout + done.stderr
    assert "note:" not in done.stderr and "Cargo.lock" not in done.stderr, done.stderr
    assert generated and all((crate / rel).read_bytes() == (CRATE / rel).read_bytes() for rel in generated)
    assert not any(b".auto_now" in (crate / rel).read_bytes() for rel in generated)


@pytest.mark.rust
def test_the_library_example_is_current_and_prints_what_its_readme_says(example, tmp_path):
    # the committed migrations and crate are what the models give
    done = example.django("makemigrations", "--check", "--dry-run")
    assert done.returncode == 0, done.stdout + done.stderr

    # the committed rows file is what parity --rows writes on the fixture, byte for byte (the
    # fixture fixes every key, and the many-to-many rows get theirs from a fresh sequence)
    rows, parity = tmp_path / "rows.json", tmp_path / "parity.json"
    done = example.django("orm_bridge", "parity", "--rows", str(rows), "--out", str(parity))
    assert done.returncode == 0, done.stderr
    assert rows.read_text(encoding="utf-8") == (EXAMPLE / "rows.json").read_text(encoding="utf-8")

    # no database: the output of the README
    done = example.cargo(APP, "run", "--locked", "--quiet", "--bin", "offline")
    assert done.returncode == 0, done.stderr
    assert done.stdout == expected_output("offline"), done.stdout
    assert "warning" not in done.stderr, done.stderr

    # PostgreSQL: the same calls answer the same, then the create and the @expression query
    done = example.cargo(APP, "run", "--locked", "--quiet", "--features", "postgres", "--bin", "postgres",
                         env={"DATABASE_URL": example.url})
    assert done.returncode == 0, done.stderr
    assert done.stdout == expected_output("postgres"), done.stdout
    assert "warning" not in done.stderr, done.stderr
    offline = expected_output("offline").split("\n", 1)[1]
    assert offline in done.stdout

    # the data API: the server on this database, the client through a real WebSocket on localhost
    server, client = serve_and_connect(example)
    assert client == expected_output("client"), client
    assert server == expected_output("server").replace(":8765", ":<port>"), server
    tour = expected_output("offline").split("\n", 1)[1]
    assert tour in client

    # the quick start's two programs (their files are the page's blocks, test_docs.py), built as a
    # project of its own builds them but on this repository's support crate, print what the quick
    # start and the README say
    patch = f'patch.crates-io.django_orm_bridge.path="{REPO / "rust"}"'
    quickstart = REPO / "docs" / "quickstart.md"
    done = example.cargo(EXAMPLE / "offline", "run", "--quiet", "--config", patch)
    assert done.returncode == 0, done.stderr
    assert done.stdout == expected_output("offline", quickstart) == expected_output("offline", REPO / "README.md")
    assert "warning" not in done.stderr, done.stderr
    done = example.cargo(EXAMPLE / "postgres", "run", "--quiet", "--config", patch, env={"DATABASE_URL": example.url})
    assert done.returncode == 0, done.stderr
    assert done.stdout == expected_output("postgres", quickstart), done.stdout
    assert "warning" not in done.stderr, done.stderr
    done = example.cargo(EXAMPLE / "offline", "check", "--target", WASM, "--config", patch)
    assert done.returncode == 0, done.stderr

    # the generated crate's own tests: serde without a database, smoke and parity with one
    done = example.cargo(CRATE, "test", env={"BRIDGE_ROWS_FILE": str(rows)})
    assert done.returncode == 0, done.stdout + done.stderr
    done = example.cargo(CRATE, "test", "--features", "seaorm", "--", "--show-output",
                         env={"DATABASE_URL": example.url, "BRIDGE_ROWS_FILE": str(rows),
                              "BRIDGE_PARITY_FILE": str(parity)})
    assert done.returncode == 0, done.stdout + done.stderr
    # 4 books' display_title, 3 authors' latest_title, which uses the database: on both stores
    assert "parity: compared 7 values" in done.stdout, done.stdout
    assert "parity: 3 of them use the database, each answered by SeaOrmStore and by MemoryStore" in done.stdout
    assert "serde: compared 16 rows" in done.stdout, done.stdout

    # the plain build of the generated crate builds for the browser
    done = example.cargo(CRATE, "check", "--target", WASM)
    assert done.returncode == 0, done.stderr
