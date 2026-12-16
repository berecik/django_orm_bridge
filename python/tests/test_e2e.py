"""The generated crate against a database Django migrated and filled, in its three builds: plain
(`cargo test`: the serde test, without a database), with SeaORM (`cargo test --features seaorm`:
the generated smoke and parity tests and the hand-written `tests/e2e/*.rs`), with the data API
(`--features remote`: `tests/e2e/remote_dispatch.rs`, the dispatcher and a `RemoteStore` against
Django's answers), and for WebAssembly (`cargo check --target wasm32-unknown-unknown`, with and
without `remote`)."""

import json
import re
import shutil
import subprocess

import pytest
from django.conf import settings

from tests.helpers import PYTHON, REPO, SEAORM, add_to_impl, cargo, write_native_members

E2E = ("writes", "deletes", "members", "values", "interface", "queries", "manager", "queryset", "secrets")
# the hand-written tests that need SeaORM; the others run in the plain build too
E2E_SEAORM = ("writes", "deletes", "members", "values", "queryset")
# the generated members that do not use the database
PURE = {"lon", "lat", "picture", "label", "tier"}
WASM = "wasm32-unknown-unknown"


def ran_tests(output: str) -> dict[str, int]:
    """How many tests each test target of a `cargo test` ran, from its output (stderr merged into
    stdout, so each `Running tests/<name>.rs` is followed by that binary's `running N tests`)."""
    found = re.findall(r"Running tests/(\w+)\.rs .*\n\s*running (\d+) tests?", output)
    return {name: int(n) for name, n in found}


def parity_run(crate, database, entries, tmp_path):
    """`cargo test --test parity` on a parity file holding `entries`."""
    path = tmp_path / "parity-variant.json"
    path.write_text(json.dumps(entries), encoding="utf-8")
    return cargo(crate, "test", *SEAORM, "--test", "parity", "--", "--show-output",
                 bridge_path=REPO / "rust",
                 env={"DATABASE_URL": database.url, "BRIDGE_PARITY_FILE": str(path),
                      "BRIDGE_MEDIA_URL": settings.MEDIA_URL})


@pytest.mark.rust
def test_generated_crate_end_to_end(crate, migrated_database, tmp_path):
    rows = migrated_database.django("shell", "-c", "from tests.e2e.rows import load; load()")
    assert rows.returncode == 0, rows.stderr
    parity = tmp_path / "parity.json"
    expressions = tmp_path / "expressions.json"
    dumped = migrated_database.django("shell", "-c", (
        "import json; from tests.example.shop.models import Shop; "
        f"open({str(expressions)!r}, 'w').write(json.dumps([{{'pk': s.pk, 'product_count': s.product_count, "
        "'cheap_count': s.cheap_count, 'top_price': s.top_price} for s in Shop.objects.order_by('pk')]))"))
    assert dumped.returncode == 0, dumped.stderr
    assert any(e["product_count"] > 0 for e in json.loads(expressions.read_text(encoding="utf-8")))
    rows_file = tmp_path / "rows.json"
    written = migrated_database.django("orm_bridge", "parity", "--out", str(parity), "--rows", str(rows_file))
    assert written.returncode == 0, written.stderr
    entries = json.loads(parity.read_text(encoding="utf-8"))
    # the rows once more, in UTC: Django writes `+00:00` there, which chrono's serde would write `Z`;
    # the serde test reads both sets from one file
    utc_file = tmp_path / "rows-utc.json"
    written = migrated_database.django("shell", "-c", (
        "from django.core.management import call_command\nfrom django.utils import timezone\n"
        f"with timezone.override('UTC'):\n    call_command('orm_bridge', 'parity', '--rows', {str(utc_file)!r})\n"))
    assert written.returncode == 0, written.stderr
    # the rows as Django wrote them, datetimes off UTC kept, for the stores' proof
    query_rows = tmp_path / "rows-local.json"
    query_rows.write_text(rows_file.read_text(encoding="utf-8"), encoding="utf-8")
    rows = json.loads(rows_file.read_text(encoding="utf-8")) + json.loads(utc_file.read_text(encoding="utf-8"))
    rows_file.write_text(json.dumps(rows), encoding="utf-8")
    by_model = {}
    for entry in rows:
        by_model.setdefault(entry["model"], []).append(entry["row"])
    # what the serde test must carry exactly: a float, a decimal with trailing zeros, a datetime
    # off UTC, a keyword field, None, a geometry, an address
    assert any(r["location"]["wkt"] == "POINT (21.0122 52.2297)" for r in by_model["shop.Shop"])
    assert any(r["meta"].get("rating") == 0.1 for r in by_model["shop.Shop"])
    readings = {(r["value"], r["maybe"]) for r in by_model["shapes.Reading"]}
    assert {(0.1, None), (0.1 + 0.2, 1e-7), (-123.456, 3.0)} <= readings, readings
    assert "0.00" in {r["price"] for r in by_model["shapes.Defaults"]}
    assert any(not r["opened"].endswith("+00:00") for r in by_model["shop.Shop"])
    assert any(r["opened"].endswith("+00:00") for r in by_model["shop.Shop"])
    # a datetime without microseconds, written without a fraction, and one with
    assert {r["moment"] for r in by_model["shapes.Defaults"]} >= {"2000-01-03T04:05:06+00:00"}
    assert any("." in r["opened"] for r in by_model["shop.Shop"])
    assert {r["type"] for r in by_model["shapes.Place"]} >= {"city", None}
    assert any(r["last_ip"] == "192.168.0.1" for r in by_model["shop.Shop"])
    # shops: lon, lat, picture and 17 members that use the database; products: label, tier and 4 that
    # use it; categories: 11 that use it; shapes: 3 Base rows (two of them under a Child) shout, 2
    # Child whisper, 2 Account handle, 2 Token label, 2 Place longitude and latitude (and the fix
    # round's third account and token); 2 Club fan_count (through the user model's UserManager)
    n_categories = len(by_model["shop.Category"]) // 2   # the rows are there twice (local, UTC)
    assert len(entries) == 5 * 20 + 10 * 6 + n_categories * 11 + 3 + 2 + 3 + 3 + 5 * 2 + 2
    database = [e for e in entries if (e["model"].startswith("shop.") and e["member"] not in PURE)
                or (e["model"], e["member"]) == ("shapes.Club", "fan_count")]
    # the querysets of tests/e2e/queries.py, run by Django on these rows, for the stores to answer
    queries = tmp_path / "queries.json"
    written = migrated_database.django("shell", "-c", f"from tests.e2e.queries import write; write({str(queries)!r})")
    assert written.returncode == 0, written.stderr

    write_native_members(crate)
    add_to_impl(crate / "src/custom/shop/product.rs", 'fn tier(&self) -> String { "mine".into() }')
    for name in E2E:
        shutil.copy(PYTHON / f"tests/e2e/{name}.rs", crate / f"tests/{name}.rs")
    (crate / "tests/proof").mkdir()
    shutil.copy(PYTHON / "tests/e2e/proof/mod.rs", crate / "tests/proof/mod.rs")
    shutil.copy(PYTHON / "tests/e2e/remote_dispatch.rs", crate / "tests/remote_dispatch.rs")
    shutil.copy(PYTHON / "tests/e2e/remote_serve.rs", crate / "tests/remote_serve.rs")
    shutil.copy(PYTHON / "tests/e2e/remote_fixes.rs", crate / "tests/remote_fixes.rs")
    assert f'path = "{REPO / "rust"}"' in (crate / "Cargo.toml").read_text()

    # 1. plain: no database, no SeaORM; the serde test, and the models' interface, metadata and
    # handles, with the shared members run on types that are not `Model`
    result = cargo(crate, "test", "--", "--show-output", bridge_path=REPO / "rust", merged=True,
                   env={"BRIDGE_ROWS_FILE": str(rows_file), "BRIDGE_QUERIES_FILE": str(queries),
                        "BRIDGE_EXPRESSIONS_FILE": str(expressions), "BRIDGE_QUERY_ROWS_FILE": str(query_rows)})
    assert result.returncode == 0, result.stdout
    assert "warning" not in result.stdout, result.stdout
    ran = ran_tests(result.stdout)
    assert ran == {"serde": 1, "smoke": 0, "parity": 0, "interface": 7, "queries": 1, "manager": 2, "secrets": 6,
                   "remote_dispatch": 0, "remote_serve": 0, "remote_fixes": 0, **{name: 0 for name in E2E_SEAORM}}, ran
    found = re.search(r"queries: (\d+) queries answered as Django", result.stdout)
    n_queries = len(json.loads(queries.read_text(encoding="utf-8")))
    assert found and int(found[1]) == n_queries > 80, result.stdout
    assert f"serde: compared {len(rows)} rows" in result.stdout, result.stdout
    found = re.search(r"interface: compared (\d+) products and (\d+) shops", result.stdout)
    assert found and int(found[1]) > 0 and int(found[2]) > 0, result.stdout
    assert "interface: database members compared on 10 shops" in result.stdout, result.stdout
    found = re.search(r"query values: compared (\d+) rows", result.stdout)
    assert found and int(found[1]) > 0, result.stdout
    # the library's dependencies: no database crate. (The dev-dependency tokio, which the smoke and
    # parity tests need, is built by a plain `cargo test` too: Cargo has no optional dev-dependencies.)
    tree = cargo(crate, "tree", "-e", "normal", bridge_path=REPO / "rust")
    assert tree.returncode == 0 and "django_orm_bridge" in tree.stdout, tree.stderr
    for name in ("sea-orm", "sqlx", "tokio"):
        assert f"{name} v" not in tree.stdout, tree.stdout

    # 2. with SeaORM: first the queries and the members, on the rows Django wrote and nothing else
    # has changed (the other tests add rows, which a member over every row of a model would see)
    result = cargo(crate, "test", *SEAORM, "--test", "queryset", "--test", "parity", "--", "--show-output",
                   bridge_path=REPO / "rust", merged=True,
                   env={"DATABASE_URL": migrated_database.url, "BRIDGE_QUERIES_FILE": str(queries),
                        "BRIDGE_PARITY_FILE": str(parity), "BRIDGE_MEDIA_URL": settings.MEDIA_URL})
    assert result.returncode == 0, result.stdout
    assert "warning" not in result.stdout, result.stdout
    assert f"queryset: {n_queries} queries answered as Django by SeaOrmStore" in result.stdout, result.stdout
    assert ran_tests(result.stdout) == {"queryset": 11, "parity": 1}, result.stdout
    assert f"parity: compared {len(entries)} values, skipped 0 where Python raised" in result.stdout, result.stdout
    # the proof of the members that use the database: Django, SeaOrmStore and MemoryStore agree
    assert (f"parity: {len(database)} of them use the database, each answered by SeaOrmStore and by "
            "MemoryStore") in result.stdout, result.stdout
    # the hard cases are there: a parent without related rows, with one, with several; NULLs
    values = {(e["pk"], e["member"]): e.get("value") for e in database}
    totals = sorted(v for (_, m), v in values.items() if m == "product_total")
    assert totals == [0, 0, 1, 4, 5], totals
    assert {"error": "DoesNotExist"} in values.values() and {"error": "MultipleObjectsReturned"} in values.values()

    # the proof once more through the data API, still on the rows Django wrote: Django against
    # RemoteStore -> serve -> SeaOrmStore under an allow-all policy, over a loopback and over a
    # WebSocket on localhost; the members that use the database on a row fetched through it; the
    # policy on real rows (each server on a transaction rolled back)
    result = cargo(crate, "test", "--features", "seaorm,remote-tokio", "--test", "remote_serve", "--test", "parity",
                   "--test", "remote_fixes",
                   "--", "--show-output", bridge_path=REPO / "rust", merged=True,
                   env={"DATABASE_URL": migrated_database.url, "BRIDGE_QUERIES_FILE": str(queries),
                        "BRIDGE_QUERY_ROWS_FILE": str(query_rows), "BRIDGE_PARITY_FILE": str(parity),
                        "BRIDGE_MEDIA_URL": settings.MEDIA_URL})
    assert result.returncode == 0, result.stdout
    assert "warning" not in result.stdout, result.stdout
    assert ran_tests(result.stdout) == {"remote_serve": 6, "parity": 2, "remote_fixes": 1}, result.stdout
    assert ("0.5.1: a null for a NOT NULL field refused on both stores, the JSON null of a JSON field saved; a "
            "stale row saved, its auto fields the store's") in result.stdout, result.stdout
    assert (f"remote serve: {n_queries} queries answered as Django through RemoteStore, serve and SeaOrmStore"
            in result.stdout), result.stdout
    assert f"websocket: {n_queries} queries answered as Django over a WebSocket on localhost" in result.stdout
    assert (f"parity: {len(database)} of them use the database, each answered by SeaOrmStore, by MemoryStore and "
            "by RemoteStore") in result.stdout, result.stdout
    assert result.stdout.count(f"parity: compared {len(entries)} values, skipped 0 where Python raised") == 2
    assert "remote policy: the via oracle, a moved row on both stores, an unnamed member, cascades" in result.stdout
    assert re.search(r"deny all: \d+ operations refused on \d+ models", result.stdout), result.stdout


    # then everything, against the database (the parity file of the pure members: the others ran above)
    pure_entries = [e for e in entries if e["member"] in PURE]
    pure = tmp_path / "parity-pure.json"
    pure.write_text(json.dumps(pure_entries), encoding="utf-8")
    result = cargo(crate, "test", *SEAORM, "--", "--show-output", bridge_path=REPO / "rust", merged=True,
                   env={"DATABASE_URL": migrated_database.url, "BRIDGE_PARITY_FILE": str(pure),
                        "BRIDGE_MEDIA_URL": settings.MEDIA_URL, "BRIDGE_EXPRESSIONS_FILE": str(expressions),
                        "BRIDGE_ROWS_FILE": str(rows_file)})
    assert result.returncode == 0, result.stdout
    assert "warning" not in result.stdout, result.stdout
    ran = ran_tests(result.stdout)
    for name in ("smoke", "parity", *E2E):
        assert ran.get(name, 0) > 0, (name, ran)
    # writes.rs, and deletes.rs (as tests/test_delete_rules.py); members.rs
    assert (ran["writes"], ran["deletes"], ran["members"], ran["values"]) == (9, 9, 5, 1), ran
    # rows read through SeaORM equal Django's as values; their datetimes come back at UTC, so the
    # rows written in the example's time zone differ in the offset's text only
    found = re.search(r"values: compared (\d+) rows, (\d+) datetimes differ only in their offset", result.stdout)
    assert found and int(found[1]) > 0 and int(found[2]) > 0, result.stdout
    assert "expressions: compared 5 rows" in result.stdout, result.stdout   # the @expression SQL, SQLx and SeaORM
    assert result.stdout.count("test result: ok. 9 passed") == 2, result.stdout   # writes, deletes
    assert f"parity: compared {len(pure_entries)} values, skipped 0 where Python raised" in result.stdout, result.stdout
    assert f"serde: compared {len(rows)} rows" in result.stdout, result.stdout

    # 3. the data API (feature remote): the dispatcher against the typed calls, and a RemoteStore on
    # a server of the rows Django wrote answering every query as Django did
    result = cargo(crate, "test", "--features", "remote", "--test", "remote_dispatch", "--", "--show-output",
                   bridge_path=REPO / "rust", merged=True,
                   env={"BRIDGE_QUERIES_FILE": str(queries), "BRIDGE_EXPRESSIONS_FILE": str(expressions),
                        "BRIDGE_QUERY_ROWS_FILE": str(query_rows)})
    assert result.returncode == 0, result.stdout
    assert "warning" not in result.stdout, result.stdout
    assert ran_tests(result.stdout) == {"remote_dispatch": 3}, result.stdout
    assert (f"remote: {n_queries} queries answered as Django through RemoteStore and the dispatcher"
            in result.stdout), result.stdout
    assert "dispatch: every operation equals the typed call" in result.stdout, result.stdout

    # 4. WebAssembly: the library builds for the browser, with the data API too
    installed = subprocess.run(["rustup", "target", "list", "--installed"], capture_output=True, text=True,
                               check=False)
    assert WASM in installed.stdout.split(), f"install the Rust target: rustup target add {WASM}"
    for features in ((), ("--features", "remote"), ("--features", "remote-web")):
        result = cargo(crate, "check", "--target", WASM, *features, bridge_path=REPO / "rust")
        assert result.returncode == 0, result.stderr
        assert "warning" not in result.stderr, result.stderr

    # a row on which the Python member raised is not compared
    entries = pure_entries   # the database has changed since: the members that use it are proven above
    raised = [*entries[:-1], {**{k: v for k, v in entries[-1].items() if k != "value"}, "error": "ZeroDivisionError"}]
    result = parity_run(crate, migrated_database, raised, tmp_path)
    assert result.returncode == 0, result.stdout + result.stderr
    assert f"parity: compared {len(entries) - 1} values, skipped 1 where Python raised" in result.stdout

    # a file whose every entry raised in Python proves nothing: it fails
    result = parity_run(crate, migrated_database, [{k: v for k, v in e.items() if k != "value"} | {"error": "X"}
                                                   for e in entries[:2]], tmp_path)
    assert result.returncode != 0
    assert "parity: none of the 2 entries was compared" in result.stdout, result.stdout

    # a value Rust does not compute fails, naming it
    label = next(e for e in entries if (e["model"], e["member"]) == ("shop.Product", "label"))
    wrong = [{**e, "value": e["value"] + "!"} if e is label else e for e in entries]
    result = parity_run(crate, migrated_database, wrong, tmp_path)
    assert result.returncode != 0
    assert re.search(rf'shop\.Product pk {label["pk"]} label: Python "{re.escape(label["value"])}!", Rust ',
                     result.stdout), result.stdout

    # a member the crate does not have fails
    result = parity_run(crate, migrated_database, [{**label, "member": "gone"}], tmp_path)
    assert result.returncode != 0
    assert "shop.Product.gone: the crate has no generated member of that name" in result.stdout, result.stdout

    # without a parity file the test is skipped
    result = cargo(crate, "test", *SEAORM, "--test", "parity", "--", "--show-output",
                   bridge_path=REPO / "rust",
                   env={"DATABASE_URL": migrated_database.url})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "parity: skipped (BRIDGE_PARITY_FILE is not set)" in result.stdout, result.stdout

    # the serde test, plain
    def serde(env):
        return cargo(crate, "test", "--test", "serde", "--", "--show-output", bridge_path=REPO / "rust", env=env)

    # a value Rust writes otherwise fails, naming the model
    place = next(e for e in rows if e["model"] == "shapes.Place")
    changed = tmp_path / "changed.json"
    changed.write_text(json.dumps([{**place, "row": {**place["row"], "location": {
        "srid": 4326, "wkt": "POINT (1.0 2)"}}}]), encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0
    assert 'shapes.Place: Django {' in result.stdout and '"wkt":"POINT (1 2)"' in result.stdout, result.stdout

    # a float whose JSON text Rust reads exactly but which is not the double Python held fails: the
    # next double after 0.1, with the bits of 0.1
    reading = next(e for e in rows if e["model"] == "shapes.Reading" and e["row"]["value"] == 0.1)
    changed.write_text(json.dumps([{**reading, "row": {**reading["row"], "value": 0.10000000000000002}}]),
                       encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0
    assert "shapes.Reading.value: Django bits 0x3fb999999999999a, Rust 0x3fb999999999999b" in result.stdout, \
        result.stdout

    # a row that does not read fails, as does a model the crate does not have
    changed.write_text(json.dumps([{**place, "row": {**place["row"], "title": 1}}]), encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0 and "shapes.Place: invalid type: integer" in result.stdout, result.stdout
    changed.write_text(json.dumps([{**place, "model": "shapes.Gone"}]), encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0 and "shapes.Gone: the crate has no model of that label" in result.stdout

    # a rows file that cannot be read fails, naming the path it tried
    result = serde({"BRIDGE_ROWS_FILE": str(tmp_path / "no-such.json")})
    assert result.returncode != 0 and f"BRIDGE_ROWS_FILE={tmp_path / 'no-such.json'}: " in result.stdout + result.stderr

    # without a rows file it is skipped
    result = serde({})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "serde: skipped (BRIDGE_ROWS_FILE is not set)" in result.stdout, result.stdout

    # the review's attacks on SeaOrmStore on the connection itself (it commits and puts back): run
    # on their own, after the proofs above read the rows Django wrote
    shutil.copy(PYTHON / "tests/e2e/remote_attacks.rs", crate / "tests/remote_attacks.rs")
    result = cargo(crate, "test", "--features", "seaorm,remote-tokio", "--test", "remote_attacks", "--",
                   "--show-output", "--test-threads", "1", bridge_path=REPO / "rust", merged=True,
                   env={"DATABASE_URL": migrated_database.url})
    assert result.returncode == 0, result.stdout
    assert "warning" not in result.stdout, result.stdout
    assert ran_tests(result.stdout) == {"remote_attacks": 3}, result.stdout
    assert "attacks: a client that stops reading holds no transaction" in result.stdout, result.stdout
    assert "attacks: a nested unit is a savepoint" in result.stdout, result.stdout
