# Security

## Reporting

Please report a vulnerability privately through GitHub's "Report a vulnerability" on the
[Security tab](https://github.com/berecik/django_orm_bridge/security/advisories/new), not in a
public issue. You will get an answer within a week.

## What the tool does with untrusted input

- **Generated SQL.** `@expression` members are compiled by Django; their SQL is written into
  generated Rust as string constants. They come from your own models, not from users.
- **Queries from clients.** A `Query` can be deserialised from JSON. `validate` checks every
  field, relation, operator and value against the model's generated metadata, and enforces
  limits on size and depth, before a store runs it. `SeaOrmStore` binds every value as a
  parameter and resolves names only through that metadata; nothing from a query is
  interpolated into SQL text.
- **Access control is not included.** A store answers whatever valid query it is given. A
  service that accepts queries from clients must decide which models, operations and rows a
  caller may reach before it passes a query on.
- **Databases.** The generator needs a database migrated by Django to compile expressions and
  to write test data. Use a local or throw-away database for it, never production.
