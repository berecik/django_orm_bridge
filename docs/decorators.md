# Decorators

`@shared` (a Python member translated to Rust), `@expression` (a Django expression compiled to
SQL) and `rust="native"`: the accepted Python subset, every refusal message, and what Rust gets.

```python
from django_orm_bridge import expression, shared

class Product(models.Model):
    price_cents = models.IntegerField(default=0)

    @property
    @shared
    def tier(self) -> str:
        if self.price_cents >= 10000:
            return "premium"
        else:
            return "standard"

class Shop(models.Model):
    @expression(Count("products"))
    def product_count(self) -> int: ...

    @shared(rust="native")
    def score(self) -> float:
        ...   # anything; Rust gets its own implementation
```

A return annotation is required on every member (`<qualname>: a return type annotation is
required`). Postponed annotations (`from __future__ import annotations`, or a quoted annotation)
are evaluated in the member's module; one that cannot be stops: `<file>:<line>: the return
annotation '<text>' cannot be resolved: <error>`. `rust=` takes `"generated"` (the default) or
`"native"`; anything else raises `ValueError` when the model is defined.

## `@shared`: Python translated to Rust

The member's source is translated to an expression tree and printed as Rust. The generated body
is the default method of `<Model>Shared`; call it on a model as `shop.lon()` with the trait in
scope. Only this subset is accepted:

| Construct | Accepted |
|---|---|
| Function | a method or `@property` with `self` as the only parameter; an optional docstring |
| Return annotation | `int`, `float`, `bool`, `str`, or one of them `\| None` (`Optional[...]`) |
| Statements | `return` and `if` / `elif` / `else` that return on every path; statements after an `if` without `else` are its `else` |
| Fields | `self.<field>` of the model's own table (fields of abstract bases included, not those of a multi-table parent): integer fields (`int`), `FloatField` (`float`), `BooleanField` (`bool`), `CharField`, `TextField`, `SlugField`, `EmailField`, `URLField`, `FilePathField`, `GenericIPAddressField` (`str`); a foreign key's own column `self.<name>_id`; a point field's `.x` and `.y`; a file field's `.url` once its truthiness is checked, when the field is stored in a plain `FileSystemStorage` on `MEDIA_URL`; other field types only in a `None` test |
| Literals | `int`, `float`, `bool`, `str`, `None`; a negative number |
| Arithmetic | `+ - * / // %` on numbers (`/` always gives a float); `str + str` |
| Comparisons | one operator, no chains: `== != < <= > >=` on numbers and on strings, `== !=` on bools; `is None` / `is not None` on a nullable field (not a file field) |
| Logic | `and`, `or`, `not`; `x if c else y`; a condition may test a field's truthiness (`int`, `float`, `bool`, `str`, file) |
| Strings | f-strings with plain `{expr}` of `int`, `float`, `bool`, `str` (no `!r`, no format spec); `.lower()`, `.upper()`, `.strip()`, `.startswith(s)`, `.endswith(s)` |
| None | a nullable field must be narrowed first: `if self.f is not None`, `if self.f`, and chains of `and` / `or` narrow it |

Python's semantics are kept: `//` and `%` floor, `/` divides as floats, a float in an f-string
prints as Python's `str(float)`, truthiness is Python's, integers are `i64`, an IP address field
is the text Python holds, a file URL is `settings::media_url` joined like Django's
`FileSystemStorage.url` (set the base with `django_orm_bridge::settings::set_media_url`, Django's
`MEDIA_URL`; the default is `/media/`).

Anything else stops `export` and `generate`; nothing is approximated. The refusals, each
prefixed with `<file>:<line>: `:

- `unsupported construct: <construct>` (any construct outside the table, including an
  unsupported annotation)
- `unsupported construct: truthiness of <type> field self.<field>`
- `self.<field> can be None here; handle None first`
- `self.<field> can be empty here; check it first` (a file's `.url` without a truthiness check)
- `self.<field> is not a field of <Model>`
- `self.<field> is a relation; members that follow a relation are not translated`
- `self.<field> is a field of the parent model <app.Parent>; members that reach a parent row are not
  translated` (multi-table inheritance: the column is in the parent's table, not the child's entity)
- `self.<field>.url: the field is stored in <storage class>, whose URLs are not translated (only a
  plain FileSystemStorage on MEDIA_URL is); write the member with rust="native"` (S3 or any other
  storage, or a `FileSystemStorage` with its own `location` or `base_url`)
- `the return annotation '<text>' cannot be resolved: <error>`
- `returns <type> on some path but is annotated <type>`
- `source of <qualname> is not available: <error>`

The `rust` target can also refuse: `<app.Model>.<member>: no Rust type for the annotation <annotation>`,
`<app.Model>.<member>: no Rust type for the result type <type>`, `self.<field>: no faithful
conversion of <rust type> to a Python <type>` (a field mapped by `TYPES` to another Rust type) and
`integer literal <value> does not fit i64`.

## `@expression`: a Django expression as SQL

`@expression(<Django expression>)` makes the member a read-only value computed by the database
(reading it on a saved instance runs one query; it needs a saved row). The export compiles the
expression to SQL correlated to the model's own table, and the generated file gets the SQL as a
constant, in both builds, and with the `seaorm` feature an expression built from it:

```rust
pub const PRODUCT_COUNT_SQL: &str = "(SELECT COUNT(...) ... WHERE \"U0\".\"id\" = (\"shop_shop\".\"id\") ...)";
pub fn product_count_expr() -> sea_orm::sea_query::SimpleExpr  // Expr::cust(PRODUCT_COUNT_SQL)
```

With SeaORM, as a column, in a filter and in an order:

```rust
use sea_orm::sea_query::ExprTrait;   // gt, gte, eq... on the expression

let rows: Vec<(i64, i64)> = shop::Entity::find()
    .select_only()
    .column(shop::Column::Id)
    .expr_as(shop::product_count_expr(), "product_count")
    .filter(shop::product_count_expr().gt(0))
    .order_by_desc(shop::product_count_expr())
    .into_tuple()
    .all(&db)
    .await?;
```

With SQLx (or any SQL), the constant:

```rust
let rows: Vec<(i64, i64)> = sqlx::query_as(&format!("SELECT id, {} FROM shop_shop", shop::PRODUCT_COUNT_SQL))
    .fetch_all(&pool)
    .await?;
```

The limit: the SQL is a correlated subquery that names the outer table by its real name
(`"shop_shop"."id"`), so the outer query must select from that table without an alias. A native
expression (`rust="native"`) has no SQL constant.

An expression that does not compile stops the export:
`<app.Model>.<member>: cannot compile the expression to SQL: <error>`.

## `rust="native"`

`@shared(rust="native")` and `@expression(..., rust="native")` are not translated: the trait
`<Model>Shared` requires them and you write them in the custom file. A native shared member is
`fn <name>(&self) -> <type>`; a native expression is `fn <name>_expr() -> SimpleExpr` (no
`self`), declared and written under `#[cfg(feature = "seaorm")]`, and the generated file still
exposes the free function `<name>_expr()`, so callers use one spelling either way. Every type
that implements `<Model>Shared` writes the native members in its own impl (see
[generated-crate.md](generated-crate.md#the-interface-of-a-model-its-metadata-and-field-handles)). A native expression whose SQL does not compile is accepted.
