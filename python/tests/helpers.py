"""Lookups into a description and into the models, and Cargo for generated crates, shared by the tests."""

import os
import re
import subprocess
from pathlib import Path

from django.core.management import call_command

from django_orm_bridge import members_of, shared
from django_orm_bridge.targets import get_target
from django_orm_bridge.translate import translate
from tests.example.shop.models import Product


def model(desc, label):
    app, name = label.split(".")
    return next(m for m in desc["models"] if (m["app"], m["name"]) == (app, name))


def field(desc, label, name):
    return next(f for f in model(desc, label)["fields"] if f["name"] == name)


def relation(desc, label, name):
    return next(r for r in model(desc, label)["relations"] if r["name"] == name)


def member_desc(desc, label, name):
    return next(m for m in model(desc, label)["members"] if m["name"] == name)


def member(model_class, name):
    """The bridge `Member` called `name` of a Django model class."""
    return next(m for m in members_of(model_class) if m.name == name)


def tree_of(src_model, name):
    """The expression tree of the `@shared` member `name` of a Django model class."""
    return translate(member(src_model, name), src_model)


def tree(func, src_model=Product):
    """The tree of a function written in a test, read as a shared member of `src_model`."""
    return translate(shared(func).__orm_bridge__, src_model)


PYTHON = Path(__file__).resolve().parents[1]
REPO = PYTHON.parent


def add_to_impl(path, item):
    """Write `item` into the empty `impl <Model>Shared for Model {}` of a custom file."""
    text = path.read_text()
    found, n = re.subn(r"(impl \w+Shared for Model) \{\}", lambda m: f"{m[1]} {{\n    {item}\n}}", text, count=1)
    assert n == 1, f"no empty Shared impl in {path}"
    path.write_text(found)


# Cargo's arguments for the build of a generated crate with SeaORM.
SEAORM = ("--features", "seaorm")


# What the generated tests read from the environment: a Cargo run gets only those it is given, so a
# developer's own settings never change what a test runs.
TEST_ENVIRONMENT = ("DATABASE_URL", "BRIDGE_PARITY_FILE", "BRIDGE_ROWS_FILE", "BRIDGE_MEDIA_URL",
                    "BRIDGE_EXPRESSIONS_FILE", "BRIDGE_QUERIES_FILE", "BRIDGE_QUERY_ROWS_FILE")


def cargo(crate, *args, bridge_path, env=None, merged=False):
    """Run cargo in a generated crate; all generated crates share one target directory. With
    `merged`, stderr goes into stdout, in the order Cargo and the tests write them."""
    assert f'path = "{bridge_path}"' in (crate / "Cargo.toml").read_text(), "the crate must use this support crate"
    inherited = {k: v for k, v in os.environ.items() if k not in TEST_ENVIRONMENT}
    env = {**inherited, **(env or {}), "CARGO_TARGET_DIR": str(REPO / "target" / "generated")}
    return subprocess.run(["cargo", *args], cwd=crate, env=env, text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT if merged else subprocess.PIPE)


BRIDGE = f'{{ path = "{REPO / "rust"}" }}'


def generate(out, *args):
    """Generate the example project's crate into `out`, on this support crate."""
    call_command("orm_bridge", "generate", "--target", "rust", "--out", str(out), "--bridge-crate", BRIDGE, *args)


def render(desc):
    return get_target("rust").render(desc, crate_name="django_models", bridge_crate=BRIDGE)


def write_native_members(crate, shop="fn score(&self) -> f64 { 1.0 }"):
    """Write the native members of the example models into their custom files; `shop` is what
    goes into the impl of `shop.Shop`."""
    add_to_impl(crate / "src/custom/shop/shop.rs", shop)
    add_to_impl(crate / "src/custom/shapes/child.rs", 'fn shout(&self) -> String { "CHILD".into() }')
