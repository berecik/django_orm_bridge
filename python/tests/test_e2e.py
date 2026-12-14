"""The generated crate against a database Django migrated and filled: its generated smoke and
parity tests, and the hand-written `tests/e2e/*.rs`, all in one `cargo test`."""

import json
import re
import shutil

import pytest
from django.conf import settings

from tests.helpers import PYTHON, REPO, add_to_impl, cargo, write_native_members

E2E = ("writes", "deletes", "members")


def parity_run(crate, database, entries, tmp_path):
    """`cargo test --test parity` on a parity file holding `entries`."""
    path = tmp_path / "parity-variant.json"
    path.write_text(json.dumps(entries), encoding="utf-8")
    return cargo(crate, "test", "--test", "parity", "--", "--show-output", bridge_path=REPO / "rust",
                 env={"DATABASE_URL": database.url, "BRIDGE_PARITY_FILE": str(path),
                      "BRIDGE_MEDIA_URL": settings.MEDIA_URL})


@pytest.mark.rust
def test_generated_crate_end_to_end(crate, migrated_database, tmp_path):
    rows = migrated_database.django("shell", "-c", "from tests.e2e.rows import load; load()")
    assert rows.returncode == 0, rows.stderr
    parity = tmp_path / "parity.json"
    written = migrated_database.django("orm_bridge", "parity", "--out", str(parity))
    assert written.returncode == 0, written.stderr
    entries = json.loads(parity.read_text(encoding="utf-8"))
    # shops: lon, lat, picture; products: label, tier; shapes: 3 Base rows (two of them under a Child)
    # shout, 2 Child whisper, 2 Account handle, 2 Token label, 2 Place longitude and latitude
    assert len(entries) == 5 * 3 + 8 * 2 + 3 + 2 + 2 + 2 + 2 * 2

    write_native_members(crate)
    add_to_impl(crate / "src/custom/shop/product.rs", 'fn tier(&self) -> String { "mine".into() }')
    for name in E2E:
        shutil.copy(PYTHON / f"tests/e2e/{name}.rs", crate / f"tests/{name}.rs")
    result = cargo(crate, "test", "--", "--show-output", bridge_path=REPO / "rust",
                   env={"DATABASE_URL": migrated_database.url, "BRIDGE_PARITY_FILE": str(parity),
                        "BRIDGE_MEDIA_URL": settings.MEDIA_URL})
    output = result.stdout + result.stderr
    assert result.returncode == 0, output
    assert "warning" not in result.stderr, result.stderr
    for name in ("smoke", "parity", *E2E):
        assert f"Running tests/{name}.rs" in result.stderr, result.stderr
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
    result = cargo(crate, "test", "--test", "parity", "--", "--show-output", bridge_path=REPO / "rust",
                   env={"DATABASE_URL": migrated_database.url})
    assert result.returncode == 0, result.stdout + result.stderr
    assert "parity: skipped (BRIDGE_PARITY_FILE is not set)" in result.stdout, result.stdout
