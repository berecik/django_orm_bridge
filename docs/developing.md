# Developing

Working on django_orm_bridge itself: the layout, the tests and what they need, the example, the
generated `llms-full.txt`, adding a target, and releasing.

## Layout

- `python/`: the Django package (`django_orm_bridge/`: decorators, export, the translator, targets
  and their Django templates, the management command), its tests (`tests/`) and the test project
  (`tests/example/`).
- `rust/`: the support crate.
- `examples/library/`: the runnable example ([README](../examples/library/README.md)), checked by
  `python/tests/test_example_library.py`.
- `docs/`: one page per topic ([index](README.md)); `llms.txt` indexes them and `llms-full.txt`
  holds them all.
- `skills/` and `.claude-plugin/`: the Claude Code plugin.

## Adding a target

A target is a package `django_orm_bridge/targets/<name>/` whose module exposes `target`, an
instance of `django_orm_bridge.targets.Target`: its `render(description, crate_name,
bridge_crate)` returns a `django_orm_bridge.generate.Rendered` (files rewritten every run, and
files created once). Its templates live in `django_orm_bridge/templates/orm_bridge/<name>/`, and a
project overrides one by putting a template of the same name in its own templates. `generate
--target <name>` then works with the same two-file rule.

## Tests

```sh
docker compose up -d db                     # throw-away PostGIS on 127.0.0.1:5444
cd python && uv run pytest -W error         # -m "not rust" skips the tests that run Cargo
cd rust && cargo test --no-default-features && cargo test --features seaorm
cd rust && cargo test --doc --no-default-features && cargo test --doc --features seaorm
cd rust && cargo clippy --all-targets --features seaorm -- -D warnings
cd rust && cargo clippy --all-targets --no-default-features -- -D warnings
cd rust && cargo check --target wasm32-unknown-unknown --no-default-features
cd rust && cargo fmt --check && RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
cd rust && cargo +1.94 test --no-default-features     # the floor (rustup toolchain install 1.94)
```

The test project (`python/tests/example/`) reads its database from `BRIDGE_DB_HOST`,
`BRIDGE_DB_PORT`, `BRIDGE_DB_NAME`, `BRIDGE_DB_USER` and `BRIDGE_DB_PASSWORD`; the support crate's
tests from `BRIDGE_DATABASE_URL`. `tests/test_e2e.py` generates the test project's crate, fills a
fresh database through the Django ORM, writes the parity and rows files and runs the crate's
tests with `tests/e2e/*.rs` added, in three builds: plain (`cargo test`: the serde test and the
hand-written tests that need no database, among them the querysets of `tests/e2e/queries.py` on
`MemoryStore`), with `--features seaorm` against the database (smoke, parity, and every
`tests/e2e/*.rs`, the querysets on `SeaOrmStore` included), and `cargo check --target
wasm32-unknown-unknown` (needs `rustup target add wasm32-unknown-unknown`).
`tests/data/crate_0_1/` and `tests/data/crate_0_2/` are crates as 0.1.0 and 0.2.0 generated them,
which the tests upgrade.

`tests/test_example_library.py` (marked `rust`) keeps [`examples/library`](../examples/library/README.md)
true: `makemigrations --check`, `generate --check` on the committed crate, the committed
`rows.json` rebuilt byte for byte, the output of both programs compared with the example's README,
the generated crate's own tests, and its WebAssembly build, on a fresh database of its own
(`library_example_<random>`). After changing the example's models, regenerate as its README says.

## Documentation

One page per topic in `docs/`, indexed by [docs/README.md](README.md) and by `llms.txt` (raw GitHub
URLs, for tools). `llms-full.txt` is the README and every page in the index's order, written by
`python/scripts/build_llms_full.py`; after editing the README or a page, run

```sh
python3 python/scripts/build_llms_full.py        # standard library only; rewrites llms-full.txt
```

`python/tests/test_docs.py` fails when `llms-full.txt` is not what the script writes, when a page
is missing from the index, `llms.txt` or `llms-full.txt`, and when a relative link in `README.md`,
`AGENTS.md`, `llms.txt` or `docs/*.md` points to a file or heading that does not exist.

## Releasing

Tag `vX.Y.Z` on `main` (the version in `python/pyproject.toml`, `rust/Cargo.toml`,
`.claude-plugin/plugin.json`, `.claude-plugin/marketplace.json` and the skill): the tag's pipeline runs every test job and then `publish_pypi`,
which checks that the tag matches `python/pyproject.toml`, builds with `uv build` and publishes to
PyPI by Trusted Publishing (an OIDC token exchanged for a short-lived upload token; no stored
secret). The job runs only for a protected tag whose commit is on `main` (it fails otherwise), in
the deployment environment `pypi`. Set up once: protect the `v*` tags in GitLab (Settings →
Repository → Protected tags, Maintainers only), protect the environment `pypi` (Settings →
Deployments → Environments), and configure PyPI's trusted publisher with namespace
`marysia-app/cityexplorer`, project `django_orm_bridge`, pipeline file `.gitlab-ci.yml` and
environment `pypi`. The crate is published with `cargo publish` from the tag, in `rust/`.
