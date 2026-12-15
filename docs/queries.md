# Queries

`Query<M>`, a Django queryset as data, built from typed field handles: every lookup, how it maps
to Django's, the rules every store implements, the limits, and the JSON form.

`django_orm_bridge::Query<M>` is a Django queryset as data: a condition, an ordering, a slice,
`distinct` and `none()`. A store runs it ([stores.md](stores.md)); it is plain, so it builds for
WebAssembly. A `QuerySet` (`Model::objects(&store)`, [django-interface.md](django-interface.md))
builds one with the same methods. It is built from the field handles
([generated-crate.md](generated-crate.md#the-interface-of-a-model-its-metadata-and-field-handles)):

```rust
use models::shop::{product, shop};
use django_orm_bridge::{Geometry, Query};

let here = Geometry::point(19.9354, 50.054, 4326);
let q = Query::<shop::Model>::all()
    .filter(shop::fields::PRODUCTS.via(product::fields::TITLE.icontains("tea")))?
    .exclude(shop::fields::TYPE.isnull(true))?
    .filter(shop::fields::LOCATION.dwithin(here.clone(), 500.0) | shop::fields::NAME.startswith("The"))?
    .order_by([shop::fields::LOCATION.distance_to(here).asc(), shop::fields::NAME.desc()])?
    .slice(0, Some(20));
```

## Lookups

| Builder | On | Django |
|---|---|---|
| `exact(v)`, `is_in([..])` | every field but a geometry | `f=v`, `f__in=[..]` |
| `iexact`, `contains`, `icontains`, `startswith`, `istartswith`, `endswith`, `iendswith` | text fields (`String`) | `f__icontains=v`... |
| `gt`, `gte`, `lt`, `lte`, `range(a, b)` | numbers, decimals, dates, times, datetimes, text, UUIDs | `f__gt=v`, `f__range=(a, b)` |
| `isnull(bool)` | every field | `f__isnull=True` |
| `dwithin(point, metres)`, `distance_lte(point, metres)` | geometry fields | `f__dwithin=(p, D(m=..))` |
| `asc()`, `desc()`, `distance_to(point).asc()` | fields, geometry fields | `order_by("f")`, `"-f"`, `Distance("f", p)` |
| `REL.via(cond)` | a relation handle, `cond` on the related model's own fields | `rel__f__...` |
| `REL.exists()`, `REL.is_empty()` | a relation handle | `rel__isnull=False` (distinct), `rel__isnull=True` |
| `a & b`, `a \| b`, `!a` | conditions | `Q(a) & Q(b)`, `\|`, `~` |

The `@expression` members ([decorators.md](decorators.md#expression-a-django-expression-as-sql)) have typed handles too, in the module `expressions` next to `fields`
(`shop::expressions::PRODUCT_COUNT: Expression<shop::Model, i64>`), with the lookups of their kind
and `asc()`/`desc()`; a member whose annotation is not `int`, `float`, `bool` or `str` (or one of
them `| None`) has none.

## Values

A builder takes exactly the field's own value type (`&str` too for text; nothing else converts, so
`STOCK.exact(true)` does not compile and an integer literal takes the field's width), and
writes it in the JSON form of the field, as the model writes it (a decimal at the field's scale
or with its own places when it has more: a lookup value is never rounded; a datetime with its
offset); a nullable field's lookups take the inner type, and None is asked with
`isnull(true)` (Django turns `f=None` into that; here `exact(None)` does not compile, and a JSON
field's `exact(Value::Null)` gives `isnull(true)`). A condition fits
only a query of its own model, a text lookup only a text field, and a condition across a relation
cannot cross another one: all three are compile errors. `REL.via(a & b)` asks for one related row
meeting both; `REL.via(a) & REL.via(b)` lets two different rows meet them, as Django's
`filter(rel__a).filter(rel__b)` across a multi-valued relation; `!REL.via(a)` is Django's
`exclude(rel__a)`: no related row meets `a`.

## The methods

The methods are Django's, with its rules (checked against Django by `tests/test_query_rules.py`):
`filter` twice is an `and` (`filter(a).filter(b)` and `filter(a & b)` are the same query, the same
JSON), `exclude(c)` is `filter(!c)`, `order_by` replaces the order and `order_by([])` removes even
`Meta.ordering`, `reverse()` flips whatever ordering applies (an unordered query stays unordered),
slices compose (`[5:][:3]` is offset 5, limit 3; an empty slice makes the query empty), and
`filter`, `exclude`, `order_by`, `reverse` and `distinct` on a sliced query are errors with
Django's message.

## Geography

`dwithin`, `distance_lte` and `distance_to` take a point in SRID 4326 and metres,
and apply only to a geography field or a geometry field in SRID 4326 (on a projected field they
are an error). On a `geography` column the distance is on the WGS84 spheroid (PostGIS geography);
on a geometry column in SRID 4326 on a sphere of radius 6371008.8 m (`ST_DistanceSphere`, which
Django's distance lookups use there). `dwithin` in metres on a geometry column is an extension:
Django refuses it. The in-memory store computes on the sphere for both: on a geography column it
can differ from the SQL store by up to about 0.5 % near a threshold.

## What a store implements

The full contract is the documentation of the module
[`django_orm_bridge::query`](https://docs.rs/django_orm_bridge/latest/django_orm_bridge/query/index.html)
(how to write a store: [stores.md](stores.md#the-store-trait)). In short:
a lookup on a NULL field is false and its negation true (Django's two-valued `exclude`), while a
lookup on a NULL `@expression` member is unknown, through `not`/`and`/`or` as in SQL (Django leaves
annotations three-valued, so `exclude(member=x)` drops the rows where it is NULL); `in []`
matches nothing and a `null` in an `in` list is refused (Django drops it from a filter, and
under `exclude` drops it or matches NULL depending on its version: see the table below); text `exact` is a binary comparison; the case-insensitive
lookups compare as Django does on PostgreSQL, `UPPER(a)` with `UPPER(b)`, by Unicode's simple
upper-case mapping (`UnicodeData.txt`, Unicode 17.0 as in the Rust toolchain; a SQL store by the
database's locale and C library: an older library's Unicode tables differ on recently added
letters, and with an ICU collation `upper('ß')` is `SS`); `contains`/`startswith`/`endswith`
take `%`, `_` and `\` literally; datetimes compare as instants, decimals as numbers (never
rounded to the field's scale; beyond 28 significant digits refused), `-0.0` equals `0.0`, a JSON
field's `exact` as `jsonb` does (`1` equals `1.0`); `range`, `dwithin` and `distance_lte` are
inclusive. Ordering: values by kind, booleans `false` first, UUIDs by their text; an address,
JSON, a geometry, bytes or a project type cannot be an ordering key; NULLs come last ascending
and first descending, and every store orders by the primary key last, so ties and an unordered
slice come in one order;
`get`, `count` and `exists` of an unsliced query do not order (as Django), so a `Meta.ordering`
that is not carried does not stop them. A `via` is existential: a row comes once, `distinct()`
changes nothing, and **`count()` across a multi-valued relation is Django's
`distinct().count()`**; a row with no related row meets no `via`. Text ordering and `gt`/`lt` on
text follow the store's collation (the database's, or code point order in memory), **which can
differ**. A store calls `query.check()` before it runs a typed query: a value no builder should
give (a non-finite float, a point in another SRID, a NUL character in text) is refused there.

## A secret field in a query

A store still filters by a secret field ([types-and-settings.md](types-and-settings.md#secret-fields)):
a token is looked up by its hash, `Token::objects(&store).get(token::fields::HASH.exact(hash))`. The
handle of a secret field builds a `Cond::Secret`, so the value stays in the process:

- `Debug` of the condition, the `Q`, the `Query`, the `RawQuery` and the `QuerySet` prints
  `<secret>` for it, at every level (inside a `via` too), and an error of such a query (a value
  that does not fit, a store's refusal) names the field and never the value;
- it has no JSON form: serialising the query fails, and `Query::canonical()` is
  `QueryError::Secret` (it is no cache key);
- a query read from JSON never names a secret field: `RawQuery::validate` (and deserialising a
  `Query<M>`) refuses a lookup on one, across a relation too, and an ordering by one (the rows'
  order would tell the values' order), and a `"secret"` key is no part of the JSON form.

The line is drawn at the typed query: only the handles build a condition on a secret field, and a
store checks such a query with `Query::check`, which accepts them, while everything that reads a
query from data goes through `validate`, which does not.

## Limits

The same for every store (`QueryError::TooLarge`): at most 1 000 condition nodes
(`MAX_NODES`; an `in` list is one), nested at most 32 deep (`MAX_DEPTH`), an `in` list of at most
100 000 values (`MAX_IN`), at most 1 000 ordering keys, an offset and a limit at most 2^63-1. A
store that holds only part of the rows (a cache) answers `StoreError::NotCached`, naming the
model, when a relation step or a cascade needs every row of a model it does not hold
(`MemoryStore::mark_complete::<M>()` says it holds them all; `mark_all_complete()` after loading a
whole `parity --rows`).

## Django's lookups across a relation

As conditions (Django joins with a LEFT JOIN, where a
missing related row can match, and splits a negated lookup across a multi-valued relation into
subqueries; checked against Django by the end-to-end test, on the newest Django and on 5.2). Where Django
versions differ the table says so: translate for the Django version the project runs.

| Django | Condition |
|---|---|
| `filter(rel__f=v)` | `REL.via(F.exact(v))` |
| `filter(rel__a=x, rel__b=y)`, one call, multi-valued `rel` | `REL.via(A.exact(x) & B.exact(y))`: one related row meets both |
| `filter(rel__a=x).filter(rel__b=y)` | `REL.via(A.exact(x)) & REL.via(B.exact(y))` |
| `filter(rel__f__isnull=True)` | `REL.via(F.isnull(true)) \| REL.is_empty()` |
| `filter(rel__isnull=True)` | `REL.is_empty()` (a forward key: also its column `isnull(true)`) |
| `filter(rel__isnull=False)` | `REL.exists()` |
| `exclude(rel__f=v)` | `!REL.via(F.exact(v))` |
| `exclude(rel__a=x, rel__b=y)`, multi-valued `rel` | `!(REL.via(A.exact(x)) & REL.via(B.exact(y)))`, not `!REL.via(A & B)` |
| `filter(f__in=[None, a])` | `F.is_in([a])` (Django drops the None) |
| `exclude(f__in=[None, a])`, Django 6.1 | `!(F.is_in([a]) \| F.isnull(true))` (Django: `NOT (f IN (a) OR f IS NULL)`) |
| `exclude(f__in=[None, a])`, Django 5.2 and 6.0 | `!F.is_in([a])` (Django drops the None: `NOT (f IN (a) AND f IS NOT NULL)`) |
| `exclude(f__in=[None])`, Django 6.1 | `!F.isnull(true)` |
| `exclude(f__in=[None])`, Django 5.2 and 6.0 | every row, `!F.is_in([])` (Django writes no condition) |

A Django queryset across a multi-valued relation repeats a row per matching related row unless it
is `distinct()`; the stores answer as its `distinct()` form, so code translated from Django should
be `.distinct()` there. A `@shared` member that filters across a multi-valued relation is
translated with this table, and refused unless its queryset is `.distinct()` where Django can
repeat a row ([decorators.md](decorators.md#shared-on-a-sharedmodel-members-that-use-the-database)).

## `Meta.ordering`

`Meta.ordering` is carried as `BridgeModel::ORDERING` when it names the model's own plain fields
(`["maybe", "-value"]`); otherwise (a relation path, a relation, an expression, `"?"`) it is
`DefaultOrdering::NotCarried(<why>)` and a query that relies on it, unordered and not
`order_by([])`, is refused with that reason rather than ordered otherwise.

## The JSON form of a query

The JSON form (`serde`) is a wire format and a cache key: its keys come in a fixed order, every
part is optional and left out at its default (`Model.objects.all()` is `{}`, so a part a later
version adds does not change existing JSON), and an unknown key or lookup is an error. Fields, relations and members are named as text, so a
server reads it as a `RawQuery` with no model type and checks it against a model with
`raw.validate::<M>()`, which names the unknown field, relation or member, the lookup that does
not apply to a field's kind, or the value that is not of the field's kind
(`shop.Product.stock: the lookup icontains does not apply to a field of kind int32`), or a
value out of an integer's width; deserialising a `Query<M>` validates it. `validate` and
`canonical()` give the canonical form a cache key is made from: an empty query is just
`{"empty": true}`, groups of one and double negations are folded, nested groups flattened, values
written one way per kind (a datetime at UTC, a decimal at the field's scale or its own when it has
more places, a float as a float). `{"via": {"relation": ..., "cond":
"all"}}` is `REL.exists()`.
The order of an `and`'s operands, and equivalent conditions written differently, are not
normalised. A condition or an ordering may name an `@expression` member
(`{"member": {"name": "product_count", "op": "gt", "value": 0}}`), described by the model's
`BridgeModel::EXPRESSIONS`.

```json
{"filter":{"lookup":{"field":"stock","op":"gt","value":1}},"limit":10}
```
