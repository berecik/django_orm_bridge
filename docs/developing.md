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
cd rust && cargo test --features remote && cargo test --features seaorm,remote-tokio
cd rust && cargo test --doc --no-default-features && cargo test --doc --features seaorm,remote
cd rust && cargo clippy --all-targets --features seaorm,remote-tokio -- -D warnings
cd rust && cargo clippy --all-targets --no-default-features -- -D warnings
cd rust && cargo check --target wasm32-unknown-unknown --no-default-features
cd rust && cargo check --target wasm32-unknown-unknown --features remote
cd rust && cargo clippy --target wasm32-unknown-unknown --features remote-web --example browser -- -D warnings
cd rust && cargo fmt --check && RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features
cd rust && cargo +1.94 test --no-default-features     # the floor (rustup toolchain install 1.94)
cd rust/tests/web && npm install && DATABASE_URL=... node run.mjs   # remote-web in a real browser (below)
```

The data API's tests are `rust/tests/remote_*.rs`: the protocol, the client, the dispatcher, the
policy, `serve` and the cascade on a `MemoryStore` over the loopback (with `seaorm`, on the
database too), a WebSocket on localhost (`remote-tokio`), the axum adapter of
[remote.md](remote.md) (`remote_axum.rs`; axum is a native dev-dependency only), the worked
example of the policy (`remote_family.rs`), and `remote_docs.rs`, which reads `docs/remote.md` and
checks every message on it against the protocol. `rust/examples/browser.rs` is the page's browser
front; it builds only for wasm32. The dev-dependencies are native-only, so nothing of Tokio's
`net` reaches a wasm32 build. The fixes of 0.5.1 each have a file: `remote_null.rs` (a `null` for
a NOT NULL field), `remote_auto_fields.rs` (a stale row's `auto_now` fields), `remote_websocket.rs`
(close frames and codes, subprotocols, on localhost; a 0.5.0 peer played by the WebSocket library
read as 0.5.0's transport read it) and `remote_stack.rs` (640 calls in one async function on a
2 MiB stack).

**The browser proof** (`rust/tests/web/`, run by hand: the CI images have no browser). `run.mjs`
builds `front/` (a crate of its own: the example's generated models on a `RemoteStore` over
`remote::web`) for wasm32, binds it with the `wasm-bindgen` command of the release the front is
locked to (installed on the first run into `rust/tests/web/.tools/`, nowhere else), starts the
example's data API server on a free port and a page on another, and drives a headless browser
through `playwright-core` (Google Chrome as installed, no browser is downloaded;
`BROWSER_CHANNEL` or `BROWSER_PATH` for another Chromium). The page opens the WebSocket with
subprotocols, runs a query, an insert and two refusals, sends a request over the limit and reads
the close code 1009, is refused with a wrong token, and opens a store on a socket it made
itself; the script compares the lines with what it expects and exits 1 otherwise. It needs the
example's database ([its README](../examples/library/README.md): `createdb`, `migrate`,
`loaddata library`) in `DATABASE_URL`.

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
true, on a fresh database of its own (`library_example_<random>`): `makemigrations --check`;
`generate --check` on the committed crate (skipped on a Django release other than the one the
crate was generated with, whose `@expression` SQL differs); the committed `rows.json` rebuilt
byte for byte; the output of `app/`'s `offline` and `postgres` compared with the example's README, and of
the data API's `server` and `client` (feature `remote` of `app/`; the server on a free port of
this machine, the client over a real WebSocket, the server stopped by its process id) with the
README, the quick start's `offline/` and `postgres/` with `docs/quickstart.md` and the README (built with
`--config 'patch.crates-io.django_orm_bridge.path=...'`, so `"0.5"` resolves to this repository's
crate); the generated crate's own tests, and the WebAssembly builds. `tests/test_docs.py` checks
that every block marked `<!-- file: <path> -->` in the README and `docs/` is that file. After
changing the example's models, regenerate as its README says. A block marked
`<!-- from: <path> -->` is whole lines of that file, in one piece (the README, `docs/`, the
example's README and the skill): docs show code that is compiled and run.

The CI runs the tests on the newest releases (`python`, `end_to_end`, `rust`) and on the floors:
`python_floor` (Python 3.13, Django 5.2, without Cargo), `end_to_end_floor` (the same with the
`rust`-marked tests) and `rust_floor` (Rust 1.94). `rust` and `rust_floor` build the support
crate's features one by one (none, `seaorm`, `remote`, `seaorm,remote-tokio`) and check the
wasm32 builds (none, `remote`, and the browser front with `remote-web`); `end_to_end` and
`end_to_end_floor` run the example's data API server and client.

**What generated code may use.** Generated code calls the support crate's public API and its
hidden module `__private` (the Python semantics of translated members, write-time values, the
bookkeeping of a delete). Within a minor version (0.5.x), the support crate keeps everything that
code generated by that minor version uses, `__private` included: a crate generated by 0.5.0 builds
against every 0.5.y. The generator refuses a crate whose `Cargo.toml` asks crates.io for an older
minor version (`targets/rust/upgrade.py`, `SUPPORT_MINOR`).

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

Before tagging: set the version in `python/pyproject.toml`, `rust/Cargo.toml`,
`.claude-plugin/plugin.json`, `.claude-plugin/marketplace.json` and the skill's frontmatter; in
`CHANGELOG.md`, date the release's heading and point its compare link at the new tag
(`compare/vA.B.C...vX.Y.Z`); run `uv lock` in `python/` and `cargo update -p django_orm_bridge` in
`rust/`, `examples/library/app/` and `rust/tests/web/front/`.

Tag `vX.Y.Z` on `main`. The tag's pipeline runs every test job, then `build_package` and
`publish_pypi`:

- `build_package` checks that the tagged commit is on `main` and that the tag is `v` + the
  version in both `python/pyproject.toml` and `rust/Cargo.toml`, builds the sdist and the wheel
  with `uv build` (the backend pinned in `pyproject.toml`) and keeps them as artifacts. It has no
  ID token.
- `publish_pypi` takes those artifacts and publishes them to PyPI by Trusted Publishing (an OIDC
  token exchanged for a short-lived upload token; no stored secret). It builds and installs
  nothing, and runs in the deployment environment `pypi`.

Both run only for a protected tag. Set up once: protect the `v*` tags in GitLab (Settings →
Repository → Protected tags, Maintainers only), protect the environment `pypi` (Settings →
Deployments → Environments), and configure PyPI's trusted publisher with your GitLab namespace
and project, the pipeline file `.gitlab-ci.yml` and the environment `pypi`. The crate is
published by hand with `cargo publish` from the tag, in `rust/`.
