# Contributing

Issues and pull requests are welcome on
[GitHub](https://github.com/berecik/django_orm_bridge). The project is developed on GitLab and
mirrored to GitHub; a pull request opened on GitHub is applied there by a maintainer and comes
back with the next mirror push.

## Before you start

- Read [AGENTS.md](AGENTS.md): it is the short version of how the code base works, for people
  and for coding agents alike.
- For a change of behaviour, open an issue first and say what Django does in that case. The
  rule of the project is that Rust gives what Django gives, or refuses.

## Setting up and testing

```sh
docker compose up -d db                     # throw-away PostGIS on 127.0.0.1:5444
cd python && uv run pytest -W error         # -m "not rust" skips the tests that run Cargo
cd rust && cargo test --no-default-features && cargo test --features seaorm
cd rust && cargo clippy --all-targets --features seaorm -- -D warnings
cd rust && cargo check --target wasm32-unknown-unknown --no-default-features
```

The full list of checks, and what each test needs, is in [docs/developing.md](docs/developing.md).

## What a change needs

- **A proof against Django** for anything that changes generated code or a store: the
  end-to-end test generates a crate from the example project and compares it with Django's own
  results. A test of rendered text alone is not enough.
- **No approximation.** What cannot be carried over exactly is refused with a message that
  names the model, the member, the line and what to do.
- **The plain build stays database-free** and compiles for WASM; SeaORM stays behind the
  `seaorm` feature.
- **The supported floors hold**: Python 3.13, Django 5.2, Rust 1.94.
- An entry in [CHANGELOG.md](CHANGELOG.md), and the page of [docs/](docs/README.md) it touches;
  then `python3 python/scripts/build_llms_full.py` to rewrite `llms-full.txt` (a test fails when
  it is not current, or when a link between the docs breaks).
- When the example's models or the generated code change, regenerate
  [examples/library](examples/library/README.md) as its README says: its test compares the
  committed crate, rows and program output.
