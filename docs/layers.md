# The three layers of an application

Django holds the models, the Rust service serves them, and a front uses them: what is written
once in each layer, what 0.5 gives, and what is still written by hand on a front.

## The layers

```text
 Django (the schema)          Rust service                       Front (web, mobile)
 ───────────────────          ────────────                       ───────────────────
 models.py                    generated crate (models_rs/)       the same generated crate,
   fields, Meta.ordering   ─▶   Model, New, Changes, fields::  ─▶  plain build (WASM, mobile)
   @shared, @expression         <Model>Shared members            RemoteStore ◀── WebSocket ──┐
   secret fields                remote::Models, SCHEMA           one provider crate:          │
 migrations                   serve(transport, &store,             the app's functions,       │
   (the database's schema)      &Models, &policy, ctx, limits)     written once on Store      │
                              Policy: who may do what            bindings to each front       │
                              SeaOrmStore ── PostgreSQL          (wasm-bindgen, Flutter)      │
                                    ▲                                                         │
                                    └─────────────────── protocol 1 (JSON) ───────────────────┘
```

## What is written once, in each layer

**Django**: the models, and nothing about them elsewhere.

- Fields, relations, `Meta.ordering`, and the migrations: the only schema
  ([generated-crate.md](generated-crate.md)).
- Model logic that every layer needs: `@shared` members, translated to Rust, and `@expression`
  members, compiled to SQL ([decorators.md](decorators.md)).
- Which fields never leave the service: secret fields
  ([types-and-settings.md](types-and-settings.md#secret-fields)).

**The Rust service**: the generated crate, `serve`, and the application's own rules.

- The crate is generated (`orm_bridge generate`) and regenerated after each model change; its
  `--check` mode says when it is stale.
- `serve(transport, &store, &Models, &policy, ctx, limits)` answers the protocol for one
  connection ([remote.md](remote.md)). The dispatcher (`Models`) is generated; nothing per model
  is written by hand.
- Written by hand: the `Policy` (who may read and write what), the authentication on the
  WebSocket's upgrade, and the endpoints that are not data (login, sending a mail).
- In [family_todo](https://github.com/berecik/family_todo): the upgrade and `serve` are
  [`api/src/data.rs`](https://github.com/berecik/family_todo/blob/main/api/src/data.rs), the
  `Policy` is
  [`api/src/policy.rs`](https://github.com/berecik/family_todo/blob/main/api/src/policy.rs).

**The front**: one provider crate on the same generated crate, plain build.

- `RemoteStore` is a `Store`: querysets, relation accessors and `@shared` members that take the
  store run on it as on the service. The front writes no endpoint table and no JSON parsing.
- The app's functions are written once, in Rust, against `Store` (so a test runs them on a
  `MemoryStore`), and exported to each front: to the browser through wasm-bindgen, to Flutter
  through flutter_rust_bridge.
- A row read from the service has no secret field: it is not in its JSON form.
- In [family_todo](https://github.com/berecik/family_todo): the provider crate is
  [`front/provider`](https://github.com/berecik/family_todo/tree/main/front/provider) (the
  `RemoteStore` in `src/remote.rs`, the connection in `src/connect.rs`), used by the React app
  (`front/web`) and the Flutter app (`front/mobile`).

## What 0.5 gives, and what is planned

0.5 gives: the generated crate (as in 0.4), `RemoteStore`, `serve`, `Policy`, the WebSocket
transports for Tokio and the browser, and `FieldMeta::max_length` for a front's forms.

0.6 is planned to add: `dart` and `typescript` targets (types and bindings generated from the same
description, so a front does not repeat the models), and a provider scaffold (a generated
provider crate with its bindings).

## Still written by hand on a front, per model

From building the family to-do app's fronts (web and Flutter) on 0.4: what each front repeated per
model, and where it goes.

| Written by hand | Why | Where it goes |
|---|---|---|
| A view struct per model, repeating every field, with the member values as extra fields | The binding generators need their derives on the type, and a member is a method | 0.6: generated types (`dart`, `typescript`) |
| Which members a view carries, per model | Nothing says which members a front shows | open |
| Joining rows with their `@expression` values | There is no generated "row with its member values" | open |
| `New { ... }` with every optional field spelled `None` | `New` has no `Default` (its required fields have none) and no builder | open |
| A partial row (a user's id and names) | Stores read and write whole rows; there is no partial form | open |
| A wrapper per provider function in each front (hooks, notifiers) | Thin, but one line per function, per front | 0.6: the provider scaffold |
| Formatting generated values (counts, dates), and the look, per front | Presentation | stays the front's |
| Test doubles, one per front | Each re-makes rows for its tests | open |
| The endpoint table per model and the walk of the endpoints to sync | A front had no store of the service's rows | **gone with 0.5**: `RemoteStore` |
| A data rule written twice (an `order_by` standing in for a missing `Meta.ordering`) | Nothing warns | put it in `Meta.ordering` |
| The list of a model's `@shared` members, for a drift test | `BridgeModel` lists `@expression` members only | open |

For the library, the same work found:

- **"Not authenticated"**: `StoreError` has none. In 0.5 a front tells a refused session by
  connecting again: the upgrade is refused (HTTP 401) before a `RemoteStore` exists
  ([remote.md](remote.md#authentication-and-sessions)).
- **A store per session**: a front that changes users must not keep the previous user's
  `RemoteStore` (or rows read through it) for the next one. Open a new store per session, drop
  the old one, and drop any answer that arrives for the old session.
- **A form's limits**: `FieldMeta::max_length` (0.5). Choices are not carried yet.
