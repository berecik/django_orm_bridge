"""The generated crate against a database Django migrated and filled: its generated smoke, parity
and serde tests, and the hand-written `tests/e2e/*.rs`, all in one `cargo test --features seaorm`;
then the serde test alone in the plain build, which has no database."""

import json
import re
import shutil

import pytest
from django.conf import settings

from tests.helpers import PYTHON, REPO, SEAORM, add_to_impl, cargo, write_native_members

E2E = ("writes", "deletes", "members")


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
    rows_file = tmp_path / "rows.json"
    written = migrated_database.django("orm_bridge", "parity", "--out", str(parity), "--rows", str(rows_file))
    assert written.returncode == 0, written.stderr
    entries = json.loads(parity.read_text(encoding="utf-8"))
    rows = json.loads(rows_file.read_text(encoding="utf-8"))
    by_model = {}
    for entry in rows:
        by_model.setdefault(entry["model"], []).append(entry["row"])
    # what the serde test must carry exactly: a float, a decimal with trailing zeros, a datetime
    # off UTC, a keyword field, None, a geometry, an address
    assert any(r["location"]["wkt"] == "POINT (21.0122 52.2297)" for r in by_model["shop.Shop"])
    assert any(r["meta"].get("rating") == 0.1 for r in by_model["shop.Shop"])
    readings = {(r["value"], r["maybe"]) for r in by_model["shapes.Reading"]}
    assert {(0.1, None), (0.1 + 0.2, 1e-7), (-123.456, 3.0)} <= readings, readings
    assert {r["price"] for r in by_model["shapes.Defaults"]} == {"0.00"}
    assert any(not r["opened"].endswith("+00:00") for r in by_model["shop.Shop"])
    assert {r["type"] for r in by_model["shapes.Place"]} >= {"city", None}
    assert any(r["last_ip"] == "192.168.0.1" for r in by_model["shop.Shop"])
    # shops: lon, lat, picture; products: label, tier; shapes: 3 Base rows (two of them under a Child)
    # shout, 2 Child whisper, 2 Account handle, 2 Token label, 2 Place longitude and latitude
    assert len(entries) == 5 * 3 + 8 * 2 + 3 + 2 + 2 + 2 + 2 * 2

    write_native_members(crate)
    add_to_impl(crate / "src/custom/shop/product.rs", 'fn tier(&self) -> String { "mine".into() }')
    for name in E2E:
        shutil.copy(PYTHON / f"tests/e2e/{name}.rs", crate / f"tests/{name}.rs")
    result = cargo(crate, "test", *SEAORM, "--", "--show-output", bridge_path=REPO / "rust",
                   env={"DATABASE_URL": migrated_database.url, "BRIDGE_PARITY_FILE": str(parity),
                        "BRIDGE_ROWS_FILE": str(rows_file), "BRIDGE_MEDIA_URL": settings.MEDIA_URL})
    output = result.stdout + result.stderr
    assert result.returncode == 0, output
    assert "warning" not in result.stderr, result.stderr
    for name in ("smoke", "parity", "serde", *E2E):
        assert f"Running tests/{name}.rs" in result.stderr, result.stderr
    assert f"serde: compared {len(rows)} rows" in result.stdout, result.stdout
    # writes.rs, and deletes.rs (as tests/test_delete_rules.py)
    assert result.stdout.count("test result: ok. 9 passed") == 2, result.stdout
    assert "test result: ok. 3 passed" in result.stdout, result.stdout   # members.rs
    assert f"parity: compared {len(entries)} values, skipped 0 where Python raised" in result.stdout, result.stdout

    # a row on which the Python member raised is not compared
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


@pytest.mark.rust
def test_the_models_read_and_write_their_rows_without_a_database(crate, migrated_database, tmp_path):
    rows = migrated_database.django("shell", "-c", "from tests.e2e.rows import load; load()")
    assert rows.returncode == 0, rows.stderr
    path = tmp_path / "rows.json"
    written = migrated_database.django("orm_bridge", "parity", "--rows", str(path))
    assert written.returncode == 0, written.stderr
    entries = json.loads(path.read_text(encoding="utf-8"))
    write_native_members(crate)

    def serde(env):
        # the plain build: no DATABASE_URL, no SeaORM; smoke.rs and parity.rs compile to nothing
        return cargo(crate, "test", "--", "--show-output", bridge_path=REPO / "rust", env=env)

    result = serde({"BRIDGE_ROWS_FILE": str(path)})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "warning" not in result.stderr, result.stderr
    assert f"serde: compared {len(entries)} rows" in result.stdout, result.stdout
    # the library's dependencies: no database crate. (The dev-dependency tokio, which the smoke and
    # parity tests need, is built by this `cargo test` too: Cargo has no optional dev-dependencies.)
    tree = cargo(crate, "tree", "-e", "normal", bridge_path=REPO / "rust")
    assert tree.returncode == 0 and "django_orm_bridge" in tree.stdout, tree.stderr
    for name in ("sea-orm", "sqlx", "tokio"):
        assert f"{name} v" not in tree.stdout, tree.stdout

    # a value Rust writes otherwise fails, naming the model
    place = next(e for e in entries if e["model"] == "shapes.Place")
    changed = tmp_path / "changed.json"
    changed.write_text(json.dumps([{**place, "row": {**place["row"], "location": {
        "srid": 4326, "wkt": "POINT (1.0 2)"}}}]), encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0
    assert 'shapes.Place: Django {' in result.stdout and '"wkt":"POINT (1 2)"' in result.stdout, result.stdout

    # a row that does not read fails, as does a model the crate does not have
    changed.write_text(json.dumps([{**place, "row": {**place["row"], "title": 1}}]), encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0 and "shapes.Place: invalid type: integer" in result.stdout, result.stdout
    changed.write_text(json.dumps([{**place, "model": "shapes.Gone"}]), encoding="utf-8")
    result = serde({"BRIDGE_ROWS_FILE": str(changed)})
    assert result.returncode != 0 and "shapes.Gone: the crate has no model of that label" in result.stdout

    # without a rows file the test is skipped
    result = serde({})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "serde: skipped (BRIDGE_ROWS_FILE is not set)" in result.stdout, result.stdout
