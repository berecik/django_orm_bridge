# django_orm_bridge documentation

One page per topic; each starts with a two-line summary and can be read alone. The project's
overview is the [README](../README.md); a complete, tested program is
[`examples/library`](../examples/library/README.md). A complete application in three layers
(Django, a Rust service, a React and a Flutter front) is
[family_todo](https://github.com/berecik/family_todo)
([README, "Example application"](../README.md#example-application)).

| Page | What it covers |
|---|---|
| [quickstart.md](quickstart.md) | From a Django project to Rust that queries its models like Django, in eight steps |
| [layers.md](layers.md) | The three layers of an application (Django, the Rust service, a front), what is written once in each, and what is still hand-written on a front |
| [generated-crate.md](generated-crate.md) | The crate `generate` writes: files, the plain and `seaorm` builds, the two-file rule, WebAssembly, the interface, metadata and field handles |
| [json-form.md](json-form.md) | How a model serialises: Django's own text for every field kind |
| [decorators.md](decorators.md) | `@shared` (the accepted Python subset and every refusal), `@expression`, `rust="native"` |
| [shared-model.md](shared-model.md) | `SharedModel`: the shared interface in Python (`Model.shared`, `shared_view`), the system checks, the interface's table |
| [queries.md](queries.md) | `Query<M>`: every lookup, Django's rules, the store contract, limits, lookups across relations, the JSON form |
| [django-interface.md](django-interface.md) | `Model::objects(&store)`, querysets, relation accessors, `save`/`delete`, `New`/`Changes`, errors |
| [stores.md](stores.md) | The `Store` trait and its contract, `MemoryStore`, `SeaOrmStore`, known limits, planned additions |
| [remote.md](remote.md) | The data API: `RemoteStore`, `serve` and the `Policy`; the protocol with every message, limits, security rules, transports |
| [writes.md](writes.md) | Django's write-time defaults, `auto_now` and `on_delete` in the generated SeaORM functions |
| [schema-check.md](schema-check.md) | `ensure_schema`: refuse a database whose migrations differ from the crate's |
| [types-and-settings.md](types-and-settings.md) | The Rust type of each Django field, and the `ORM_BRIDGE` setting |
| [generated-tests.md](generated-tests.md) | The crate's `serde`, `smoke` and `parity` tests and the files they read |
| [differences-from-django.md](differences-from-django.md) | Where Rust differs from Django or refuses what Django accepts |
| [cookbook.md](cookbook.md) | Recipes: add a member, query from Rust, choose a store, fix a failing check, upgrade |
| [upgrading.md](upgrading.md) | Upgrading from 0.5.0, 0.4, 0.3, 0.2 and 0.1, step by step |
| [roadmap.md](roadmap.md) | What is known to be missing and where it is planned: the data API's requests for 0.6 |
| [commands.md](commands.md) | Every `orm_bridge` action and option (`export`, `generate`, `parity`, `explain`, `--format json`), with output |
| [for-agents.md](for-agents.md) | For coding agents: the rules, the checks before done, how to read a refusal |
| [developing.md](developing.md) | Working on the tool: layout, tests, the example, `llms-full.txt`, adding a target, releasing |

For tools: [`llms.txt`](../llms.txt) lists these pages with raw URLs, and
[`llms-full.txt`](../llms-full.txt) holds the README and every page in this order in one file.
