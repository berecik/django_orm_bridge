# The data API

A front holds a `RemoteStore` and uses the generated models on it as the service does; the
service answers through `serve`, under a `Policy` that allows nothing by default.

This page covers the features, the protocol with the JSON of every message, the handshake, the
policy with a worked example, how writes and deletes are checked, the limits, what crosses the
wire in an error, the security rules, the transports, and what `RemoteStore` does not do. The
support crate's rustdoc (module `django_orm_bridge::remote`) has the same in full.

## What it is

- **One protocol**, number 1: JSON text messages whose operations are the methods of `Store`
  (`get`, `list`, `count`, `insert`, `update`, `save`, `delete`, `update_where`, `delete_where`,
  `expression_values`), the model named by its label (`"library.Book"`).
- **The client**, `RemoteStore`: a `Store` whose rows are in a service. Querysets, relation
  accessors and `@shared` members that take the store run on it unchanged.
- **The server**, `serve(transport, &store, &models, &policy, ctx, limits)`: one connection. It
  plans each request with the `Policy` for the caller `ctx`, carries it out on `store` (a
  `SeaOrmStore` in practice) through the generated dispatcher `models`, and answers.
- **The generated dispatcher**: `src/remote.rs` of the generated crate, behind its feature
  `remote`. It has `Models` (what `serve` takes), `SCHEMA` (the hash the handshake compares) and
  `models()`. Nothing per model is written by hand.

The features, all off by default:

| Feature | Of | What it adds |
|---|---|---|
| `remote` | support crate | the protocol, `Transport`, `transport::loopback()`, `RemoteStore`, `Dispatch`, `Policy`, `serve`. Plain Rust, no runtime, no SQL; builds for `wasm32-unknown-unknown` |
| `remote-tokio` | support crate | `remote::tokio`: WebSocket transports on Tokio (`connect`, `accept`, `accept_with`, `WebSocket::from_stream`) |
| `remote-web` | support crate | `remote::web::connect`: the browser's WebSocket, on `wasm32` |
| `remote` | generated crate | `src/remote.rs`; turns on the support crate's `remote` |
| `remote-tokio`, `remote-web` | generated crate | forward to the support crate's (a new `Cargo.toml` has them; [upgrading.md](upgrading.md#upgrading-from-04) for an old one) |

A complete server and client are in [`examples/library`](../examples/library/README.md#the-data-api-a-server-and-a-client),
run by the test suite. An application on the data API is
[family_todo](https://github.com/berecik/family_todo): the service's upgrade (the token checked,
limits per user and per connection) and `serve` in
[`api/src/data.rs`](https://github.com/berecik/family_todo/blob/main/api/src/data.rs), its
`Policy` in [`api/src/policy.rs`](https://github.com/berecik/family_todo/blob/main/api/src/policy.rs),
and the fronts' `RemoteStore` in one provider crate,
[`front/provider`](https://github.com/berecik/family_todo/tree/main/front/provider).

## The handshake

The client's first message is `hello`: its protocol and the schema hash of its generated crate.
The server answers `welcome` when both match its own, and `refused` otherwise, then closes.

The generated crate has two hashes; the handshake compares the first:

- `<crate>::remote::SCHEMA`: a sha256 of the description the crate was generated from, in its
  canonical JSON form (the models, fields, relations, `@shared` and `@expression` members with
  their trees and SQL, secret markings, `Meta.ordering`, the migrations, the description's
  format number) and of the support crate's minor version (`0.5`; a patch release of the
  generator does not change it). It changes whenever the generated code's meaning does, also
  without a migration: a changed member, another `ORM_BRIDGE` setting, another minor version.
  A front and a service generated otherwise refuse each other.
- **The service and its fronts use the same generated crate**: one generation, shared, not two
  generations of the same models. The `@expression` SQL is part of the description, and
  Django releases write it differently (quoting, aliases), so two generations by different
  Django versions have different hashes even from the same models and migrations.
- `<crate>::remote::MIGRATIONS` (`SCHEMA_VERSION.hash`): the hash of the migrations' names, which
  `ensure_schema` compares with the database the service runs on.

- Another protocol: `this server speaks protocol 1, the client protocol 2`.
- Another schema: `schema mismatch: the server's models are schema <a>, the client's schema <b>;
  regenerate the client's crate from the service's models`.
- A first message that is not a `hello`: the server sends `closing` and closes.

Both sides learn the other's protocol and schema, so `RemoteStore::connect` returns
`StoreError::Refused` with both named. The client also checks an accepted welcome itself. Calls
made on a store before the welcome wait for it.

## The messages

Every message is one JSON object with one fixed form: keys in a fixed order, and an unknown
operation, an unknown key or a missing key is an error, never ignored. Rows, keys, `New` and
`Changes` are in the model's [JSON form](json-form.md), their keys in alphabetical order (the
order carries no meaning); a query is in its [JSON form](queries.md#the-json-form-of-a-query). A
secret field is never in any of them.

The lines below are checked by `rust/tests/remote_docs.rs`: each reads as a message of protocol 1
and is written back byte for byte, and every operation, answer and error kind has a line.

The handshake, and the server's last message before it closes a connection:

<!-- wire -->
```json
{"hello":{"protocol":1,"schema":"9f2c41d07b"}}
{"welcome":{"protocol":1,"schema":"9f2c41d07b"}}
{"refused":{"protocol":1,"schema":"9f2c41d07b","reason":"schema mismatch: the server's models are schema 9f2c41d07b, the client's schema 5e1a; regenerate the client's crate from the service's models"}}
{"closing":"a message of 2097152 bytes is over the limit of 1048576"}
```

A request is `{"id":<n>,"op":"<operation>",<its keys>}`. The id is the client's, unique among its
requests in flight; the response carries it back. Responses come in any order.

| `op` | Keys | Answer |
|---|---|---|
| `get` | `model`, `pk` | `{"row":<row or null>}` |
| `list` | `model`, `query` | `{"rows":[<row>...]}` |
| `count` | `model`, `query` | `{"count":<n>}` |
| `insert` | `model`, `new` | `{"row":<row as stored>}`, or `{"row":null}`: written, but not a row the caller may read |
| `update` | `model`, `pk`, `changes` | the same |
| `save` | `model`, `row` | the same |
| `delete` | `model`, `pk` | `{"deleted":{"total":<n>,"by_model":[["<label>",<n>]...]}}` |
| `update_where` | `model`, `query`, `changes` | `{"count":<rows changed that the caller may read>}` |
| `delete_where` | `model`, `query` | `{"deleted":...}` |
| `expression_values` | `model`, `name`, `pks` | `{"values":[[<pk>,<value>]...]}` |
| `subscribe` | `model`, `query` | reserved: refused in protocol 1 |
| `unsubscribe` | `subscription` | reserved: refused in protocol 1 |

<!-- wire -->
```json
{"id":1,"op":"get","model":"library.Book","pk":3}
{"id":2,"op":"list","model":"library.Book","query":{"filter":{"lookup":{"field":"price","op":"lt","value":"20.00"}},"order":[{"field":{"name":"published","desc":true}}],"limit":10}}
{"id":3,"op":"count","model":"library.Author","query":{"filter":{"via":{"relation":"books","cond":"all"}}}}
{"id":4,"op":"insert","model":"library.Book","new":{"author_id":2,"price":"14.50","title":"The Cyberiad"}}
{"id":5,"op":"update","model":"library.Book","pk":5,"changes":{"price":"15.00"}}
{"id":6,"op":"save","model":"library.Tag","row":{"id":1,"name":"sf"}}
{"id":7,"op":"delete","model":"library.Book","pk":5}
{"id":8,"op":"update_where","model":"library.Book","query":{"filter":{"lookup":{"field":"author_id","op":"exact","value":2}}},"changes":{"subtitle":null}}
{"id":9,"op":"delete_where","model":"library.Book","query":{"filter":{"lookup":{"field":"title","op":"startswith","value":"Draft"}}}}
{"id":10,"op":"expression_values","model":"library.Author","name":"book_count","pks":[1,2]}
{"id":11,"op":"subscribe","model":"library.Book","query":{}}
{"id":12,"op":"unsubscribe","subscription":1}
```

A response is `{"id":<n>,"ok":<answer>}` or `{"id":<n>,"error":<error>}`, exactly one of the two:

<!-- wire -->
```json
{"id":1,"ok":{"row":{"author_id":2,"id":3,"price":"11.00","published":"1961-06-01T00:00:00+00:00","subtitle":null,"title":"Solaris"}}}
{"id":1,"ok":{"row":null}}
{"id":2,"ok":{"rows":[{"author_id":2,"id":3,"price":"11.00","published":"1961-06-01T00:00:00+00:00","subtitle":null,"title":"Solaris"}]}}
{"id":3,"ok":{"count":2}}
{"id":7,"ok":{"deleted":{"total":1,"by_model":[["library.Book",1]]}}}
{"id":10,"ok":{"values":[[1,2],[2,2]]}}
```

An error is `{"kind":"<kind>",<its keys>}`, one kind per `StoreError` variant:

<!-- wire -->
```json
{"id":1,"error":{"kind":"does_not_exist","model":"library.Book"}}
{"id":1,"error":{"kind":"multiple_objects_returned","model":"library.Book","at_least":2}}
{"id":1,"error":{"kind":"backend","request":1}}
{"id":4,"error":{"kind":"conflict","request":4}}
{"id":4,"error":{"kind":"foreign_key","request":4}}
{"id":7,"error":{"kind":"refused","message":"library.Author: not allowed"}}
{"id":1,"error":{"kind":"unavailable","message":"the database is restarting"}}
{"id":1,"error":{"kind":"not_cached","model":"library.Book","what":"every row of library.Book"}}
{"id":5,"error":{"kind":"stale","model":"library.Book","pk":"5"}}
{"id":2,"error":{"kind":"query","error":{"kind":"unknown_field","model":"library.Book","name":"pages"}}}
```

The `query` kind carries a `QueryError` by its fields, a field's kind as its text (`"int32"`,
`"decimal(2)"`, `"geography(4326)"`):

<!-- wire -->
```json
{"id":2,"error":{"kind":"query","error":{"kind":"secret","model":"auth.User","field":"password"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"sliced","message":"Cannot filter a query once a slice has been taken."}}}
{"id":2,"error":{"kind":"query","error":{"kind":"unknown_relation","model":"library.Book","name":"reviews"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"unknown_member","model":"library.Book","name":"rating"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"op_not_for_kind","model":"library.Book","name":"price","op":"icontains","field_kind":"decimal(2)"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"bad_value","model":"library.Book","name":"price","op":"lt","value":"\"cheap\"","expected":"a decimal"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"null_value","model":"library.Book","name":"title","op":"exact"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"projected","model":"geo.Parcel","name":"shape","srid":2180}}}
{"id":2,"error":{"kind":"query","error":{"kind":"nested_via","model":"library.Author","relation":"books","inner":"tags"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"member_across_relation","model":"library.Author","relation":"books"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"empty_group","group":"or"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"ordering_not_carried","model":"library.Book","reason":"Meta.ordering names an expression"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"too_large","message":"more than 100000 values in an in list"}}}
{"id":2,"error":{"kind":"query","error":{"kind":"not_orderable","model":"library.Book","name":"cover","field_kind":"bytes"}}}
{"id":4,"error":{"kind":"query","error":{"kind":"bad_json","model":"library.Book","what":"missing field `title`"}}}
```

## What crosses the wire in an error

- **`backend`, `conflict`, `foreign_key`** carry only their kind and the request's id, never
  their text: a database driver's message may quote a statement, a row's value or a secret
  (`Key (email)=(ada@example.com) already exists`). The client reads them as
  `Backend("request 1 failed on the server")`,
  `Conflict("request 4: the database refused the write as a conflict, a unique constraint or a deadlock to retry (the server's message is left out)")`
  and the same text for a foreign key. `serve` keeps no log: the text is dropped. To see it,
  log the errors of the store you give `serve` (a wrapper of your own around it).
- **Every other text** (`refused`, `unavailable`, `not_cached`'s `what`, `stale`'s `pk`, a
  `query` error) quotes only the caller's own request: a label, a field, a lookup, a value the
  caller sent. Never a stored value, a value the server set (a default, a policy's narrowing),
  or a row the caller may not read.
- **A refusal never says whether a row exists**: `"<label>: not allowed"` is the same text for
  a missing row and a row outside the caller's rules.

A response whose answer does not read as the model's fails that one call with `Backend` (naming
the kind of value, never the value); the connection stays.

**A `null` for a field that is not nullable** (in the `changes` of an `update` or an
`update_where`, in the `new` of an `insert`, in the `row` of a `save`) is refused, `bad_json`
naming the model and the field (``"what":"Changes: null for `title`, which is not nullable"``),
and nothing is written. It is never read as "not given": a field not given is left out, which is
what a typed client sends. (0.5.0 answered such an `update` with `ok` and the row unchanged.)
Where `null` means something it is not refused:

- **the JSON value `null` of a JSON field** (a `JSONField()` that is not nullable holds it as any
  other JSON value): a row with `"meta":null` is saved, and reads back the same. In `Changes` and
  in `New` the generated types still read it as "not given", as in 0.5.0 (the update changes
  nothing, the insert takes the store's default): to set a JSON field to the JSON `null`, `save`
  the row;
- a field of a type the project maps itself (`FieldKind::Other`), whose JSON form may be `null`;
- a key the database assigns, where `null` asks for the next one.

A float that is not finite has no JSON form (`serde_json` writes `null`): it is refused like any
`null` for a float column, where 0.5.0 answered such `Changes` with `ok` and wrote nothing.

## The policy

`Policy<C>` says what a caller may do. `C` is what the application knows about the caller of a
connection (its user), given to `serve` as `ctx`. A policy is built once and is immutable
afterwards. It starts from `Policy::deny_all()`: a model, an operation, a relation step, an
`@expression` member or a field that no rule names is refused.

| Builder | What it allows |
|---|---|
| `.read::<M, _>(\|ctx\| -> Option<Q<M>>)` | reads of `M` (`get`, `list`, `count`, `expression_values`, and every relation step into `M`), narrowed by the condition. `None` refuses them to this caller; `Q::all()` is every row |
| `.insert::<M, _>(...)` | inserts of `M` (and a `save` of a new key): the stored row must meet the condition |
| `.update::<M, _>(...)` | `update`, `save` of a stored row, `update_where`: the row must meet the condition before and after |
| `.delete::<M, _>(...)` | `delete`, `delete_where`: the row must meet the condition before; for what a delete reaches, see [Deletes](#deletes-and-what-they-reach) |
| `.expression::<M>("name")` | the `@expression` member `name` of `M` in a condition, an ordering and `expression_values`. Panics when building the policy if `M` has no such member or the member reads a secret field |
| `.readonly_fields::<M>(["field", ...])` | nothing: the fields are the server's (the three rules below). Panics on a name `M` does not have |
| `.client_keys::<M>()` | an insert (or a `save` that inserts) of `M` with a key the caller chose, where the database assigns keys. By default it may not (below) |
| `.set_on_insert(FIELD, \|ctx\| value)` | nothing: the server's value of the field on insert (`created_by` from the caller), whatever the request says |
| `.max_rows(n)` | the most rows a `list` answers (default 1 000); a query with more is refused, never cut |
| `Policy::allow_all(&Models, models())` | every operation on every model and every member that reads no secret field. For tests, and for a caller the service trusts as itself |

Each rule is a closure of the caller (`Fn(&C) -> Option<Q<M, _>>`, `Send + Sync + 'static`
natively), run for each request. The condition is the server's own: it may name a secret field,
and it never leaves the process.

**Fields the server owns**, three rules (a typed client sends every field its `New` holds
plainly, a required `created_by` included, and every field in a `save`):

- `set_on_insert` **forces** the value on an insert and on a `save` that inserts: whatever the
  request says is replaced by the server's, never refused; the insert rule is then checked on
  the stored row.
- On an update (`Changes`, `update_where`, a `save` onto a stored row) a read-only field or a
  field set on insert may be named with its stored value, which is accepted, but not changed:
  `<label>.<field>: not allowed`. Only on a row the caller may read: on one it may update but not
  read, naming such a field is refused whatever its value, with the same answer after the same
  store calls, so the stored value cannot be guessed.
- On an insert a read-only field without `set_on_insert` is the store's: a request may leave it
  out (or send null), and the store's default applies; naming a value is refused.

**Keys.** Where the database assigns a model's key (an `AutoField`, `BigAutoField`), a request
may not choose it: an insert naming the key, and a `save` that does not update a row within the
update rule, are refused, `<label>: the key is assigned by the service`, whether the key is taken
or not. A key chosen ahead of the sequence would make other callers' inserts fail (PostgreSQL
does not advance the sequence for an explicit key). A typed client inserts with `id: None`.
`.client_keys::<M>()` allows chosen keys for `M` (keys made offline). A key the database does
not assign (a UUID primary key) is the client's anyway.

### A worked example: a member reads and writes the rows of their families

A family to-do app has `Family`, `Membership` (a user in a family), `TodoList` (in one family)
and `Todo` (in one list). A member reads and writes the rows of their families, and nothing
else. The caller is the user of the connection and the families they are in, read from
`Membership` when the connection is opened:

<!-- from: rust/tests/remote_family.rs -->
```rust
/// The caller of a connection: the user the session belongs to, and the families they are a
/// member of (read from `Membership` when the connection is opened).
struct Member {
    user: i64,
    families: Vec<i64>,
}

/// A member reads and writes the rows of their families, and nothing else.
fn policy() -> Policy<Member> {
    let families = |m: &Member| m.families.clone();
    Policy::deny_all()
        // the families themselves, and who is in them: read only
        .read::<Family, _>(move |m| Some(family::ID.is_in(families(m))))
        .read::<Membership, _>(move |m| Some(membership::FAMILY_ID.is_in(families(m))))
        // the lists of their families: read, write, delete (with their todos)
        .read::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .insert::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .update::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .delete::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .expression::<TodoList>("open_count")
        // the todos of those lists: one relation away
        .read::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        .insert::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        .update::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        .delete::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        // who created a todo is the server's to say
        .set_on_insert(todo::CREATED_BY_ID, |m| Some(m.user))
}
```

The keys are the database's (`AutoField`s): no rule is needed for them, as a client may not
choose one unless the policy says `client_keys`.

What each part does, each proven by a test in the same file:

- **`read`**: Ada (family 1) lists her todos and gets those of family 1 only. A `get` of a todo
  of another family answers `None`, as a missing row. Her own condition (`done = false`) is
  ANDed with the narrowing, never put in its place.
- **`insert`**: a todo inserted into another family's list is stored, checked, found outside
  the rule, undone, and refused: `todos.Todo: not allowed`.
- **`update`**: moving her todo to another family's list is undone and refused the same way. A
  change of another family's todo is `DoesNotExist`, as for a missing row.
- **`delete`**: deleting her list deletes its two todos too, because they are within the todos'
  delete rule. Deleting another family's list deletes nothing (`total: 0`), as for a missing row.
- **`set_on_insert`**: a new todo gets `created_by_id` = her user, whatever the request says. An
  update may send it unchanged; changing it is refused: `todos.Todo.created_by_id: not allowed`.
- **No rule**: renaming a family (no update rule), joining a family (no insert rule on
  `Membership`), deleting a membership: each `<label>: not allowed`.
- **A narrowing that crosses a relation** (the todos' rule goes through `list`) composes: "the
  lists with an open todo" (`TodoList` filtered by `TODOS.via(...)`) gets the todos' rule inside
  the step, and counts only the todos she may read. The store evaluates it in the same query; a
  family with 150 000 todos answers as one with three.

The caller is built per connection, so a membership that changes while a connection is open is
seen on the next connection. To see it at once, end the connection (below, "Authentication").

### What the policy does to a request

`Policy::apply(&ctx, op)` is the pure part, with no store. It gives the `Planned` operation:

- **Reads** are narrowed: the read rule's condition is ANDed in front of the caller's.
- **Inside every relation step** (`via`) into a model `T`, `T`'s read rule is ANDed too. A
  condition is an oracle: counting authors by their books tells about the books. A step into a
  model with no read rule for this caller is refused. When `T`'s rule itself crosses a relation,
  the step holds a step, which the store evaluates in the same query (a nested `EXISTS` on
  `SeaOrmStore`): no row is fetched to compose it, and no count of rows limits it. A request
  crosses one relation per step and a rule one, so the reach is two relations
  (`Todo → TodoList → Family`); a rule that would need more puts what it needs in `ctx` (the
  worked example's family ids). Each model's rule is built once per request.
- **The relation steps of one request** are bounded, the policy's included
  (`Limits::relation_steps`, default 16; a step into a model whose rule crosses a relation counts
  two): a request with more is refused before any store call, `more than 16 relation steps in
  one request, the policy's narrowings included`. A query within the size limits that is over
  them once the narrowings are in is refused alike, the text saying the narrowings count.
- **An `@expression` member** is computed in the database over rows the caller may not see (a
  count of related rows), so a condition, an ordering or `expression_values` on one is refused
  unless `.expression` names it. `expression_values` answers only the rows within the read rule.
- **A `list`** asks the store for one row more than `max_rows`, so a larger answer is seen and
  refused (`more than 1000 rows: slice the query`), never cut.
- **Writes** carry the conditions the stored rows must meet; `serve` checks them.

The query of a request is checked against the model before the policy sees it
(`RawQuery::validate`): an unknown field, a secret field and a query over the
[limits](queries.md#limits) are refused first.

## Writes, checked on the stored rows

`serve` runs every write in one atomic unit (`Store::atomic`: a transaction on `SeaOrmStore`; on
`MemoryStore` a journal of the unit's writes, undone on failure, panic or drop, every write
waiting while a unit is open; a unit nested in a unit is a savepoint on both) and checks the rows
as stored:

- **insert**: the row after the insert, with the store's defaults and the `set_on_insert`
  values, must meet the insert rule.
- **update**: the row must meet the update rule before (else `DoesNotExist`, as for a missing
  row) and after.
- **save**: whether it updates or inserts is decided in the unit, on the row locked
  (`SELECT ... FOR UPDATE` on `SeaOrmStore`): a stored row within the update rule is updated (its
  read-only and set-on-insert fields unchanged; a read-only `auto_now` or `auto_now_add` field
  ignored, below); otherwise, where the caller may choose the key
  (above), a new key is inserted, under the insert rule, by an `INSERT`, so a row committed with
  that key meanwhile is a conflict, never overwritten. A key taken by a row outside the update
  rule is refused: a key the caller chooses can tell whether it is taken, as a unique constraint
  does. Narrowing hides rows, not which keys are used.
- **update_where**: the rows matched within the update rule **and the read rule** (at most
  `max_rows`, else refused, nothing changed), locked in key order whatever the request's
  ordering (so two bulk writes wait for each other instead of deadlocking; the rows a delete
  reaches are locked the same way; a deadlock or serialization failure that still happens is
  `conflict`, to retry), must all meet the update rule after. A
  bulk write's condition selects only among the rows the caller may read, so it cannot probe the
  others; a caller with no read rule on the model may not use it.

The answer of a write shows the row only when the caller may read it, checked in the same unit
on the row written: otherwise `{"row":null}`, "written, but not a row this caller may read",
which `RemoteStore` reports as `StoreError::NotShown` (the write was made: do not retry it). An `update_where`
counts only the changed rows the caller may read (0 when the changes change nothing, as Django's
`update()` answers).
- **delete**, **delete_where**: below.

**A read-only field the store sets itself** (Django's `auto_now` and `auto_now_add`:
`FieldMeta::auto_now`, `FieldMeta::auto_now_add`, written by the generator since 0.5.1) is
ignored in a `save` onto a stored row: whatever the row says of it, the store is given the stored
value, and sets an `auto_now` one as on any save. So a row read before another writer's update,
which carries the `updated` it was read with, is saved (the last write wins, as Django's
`save()`), where 0.5.0 refused it as `"<label>.updated: not allowed"`. Accept or refuse still
tells nothing of a stored value: for such a field the answer does not depend on the value at all,
and every other read-only field is compared as before. Naming such a field in `Changes` is a
write of it and is refused as any read-only field's; a crate generated by 0.5.0 has no such
metadata and behaves as 0.5.0 until it is generated again.

A failed check undoes the whole unit and answers `"<label>: not allowed"`. A row outside the
update or delete rule is answered as a missing one after the same store calls as a missing row.
The store must implement `Store::atomic`; both stores of the crate do, and a store without it
refuses every write through `serve`.

## Deletes, and what they reach

A delete (and `delete_where`) first walks, inside the same atomic unit, every row its
`on_delete` rules reach, recursively, as the models' metadata describes them:

- **CASCADE**: each row reached must be within its model's delete rule.
- **SET_NULL, SET_DEFAULT**: each row reached must be within its model's update rule, before
  and after the delete, and the field must not be read-only or set on insert.
- **The link rows of a many-to-many** table Django created follow the rows they link, unless the
  policy names that table. An explicit `through=` model is a model like any other: it needs its
  own delete rule.
- **PROTECT, RESTRICT** stay the store's, as for any delete.

`delete_where` matches only rows within the delete rule and the read rule, as `update_where`.
One row outside refuses the whole request with the standard text, never naming the dependent
rows, and nothing is changed. The answer's `by_model` and `total` count, per model, only the
deleted rows within the caller's read rule (counted before the delete).
`delete_where` matches at most 100 000 rows (`MAX_IN`); more is refused. It deletes the rows it
listed and checked, and refuses a sliced query itself.

## Limits

| Limit | Default | Over it |
|---|---|---|
| `Limits::in_flight`: requests carried out at once on a connection, with the answers the peer has not taken yet | 32 | `serve` reads no more messages until an answer is taken: the transport's buffer fills and the client waits (back-pressure). Nothing is refused. The requests already started run to their end meanwhile: no unit waits on the peer |
| `Limits::send_timeout`: how long an answer waits for the peer to take it | 30 s | the connection is closed (`ServeError::SendTimeout`); its requests still running are cancelled and rolled back |
| `Limits::message_bytes`: the largest message | 1 MiB | `serve` sends `{"closing":"a message of <n> bytes is over the limit of <m>"}` and closes the connection with the close code 1009 and the same reason (`Transport::close_with`); the client's call fails with the reason in its text, and `RemoteStore::closed_with()` is 1009 (the driver reads on to the close frame, for at most 2 s) |
| `Limits::relation_steps`: relation steps in one request, the policy's narrowings included | 16 | refused before any store call (`QueryError::TooLarge`) |
| `Limits::hello_timeout`: how long `serve` waits for the hello | 30 s | `closing`, and the connection is closed (`ServeError::Timeout`) |
| `Limits::idle_timeout`: a connection with no message and no request running | none | `closing`, and the connection is closed (`ServeError::Timeout`) |
| `Policy::max_rows`: rows a `list` answers, rows an `update_where` changes | 1 000 | refused: `more than 1000 rows: slice the query` (`list`), `... narrow the query` (`update_where`) |
| query size (every store) | 1 000 condition nodes, depth 32, `in` ≤ 100 000 | `QueryError::TooLarge` |
| keys of one `expression_values` | 100 000 | `QueryError::TooLarge` |
| `RemoteStore` timeout per call | 30 s (`DEFAULT_TIMEOUT`) | `StoreError::Unavailable` |

Set them with `Limits::default().in_flight(64).message_bytes(4 << 20)` and
`policy.max_rows(5_000)`. When a connection ends, for any reason, its requests still running fail
at their next store call and their units are rolled back: no transaction stays open because of
what a peer does. `Limits::default().on_error(hook)` gives the operator every error of a request
whole (`fn(&ErrorEvent)`: the connection's number in this process, the request's id, the
`StoreError`), before it is reduced for the wire, an answer with no JSON form included: it may
hold a driver's text and row values, so log it and never send it to a client. `remote::tokio::accept_with(stream, limits)` bounds WebSocket frames at
twice `message_bytes`, so a message a little over the limit reaches `serve` (which closes with the
reason) and a much larger one is refused by the WebSocket before it is read whole. Pass the same
limits to both. Either way the peer is told in a close frame (1009, and 1003 for a binary frame)
and the connection ends by the closing handshake, not by a reset: the transport reads the rest of
a refused frame away (at most 16 MiB, for at most 5 seconds: `remote::tokio::DRAIN_BYTES`,
`CLOSE_WAIT`) so that a peer still sending can read the close frame; a longer frame is dropped. A request that does not parse is answered `refused` when it has an id; without
one, the connection is closed with `closing`.

## The security rules

- [ ] **Nothing is allowed by default.** Name each model, operation and member the caller needs.
- [ ] **Authenticate before `serve`**, on the upgrade request (a token, a cookie), and build the
  caller `ctx` from it. `serve` trusts `ctx`. A refused upgrade never reaches the protocol.
- [ ] **Narrow by the caller, not by the request**: a rule's condition comes from `ctx`, never
  from what the client sends.
- [ ] **Secret fields never leave and never enter**, whatever the policy: a query, an ordering
  or a write that names one is refused before the policy sees it, and an `@expression` that
  reads one is refused at export. Un-marking a field (`NOT_SECRET_FIELDS`) puts it on the wire.
- [ ] **Name an `@expression` member only when its value over all rows may be seen** by every
  caller who reads the model: it is computed in the database, over rows the caller may not read.
- [ ] **Fields the server decides** (`created_by`, an owner) are `set_on_insert` (forced on
  insert) or `readonly_fields` (unchanged on update), and the write rules check the rest on the
  stored rows. A write rule wider than the read rule writes rows whose content the answer does
  not show; bulk writes act only on rows the caller may read.
- [ ] **Keys the database assigns stay the service's**: leave `client_keys` off unless keys are
  made offline (a key chosen ahead of the sequence makes other callers' inserts fail). A key the
  caller chooses can tell whether it is taken.
- [ ] **Deletes reach other models**: give each model a delete reaches its own delete (CASCADE)
  or update (SET_NULL) rule, or the delete is refused.
- [ ] **Keep the limits**, or raise them knowingly: a client can ask for whole tables, flood
  requests, or send large messages.
- [ ] **Use `wss://`** outside one machine (below), and a token in a URL only if the server's
  logs do not keep URLs.
- [ ] **`Policy::allow_all`** only in tests and for a caller the service trusts as itself.
- [ ] **End a connection when its session ends** (below): `ctx` is fixed for the connection.

## Authentication and sessions

`serve` has no notion of a session: the caller is fixed for the connection. The application:

- checks the token or cookie on the WebSocket's upgrade request and refuses the upgrade (HTTP
  401) for an unknown caller. The client's `connect` then fails with a `TransportError`
  (`HTTP error: 401 Unauthorized`), before any `RemoteStore` exists;
- ends the connection when the session ends (expiry, logout, a changed password) by dropping
  the `serve` future (aborting its task, or a `select!` with the session's end). The client's
  calls then fail with `StoreError::Unavailable`, and its next `connect` gets the 401. To say
  why, close the WebSocket with a code of the application's own (4000 to 4999; 4401, say):
  `serve` owns the transport, so give it one that ends with the session (below).

There is no `StoreError` for "not authenticated" in 0.5. A front tells "logged out" from "the
network is down" by the close code, when the service sends one: after a call failed with
`Unavailable`, `store.closed_with()` is the close frame the service ended the connection with
(`close_code()`, `close_reason()`), and `None` when the connection was lost without one. Or by
connecting again: a 401 on the upgrade is the first, a connection error the second.

<!-- from: rust/examples/browser.rs -->
```rust
    /// Why the store's calls fail with `Unavailable`: the service ended the session (its own close
    /// code, here 4401: sign in again), or the connection was lost (open a new store later).
    pub fn session_ended(store: &RemoteStore) -> bool {
        let closed = store.closed_with();
        closed.and_then(|closed| closed.close_code()) == Some(4401)
    }
```

The service's side, from a test that runs it (`rust/tests/remote_websocket.rs`): a transport
around the WebSocket whose `recv` ends when the session does, after a close frame with the code.
`serve` then ends as when the client closed, and the front's `closed_with()` is 4401.

<!-- from: rust/tests/remote_websocket.rs -->
```rust
/// A transport that ends when the caller's session does, and says so with a close code: `serve`
/// owns the transport, so the session's end reaches the connection through it.
struct UntilSessionEnds<T> {
    inner: T,
    /// Set to true when the session ends (logout, expiry, a changed password).
    ended: tokio::sync::watch::Receiver<bool>,
}

impl<T: Transport> Transport for UntilSessionEnds<T> {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        self.inner.send(text).await
    }

    // cancel-safe as the transport inside is: the next message, or the session's end
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        let ended = async {
            let _ = self.ended.wait_for(|ended| *ended).await;
        };
        tokio::select! {
            message = self.inner.recv() => message,
            () = ended => {
                // the application's own code (4000 to 4999): the front signs in again
                self.inner.close_with(4401, "session ended").await;
                Ok(None)
            }
        }
    }

    async fn close(&mut self) {
        self.inner.close().await
    }

    async fn close_with(&mut self, code: u16, reason: &str) {
        self.inner.close_with(code, reason).await
    }

    fn closed_with(&self) -> Option<TransportError> {
        self.inner.closed_with()
    }
}
```

An application that must answer a frame itself, in front of `serve` (a limit of requests per
minute, say), reads the frame's id with `protocol::request_id(&text)`, the function `serve` uses:
`Some(id)` is answered with a `Response` of that id, `None` cannot be answered.

## The transports

A `Transport` carries text messages both ways, in order: `send(text)`, `recv() -> Option<text>`
(`None` when the other side closed), `close()` (default: nothing), `close_with(code, reason)`
(a close frame that says why; default: `close()`) and `closed_with()` (the close frame the peer
ended the connection with, as a `TransportError` carrying its code and reason; default: none). `recv` must be
cancel-safe: the client's driver drops a pending `recv` to send a request, so dropping its future
must lose no message (a channel's or a WebSocket stream's `next()` is). `transport::loopback()`
gives two transports joined in one process, for tests and for a client and a server in one
program.

### Tokio (feature `remote-tokio`)

`remote::tokio::connect(url, headers)` opens a client's WebSocket (`ws://`; for `wss://` enable a
TLS feature of `tokio-tungstenite` in the application, `rustls-tls-webpki-roots` say, which Cargo
unifies); `connect_with_protocols(url, headers, protocols)` also offers subprotocols, and the
WebSocket's `protocol()` is the one the server selected. The server must select one of them, as
for a browser: against a service that selects none (`accept`, any 0.5.0 service) the handshake
fails, `SubProtocol error: Server sent no subprotocol`. `accept(stream)` and
`accept_with(stream, limits)` upgrade an accepted `TcpStream` on the server. `WebSocket::from_stream` wraps a WebSocket the application opened itself, for
example to read the upgrade request's headers, as the example's server does:

<!-- from: examples/library/app/src/bin/server.rs -->
```rust
            let Ok(socket) =
                tokio_tungstenite::accept_hdr_async_with_config(stream, check, Some(config)).await
            else {
                return;
            };
            let Some(me) = found else { return };
            let transport = WebSocket::from_stream(socket);
            if let Err(error) = serve(transport, &*store, &Models, &*policy, me, limits).await {
                eprintln!("a connection ended: {error}");
            }
```

A native client:

<!-- from: examples/library/app/src/bin/client.rs -->
```rust
    let transport = connect(&url, [("Authorization", "Bearer lem")]).await?;
    let (store, driver) = RemoteStore::connect(transport, library_models::remote::SCHEMA).await?;
    tokio::spawn(driver);
```

The crate depends on no runtime: `RemoteStore::connect` (or `RemoteStore::new`) gives the store
and its `Driver`, the future that sends the requests and reads the answers. Spawn it on the
runtime you have. It ends when every clone of the store is dropped, or with the reason the
connection closed.

### The browser (feature `remote-web`, on wasm32)

A browser sets no headers on a WebSocket. The caller is a cookie (the service must then check
the `Origin` of the upgrade request), a token in the URL's query (`remote::web::connect(url)`;
servers and proxies log URLs), or a token among the subprotocols, the one field of the upgrade
request a page can set: `connect_with_protocols(url, &protocols)`, and `protocol()` for the one
the service selected. The service reads the token from `Sec-WebSocket-Protocol` and must select
one of the offered protocols (never the token), or the browser fails the connection; the example's
server does both. `from_socket(socket)` takes a `web_sys::WebSocket` the page made itself.

<!-- from: rust/examples/browser.rs -->
```rust
    /// A store whose rows are in the service at `url` (`wss://example.org/data?token=...`), for
    /// models of the schema hash `schema` (a generated crate's `remote::SCHEMA`).
    pub async fn open(url: &str, schema: &str) -> Result<RemoteStore, StoreError> {
        // a browser sets no headers on a WebSocket: the caller is a cookie, or a token in the URL
        let transport = django_orm_bridge::remote::web::connect(url)
            .await
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        let (store, driver) = RemoteStore::connect(transport, schema).await?;
        // when the connection closes, every call of the store fails with `Unavailable`
        wasm_bindgen_futures::spawn_local(async move {
            let _ = driver.await;
        });
        Ok(store)
    }

    /// The same, the caller named by a token that is neither in the URL nor a cookie: offered as a
    /// subprotocol beside the application's own (`app.v1`), which the service selects.
    pub async fn open_as(url: &str, token: &str, schema: &str) -> Result<RemoteStore, StoreError> {
        let offered = ["app.v1".to_owned(), format!("bearer.{token}")];
        let transport = django_orm_bridge::remote::web::connect_with_protocols(url, &offered)
            .await
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        if transport.protocol().as_deref() != Some("app.v1") {
            return Err(StoreError::Unavailable(
                "not this application's service".into(),
            ));
        }
        let (store, driver) = RemoteStore::connect(transport, schema).await?;
        wasm_bindgen_futures::spawn_local(async move {
            let _ = driver.await;
        });
        Ok(store)
    }
```

On the service, the token read from the subprotocols and one of them selected:

<!-- from: examples/library/app/src/bin/server.rs -->
```rust
                // a browser sets no header on a WebSocket: a front there offers the subprotocols
                // `library.v1` and `bearer.<token>`, and the server selects the first
                let offered = header("sec-websocket-protocol").unwrap_or_default();
                let mut offered = offered.split(',').map(str::trim);
                let token = header("authorization")
                    .and_then(|v| v.strip_prefix("Bearer "))
                    .or_else(|| offered.clone().find_map(|p| p.strip_prefix("bearer.")));
```

The transport runs in a real browser in `rust/tests/web/` ([developing.md](developing.md#tests)):
the example's models on a `RemoteStore` in headless Chrome, against the example's server.

### axum (no dependency of the crate)

A server on another WebSocket library adapts it in a few lines. With axum, the adapter and the
route, from a test that runs them (`rust/tests/remote_axum.rs`). `close_with` and the two close
frames in `recv` are what makes a refused frame end with a code (1009, 1003) instead of a reset;
an adapter without them still works, as in 0.5.0.

<!-- from: rust/tests/remote_axum.rs -->
```rust
/// axum's WebSocket as a `Transport`.
struct Axum(WebSocket);

impl Transport for Axum {
    async fn send(&mut self, text: String) -> Result<(), TransportError> {
        let sent = self.0.send(Message::Text(text.into())).await;
        sent.map_err(|e| TransportError::new(e.to_string()))
    }

    // cancel-safe: one `recv` of the socket per step
    async fn recv(&mut self) -> Result<Option<String>, TransportError> {
        loop {
            match self.0.recv().await {
                None | Some(Ok(Message::Close(_))) => return Ok(None),
                Some(Ok(Message::Text(text))) => return Ok(Some(text.to_string())),
                Some(Ok(Message::Binary(_))) => {
                    self.close_with(1003, "a binary message").await;
                    return Err(TransportError::new("a binary message"));
                }
                Some(Ok(_)) => continue, // ping, pong
                Some(Err(e)) => {
                    // a message over the WebSocket's own limit: the peer is told why
                    if e.to_string().contains("too long") {
                        self.close_with(1009, "message too large").await;
                    }
                    return Err(TransportError::new(e.to_string()));
                }
            }
        }
    }

    async fn close(&mut self) {
        let _ = self.0.send(Message::Close(None)).await;
    }

    // a close frame with the code (`serve`: 1009 for a message over its limit), then the peer's
    // own close, so the connection ends by the closing handshake
    async fn close_with(&mut self, code: u16, reason: &str) {
        let reason = reason.chars().take(100).collect::<String>().into();
        let frame = CloseFrame { code, reason };
        if self.0.send(Message::Close(Some(frame))).await.is_ok() {
            let closed = async { while let Some(Ok(_)) = self.0.recv().await {} };
            let _ = tokio::time::timeout(std::time::Duration::from_secs(5), closed).await;
        }
    }
}

/// `GET /data`: the caller is checked on the upgrade request, then served on the WebSocket.
async fn data(ws: WebSocketUpgrade, headers: HeaderMap, State(app): State<Arc<App>>) -> Response {
    let token = headers.get("authorization").and_then(|v| v.to_str().ok());
    let Some(caller) = token.and_then(|t| app.caller(t)) else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let limits = Limits::default();
    ws.max_message_size(2 * limits.message_bytes)
        .on_upgrade(move |socket| async move {
            let (store, policy) = (&app.store, &app.policy);
            let served = serve(Axum(socket), store, &Models, policy, caller, limits);
            if let Err(error) = served.await {
                eprintln!("a connection ended: {error}");
            }
        })
}
```

## What `RemoteStore` does not do

- **It does not limit its own requests in flight.** The server's limit (32) holds the rest back
  by not reading them; a call then waits, within its timeout.
- **A timed-out write may have been applied.** A call with no answer within its timeout fails
  with `Unavailable`, which does not say whether the server carried the write out. Read the row
  again before retrying. (Idempotency keys are planned.)
- **It does not reconnect.** A closed connection fails every waiting and every later call with
  `Unavailable`; make a new store.
- **No transactions across calls**: `Store::atomic` on a `RemoteStore` refuses. Each write is
  one atomic unit on the server.
- **No insert of a model with a secret field** (its `New` would carry the secret, or lack it):
  refused locally. `update`, `update_where` and `save` are refused only when they set a secret;
  `save` of a row read from the server (secret `None`) is sent without it, and the server keeps
  the stored one.
- **No cache**: every call is one round trip.
- **No subscriptions**: `subscribe` and `unsubscribe` are reserved, refused in protocol 1.
- **A field `New` holds plainly cannot be `readonly_fields` alone** for a typed client: its `New`
  always carries the field, which the server refuses on an insert. Make it `set_on_insert` (the
  server's value is forced), or let an insert rule check it (the example's server: the insert
  rule says `author_id` is the caller's).

A call on a closed connection, a server that sent `closing`, or a refused handshake fail with
the server's reason in the error's text.

## Known limits

What the first application on the data API asked for and 0.5 does not do; each changes the
policy, the limits or the wire, so it waits for 0.6 ([roadmap.md](roadmap.md)). Until then:

- **Hiding one field of a model from readers** (a nullable column of a model you do not own,
  `auth.User.last_login`): there is no rule per field. A field is on the wire or it is secret
  (never on the wire, and a secret may not be nullable), and `EXCLUDE_FIELDS` takes relations
  only. Workaround: give the callers no read rule on that model and serve what they need from a
  model of your own (a profile with the fields to show), or from an endpoint of the application.
- **A check before each request** (the session is still valid, the caller's memberships as they
  are now): `serve` has no hook per request and fixes the caller for the connection. Workaround:
  do it in the `Transport` you give `serve` (its `recv` sees every frame: check the session
  there and end the connection), and end the connection when the caller's rights change.
- **A constraint's refusal has no kind of its own**: a check constraint the database refuses is
  `backend`, like a broken database (a unique one is `conflict`, a foreign key `foreign_key`).
  Workaround: validate in the front with the model's `@shared` rules before writing, and treat
  `backend` on a write as "refused or failed"; the operator's hook (`Limits::on_error`) sees the
  database's text.
- **One update rule for the row before and after**: a row that left the rule through another
  writer cannot be repaired by a caller the rule would let write it back (`does_not_exist`).
  Workaround: make the rule the wider of the two conditions and hold the narrower one with the
  field rules (`readonly_fields`, `set_on_insert`) or in the service.
- **No limit of connections or of requests per caller, and no idle timeout by default**:
  `Limits` bounds one connection. Workaround: set `Limits::idle_timeout`, count connections per
  caller where the upgrade is accepted, and count requests in the `Transport` (answer one over
  the rate yourself, under the id `protocol::request_id` gives).
- **`@shared` carries no pattern or character rule** (`strip`, `lower`, `upper`, `startswith`,
  `endswith` only). Workaround: write the rule twice (a Django validator and a `rust="native"`
  member in the custom file) and hold the two together with a test over the same samples.

Two more, of the transports: a frame of more than 16 MiB over the limit is still dropped without
a close frame (`remote::tokio`), and a page cannot send the close codes 1003 and 1009 (a browser
allows 1000 and 3000 to 4999 only).
