# Roadmap

What is known to be missing, and where it is planned. Each entry is a request from an application
that uses the library, with what was expected; the workaround of today is in
[remote.md](remote.md#known-limits). Nothing here is a promise of a date.

## 0.6: the data API's policy, limits and wire

These change the policy's interface, the limits or the protocol, so a patch release cannot carry
them.

**Rules per field for reading.** Request: keep one column of a model off the wire for some or all
callers, a nullable column of a model the project does not own included (`auth.User.last_login`).
Expected: a field left out of the answers by the policy (for every caller, or by a condition of
the caller), or any field excluded at export. Today a field is either on the wire or secret, a
secret may not be nullable, and `EXCLUDE_FIELDS` takes relations only.

**A hook per request in `serve`.** Request: check the session again, and read the caller's rights
again, before each request is carried out. Expected: a documented hook that may refuse the
request or end the connection, or a caller built per request instead of per connection. Today the
caller is fixed when `serve` is called, and such a check lives in the application's `Transport`.

**A `constraint` kind of error.** Request: tell a write the database refused by a check
constraint from a database that failed. Expected: a kind of its own on the wire (`constraint`,
with the request's id and no text of the database), as `conflict` is for a unique constraint and
`foreign_key` for a foreign key. Today it is `backend`. It adds a kind to the protocol's errors.

**Update rules for the row before and after.** Request: let a caller repair a row that left the
rule through another writer, while refusing writes that leave it. Expected: separate conditions
for the stored row and for the row as written, or a rule that holds only afterwards, or a rule
that sees the change. Today one condition is checked both before and after an update.

**Limits of connections and of requests, and an idle timeout by default.** Request: bound what
one caller can hold open and send. Expected: `Limits` for connections per caller and for requests
per connection in a span of time, and a default for `Limits::idle_timeout`. Today `Limits` bounds
one connection (requests in flight, message size, timeouts) and an idle connection lives until
the application ends it.

**Patterns in `@shared`.** Request: one rule for the characters of a title, written on the Django
model and used by Rust. Expected: a `@shared` member that tests characters or a pattern (a
character class, `re.fullmatch` of a subset both sides run alike). Today the accepted string
methods are `strip`, `lower`, `upper`, `startswith` and `endswith`.

## Later

- A `save` that inserts treats a read-only `auto_now` field as any read-only field (a value in
  the row is refused); only a `save` onto a stored row ignores it (0.5.1).
- A message of more than 16 MiB over the limit is dropped without a close frame; a transport
  that reads frames itself could refuse it at the header and still end in order.
- A connection the client closes in order (the store dropped: a close frame) still ends with a
  reset on the client's side, in 0.5.0 and in 0.5.1: the service ends `serve` on the close frame
  and drops the socket without answering it. Nothing is lost (the client has left), but a proxy
  logs a reset.
- A connection refused for a frame it will not read is held for up to 5 seconds
  (`remote::tokio::CLOSE_WAIT`) while the peer keeps sending or does not answer the close frame;
  0.5.0 dropped it at once, with a reset. Bounded, with no memory held, and no longer than an idle
  connection lives; a limit of connections (above) is what bounds a flood of them.
- Two of the end-to-end tests can deadlock on each other (`python/tests/e2e/remote_serve.rs`: the
  policy test keeps one transaction, and its row locks, across its requests, beside a case that
  locks every product in key order). The library answers `conflict`, as it should, and the proof
  then fails: the two tests should be made independent.
- The browser proof (`rust/tests/web/`) is run by hand: the CI images have no browser.
