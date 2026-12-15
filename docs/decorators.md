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
| Statements | `return` and `if` / `elif` / `else` that return on every path; statements after an `if` without `else` are its `else`; `name = <expr>`, a local assigned once on every path before its use (no reassignment, no augmented assignment, no tuple target) |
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
- `self.<field> is a relation; members that follow a relation are not translated` (a relation
  read in a way the translator does not carry, such as a field named by its relation)
- `self.<field> is a field of the parent model <app.Parent>; members that reach a parent row are not
  translated` (multi-table inheritance: the column is in the parent's table, not the child's entity)
- `self.<field>.url: the field is stored in <storage class>, whose URLs are not translated (only a
  plain FileSystemStorage on MEDIA_URL is); write the member with rust="native"` (S3 or any other
  storage, or a `FileSystemStorage` with its own `location` or `base_url`)
- `the return annotation '<text>' cannot be resolved: <error>`
- `returns <type> on some path but is annotated <type>`
- `source of <qualname> is not available: <error>`

## `@shared` on a `SharedModel`: members that use the database

On a model that adopts `SharedModel` ([shared-model.md](shared-model.md)) a `@shared` member may
also use the shared interface: querysets, relations and the model's other members. The translator
checks every call against `interface.py` (the table of shared-model.md) and prints the same calls
in Rust on the generated API, so the member runs on any store and on any implementation of
`<Model>Like` (a remote handle, a cached row):

```python
from django.db.models import Q, QuerySet

class Shop(SharedModel):
    @property
    @shared
    def leaf_categories(self) -> QuerySet["Category"]:
        categories = self.categories.filter(children__isnull=True)
        if self.product_count:            # an @expression member: the store answers it
            return categories.filter(parent__isnull=False)
        return categories

    @property
    @shared
    def first_title(self) -> str | None:
        product = self.products.order_by("price_cents").first()
        if product is None:
            return None
        return product.title
```

```rust
fn leaf_categories<'s, S: django_orm_bridge::Store>(&self, store: &'s S) -> impl std::future::Future<Output = Result<django_orm_bridge::QuerySet<'s, crate::generated::shop::category::Model, S>, django_orm_bridge::StoreError>> + django_orm_bridge::MaybeSend
where
    Self: django_orm_bridge::MaybeSync,
{
    async move {
        let categories = self.categories(store).filter(crate::generated::shop::category::fields::CHILDREN.is_empty());
        Ok(if self.product_count(store).await? != 0 { categories.filter(crate::generated::shop::category::fields::PARENT_ID.isnull(false)) } else { categories })
    }
}
```

What is accepted, beyond the table above:

| Construct | Accepted |
|---|---|
| Querysets | `self.<reverse or many-to-many relation>` followed by a method, `<SharedModel>.shared`, `<SharedModel>.objects` (Django's own manager only: a custom one is refused), another member that returns a queryset |
| Lazy methods | `all()`, `filter(...)`, `exclude(...)`, `order_by("f", "-f", "<@expression member>", "pk")`, `reverse()`, `distinct()`, `none()`, `[a:b]` with literal integers from 0 |
| Evaluating | `count()` (`int`), `exists()` (`bool`), `first()`, `last()` (`Model \| None`), `get(...)` (`Model`), `list(qs)` (`list[Model]`; a `for` loop is not translated), `values_list("f", flat=True)` and `list(...)` of it (`list[T]` of an `int`, `float`, `bool` or `str` column) |
| Conditions | keyword lookups of the interface on an own column, an `@expression` member or one relation deep, and `Q(...)` with `&`, `\|`, `~`; values: literals, a literal list for `__in` and a pair for `__range`, or a value of the subset of the field's kind (`self.shop_id`, a local) |
| Relations | `self.<foreign key or one-to-one>` and `self.<reverse one-to-one>` (the related row), then a field or a member of it; `self.<relation> is None` and a narrowed `self.<relation>.f` for a nullable key |
| Members | another `@shared` member (a property read, a method called), native or generated, of `self` or of a related row; an `@expression` member annotated `int`, `float`, `bool` or `str` (or `\| None`) |
| Locals | `name = <expr>`, each name assigned once on every path before its use |
| Return annotations | also `QuerySet[Model]` / `QuerySet["Model"]`, a model class, `Model \| None`, `list[T]` |

The conditions follow the table "Django's lookups across a relation" of
[queries.md](queries.md#djangos-lookups-across-a-relation) exactly: several keywords across one
multi-valued relation in one `filter` call are one related row (`REL.via(A & B)`), chained calls
are two; `exclude` with several keywords is `!(REL.via(A) & REL.via(B))`; `rel__f__isnull=True`
also matches a row without related rows; a forward key's own lookups (`parent__isnull=False`,
`shop=5`) are its column's. `None` in an `__in` list is translated as the Django that runs the
export treats it (6.1 keeps it under `exclude` as `OR f IS NULL`; 5.2 and 6.0 drop it), and the
condition records that version (`"django": "6.1"`), so a description exported on another version
differs (`export --check` says so).

**Each row once.** A store gives a row once across a multi-valued relation; Django repeats it, once
per matching related row, unless the queryset is `distinct()`. A `filter` across a reverse or
many-to-many relation that can repeat a row is refused unless the chain has `.distinct()`
somewhere; conditions that cannot repeat a row need none: `rel__isnull=True` and a negated lookup
(`exclude(...)`, `~Q(...)`), which Django writes as a subquery. Whether a queryset can repeat rows
belongs to the value: it is carried through locals, through both branches of a conditional
(`a if c else b` repeats when either does) and through a member that returns a queryset, and is
checked wherever the rows are read or returned. So are the other facts the translator keeps of a
queryset, each with its rule over the branches: `distinct()` taken (on every branch, for the
row-once rule; on some branch, for `values_list`), a many-to-many manager's join, an order, a
slice, and a bare manager. The rule is strict: `exists()`, `first()` and
`last()`, whose answer a repeated row cannot change, need `.distinct()` too. `values_list(f,
flat=True)` of a `distinct()` queryset is refused: Django removes duplicate **values** there
(`SELECT DISTINCT` on the column), the stores give one value per row.

**Orders and slices.** A slice needs an order: Django gives the rows of an unordered queryset in
the database's order, the stores by key, so `qs[a:b]` is accepted only after `order_by(...)` or on a
model with `Meta.ordering` (`a slice of a queryset without an order: add order_by(...) before
slicing`), and so are `list(qs)` and `values_list(...)`, whose results are sequences
(`list(...) of a queryset without an order: add order_by(...) before it`). A member may return an
unordered queryset: the proof compares it as a set of keys. What Django refuses after a slice is refused with Django's message (`filter`, `exclude`,
`get(...)`, `order_by`, `reverse`, `last`, `distinct`). `first()` and `last()` of an unordered
queryset order by the key, as Django does. The stores add the key as the last ordering key, Django
does not: order totally (end with a unique key, `order_by("price", "id")`) wherever ties can occur.

**Managers.** A member sees every row of a related model only through Django's plain managers:
`self.<reverse or many-to-many relation>` reads the target's default manager in Django, a related
row its base manager; a relation to a model whose manager is a custom one (one that leaves rows
out) is refused, as `Model.objects` with a custom manager is (`self.<relation> reads <app.Model>
through its default manager <Manager>, a custom manager whose rows Rust does not know
(<Class>.<name>): use <Model>.shared.filter(...), or declare the manager in
ORM_BRIDGE['PLAIN_MANAGERS'] if it returns every row`). A manager is plain only when that is known:
Django's own classes from an allowlist (`Manager`, `BaseManager`, `QuerySet` and their bases,
`UserManager`, `BaseUserManager`; anything else of Django, such as `CurrentSiteManager`, is not),
and a class of the project or of another package, in the manager's or its QuerySet class's
ancestry, only when it defines nothing a plain one has: no name of Django's `Manager` or `QuerySet`
(`get_queryset`, `all`, `filter`, `_clone`, ...), no `__init__`, `__new__`, `__getattr__`, no
`_iterable_class`; methods and attributes of its own, `use_in_migrations`, `__repr__`, `__str__`
and what typing adds (`Manager, Generic[T]`, `Manager["Book"]`) are fine. `_queryset_class` is fine
too, and the QuerySet class it names is judged the same way: `Manager.from_queryset(QS)` and
`QS.as_manager()` are plain when `QS` is, while `BaseManager.from_queryset(QS)`, which copies every
QuerySet method onto the manager, is refused; write `Manager.from_queryset(QS)`, or declare it in
`PLAIN_MANAGERS`. The manager instance may hold only what Django sets on it (`model`, `name`, `_db`,
...): `objects.get_queryset = ...` on an instance is refused, and so is a manager `db_manager()`
bound to a database or to router hints. The rule judges the manager's classes
and instance as they are when the tool runs; code that changes a manager afterwards is outside what
the tool can see. A manager the tool cannot know is plain is the project's to declare:
`ORM_BRIDGE["PLAIN_MANAGERS"]` ([types-and-settings.md](types-and-settings.md)). `<Model>.shared`
is always every row.

**Values.** `filter(shop=self)` and `shop__in=[self]` compare with the row's key, as Django does,
where the relation leads to the member's model (or a parent of it); elsewhere (`title=self`,
`pk=self`, `shop__pk=self`, a relation to another model) it is refused as Django refuses it
(`<key>=self: self is a <app.Model>, and <key> is ...`). `rel__pk` names the related model's key. A local named as Rust reserves (`Ok`, `Some`, `Err`, `super`, `crate`, `Self`,
`store`, `key`) gets `_` appended in Rust; a local read once as the result is inlined.

**How it is printed.** How a member uses the store is in its description (`"database"`): `none`
(pure: the signature of 0.3, `fn name(&self) -> T`), `queryset` (it only builds a queryset:
`fn name<'s, S: Store>(&self, store: &'s S) -> QuerySet<'s, M, S>`, synchronous), or `async` (it
evaluates a queryset, reads a related row or a member that does:
`fn name<S: Store>(&self, store: &S) -> impl Future<Output = Result<T, StoreError>> + MaybeSend`,
`where Self: MaybeSync`, awaited and `?`-ed inside). The futures are `Send` where there are threads
(a multi-threaded tokio service spawns them with `SeaOrmStore`) and nothing on `wasm32`, as the
stores' are. A related row is `<target>::Model`, a nullable one `Option<...>`; an `@expression`
member is read through `<Model>Like::<member>(&self, store)`, which asks the store; a member uses
only `<Model>Like` accessors and the `Store` / `QuerySet` API, never the struct's fields or SeaORM.
Django's `DoesNotExist` and `MultipleObjectsReturned` are `StoreError::DoesNotExist` and
`StoreError::MultipleObjectsReturned`. A `@shared` member that calls another of a related row
calls that row's `<Model>Shared`, which its custom file may override.

The refusals of this part, each prefixed with `<file>:<line>: `:

- `QuerySet.<name> is not in the shared interface: <reason>` (`annotate`: use @expression, and
  every name of the refused table), `F is not in the shared interface: F expressions are not
  shared; give the value`
- `<entry> is in the shared interface but not yet translated inside shared members`: the writes
  (`instance.save()`, `instance.delete()`, `instance.refresh_from_db()`, `qs.update(**fields)`,
  `qs.delete()`, `Model.shared.create(**fields)`), the geographic lookups and
  `order_by(Distance(...))`
- `<app.Model>.<member> reaches <app.Other>, which is not a SharedModel (<what>)` (the check
  `orm_bridge.E002`)
- `<app.Model>.<member> uses the database (<what>) but <app.Model> is not a SharedModel` (the text of
  the check `orm_bridge.W001`, which stays a warning in `manage.py check` so that a project can adopt
  `SharedModel` model by model; at export it stops)
- `<call>(<key>=...) across the multi-valued relation <relation> can repeat a row, which the stores
  give once: add .distinct()`
- `<key> crosses more than one relation, which the shared interface does not`
- `the lookup <lookup> (<key>) is not in the shared interface`; `the lookup <lookup> does not apply
  to the field <field> (<kind>) in the shared interface`
- `<key> follows the relation back through self.<relation>, whose join Django reuses: filter
  <Model>.shared instead` (Django reuses the join of a many-to-many manager in the next filter)
- `<key>: several lookups across the multi-valued relation <relation> in one call, not all joined
  by &, are not translated: write them in separate calls or in one Q(...)`; `<key>: a lookup on
  <relation> itself together with other lookups across <relation> in one call is not translated`;
  `<key>: <relation>__<field>__isnull=True under exclude() or ~ is not translated`; `<key>: None in
  an __in list across a relation is not translated`
- `<key>: a value for a <field class> is not translated (only isnull)`; `<key>: a <type> value for
  a <kind> field`; `<key>=None: None is asked with __isnull=True`
- `values_list('<f>') of a distinct() queryset is not translated: Django removes duplicate values
  there, the stores give one value per row`; `a slice of a queryset without an order: add
  order_by(...) before slicing`; Django's own `Cannot filter a query once a slice has been taken.`
  (and `reorder`, `reverse`, `create distinct fields`)
- `self.<relation> reads <app.Model> through its default manager <Manager>, a custom manager whose
  rows Rust does not know: use <Model>.shared.filter(...)` (a related row: its base manager)
- `<expr> can be None here; handle None first` (also `self.products.first()`); `self.<member> is an
  @expression member, read again each time: assign it to a local and narrow the local`
- a write as a statement (`self.save()`) is refused as the entry it is, as in an expression
- `self.<relation> is a manager: use self.<relation>.all()`; `<Model>.objects is a custom manager,
  whose rows Rust does not know (<Class>.<method>): use <Model>.shared`; `list(self.<relation>)`,
  `list(<Model>.objects)` and a slice of a manager: `... is a manager: use ....all()`
- `QuerySet.__bool__ is not in the shared interface: use exists()`; `QuerySet[<index>] is not in
  the shared interface: use [a:b] or first()`; `QuerySet[a:b:step] is not in the shared interface:
  use [a:b]`; `only values_list(field, flat=True) is in the shared interface`
- `order_by(<key>): ...` (a relation path, a relation, `'?'`, a key the stores cannot order by)
- `<x> is assigned twice; a local is assigned once`; `<x> = None: a local needs a value whose type
  is known`; `<x> is not a local assigned before it is used`
- `self.<member>: members that call each other are not translated`; `self.<member> is a property:
  read it without a call`; `self.<member> is a method: call it, self.<member>()`
- `<x>.<relation>: a relation of a related row is not translated`

The `rust` target can also refuse: `<app.Model>.<member>: no Rust type for the annotation <annotation>`,
`<app.Model>.<member>: no Rust type for the result type <type>`,
`<app.Model>.<member> reaches <app.Other>, which is not exported`, `<app.Model>.<member> follows
<app.Other>.<relation>, which the export leaves out (ORM_BRIDGE['EXCLUDE_FIELDS'])`, `self.<field>: no faithful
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
