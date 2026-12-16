# Using the models like Django

`Model::objects(&store)`, lazy querysets, relation accessors, `save`/`delete`/`refresh_from_db`,
`New` and `Changes`, and the errors (`DoesNotExist`, ...): Django's model interface in Rust.

Every generated model has Django's interface over a **store** ([stores.md](stores.md)), the same
in the service, in WebAssembly and offline. A complete, tested program is
[`examples/library/app`](../examples/library/README.md); in the models of the repository's test
project (`shop.Shop` with products and an optional owner):

```rust
use models::shop::{product, shop::{self, ShopLike}};
use django_orm_bridge::MemoryStore;

let store = MemoryStore::new(models::registry());   // or SeaOrmStore::new(db) with the feature seaorm
let cheap = shop::Model::objects(&store)
    .filter(shop::fields::PRODUCTS.via(product::fields::PRICE_CENTS.lt(500)))
    .order_by([shop::fields::NAME.asc()])
    .to_vec()
    .await?;
let first = &cheap[0];
let products = first.products(&store).count().await?;          // a reverse relation: a queryset
let owner = first.owner(&store).await?;                          // a forward one: the row (Option if nullable)
let made = product::Model::objects(&store)
    .create(product::New { id: None, shop_id: first.id, title: "Tea".into(), price_cents: Some(250), note: None })
    .await?;
```

## Querysets

`Model::objects(&store)` is a `QuerySet`: the lazy methods of `Query` (`filter`, `exclude`,
`order_by`, `reverse`, `distinct`, `slice`, `none`) chain as Django's; what Django refuses (a
filter on a sliced queryset) is kept and returned by the evaluating call: `to_vec`, `count`,
`exists`, `get(q)` (`one()` without a condition), `first`, `last`, `values_list(field)`, and the
writes `create(new)`, `update(changes)` and `delete()`. A queryset's `update` and `delete` are
refused on a slice, with Django's messages; `update` sets no `auto_now` field (Django's
`QuerySet.update()` does not; `model.save()` does), and `delete` collects every row in one
collector, as Django's `QuerySet.delete()` (a `RESTRICT` is lifted when the restricting row goes
in the same delete). `count()` across a multi-valued relation counts each row once.
The values of an `@expression` member, typed by its handle:
`queryset.expression_values(shop::expressions::PRODUCT_COUNT)` gives `Vec<(Pk, i64)>` for the
queryset's rows in its order, and `shop::expressions::PRODUCT_COUNT.values(&store, pks)` the same
for given keys (the store's `Store::expression_values`, which stays, returns JSON values). Only a
member annotated `int`, `float`, `bool` or `str` (or one of them `| None`) has a typed handle, and so
typed values (a `Sum` of a decimal field or a `Max` of a datetime has none: read its JSON values).
`values(&store, pks)` gives one value per key, in the order of `pks`: a key given twice comes once,
so it can be shorter than the `to_vec()` of a queryset that repeats a row.
`get` fails with `StoreError::DoesNotExist` or `MultipleObjectsReturned { at_least: 2 }` (it asks
for two rows). `first()` and `last()` follow Django: the queryset's order (its own or
`Meta.ordering`), else the key; `last()` reverses an ordered queryset.

The conditions, orderings and their rules are in [queries.md](queries.md).

## Relations

Relations are methods of the interface `<Model>Like`, with default bodies built from the
field accessors, so every implementation of the interface has them: a forward or reverse
one-to-one relation is a future of the related row (`Option` when the key is nullable;
`DoesNotExist` when it points to nothing; read with the store's `get` when the key points to the
target's primary key), a reverse or many-to-many relation a `QuerySet`. A
many-to-many relation whose other side has no name for it (`related_name="+"`) gives a queryset
that fails with `StoreError::Refused` when evaluated. Their names follow the accessor rule
([generated-crate.md](generated-crate.md#the-interface-of-a-model-its-metadata-and-field-handles)).

## Writes on a row

`model.save(&store)` writes the whole row (inserting it when its key is new),
`model.delete(&store)` deletes as Django does (`on_delete`, from `RelationMeta`), and
`model.refresh_from_db(&store)` reads it again. With the `seaorm` feature these inherent methods
shadow SeaORM's `ModelTrait::delete` on `Model`: call that one as `ModelTrait::delete(model, &db)`.
A bare `DatabaseConnection` is no store (`SeaOrmStore` wraps it), so `model.delete(&db)` does not
compile rather than delete with the other semantics. They are inherent methods of `Model`: a
shared member written against `<Model>Like` cannot call them yet.

What each write means in Django's terms (`auto_now`, defaults, `on_delete`) is in
[stores.md](stores.md#the-store-trait) and [writes.md](writes.md).

## `New` and `Changes`

`New` (to insert): the fields without a default plain, the others `Option` (None: not given).
`Changes` (to update): every field but the primary key `Option` (None: unchanged), a nullable one
`Option<Option<T>>` (`Some(None)`: set NULL); `Changes::default()` changes nothing. A row's key
is not changed: `Changes` has no key field (JSON naming one is an error), and a store refuses a
key change (`Refused`: insert a new row and delete the old one). Both serialise in the JSON form of
the model, leaving out what is not given.

## Errors

`StoreError`: `DoesNotExist`, `MultipleObjectsReturned`, `Backend` (the store's own failure;
what it carries is in [stores.md](stores.md#what-storeerrorbackend-carries)), `Conflict` (a unique
constraint, the key included: a conflict, not a failure), `ForeignKey` (a key pointing to no
row; with Django's deferred keys, at commit), `Refused` (a protected row, a write the store
cannot apply, a key change), `NotCached` (an `@expression` value, or every row of a model, that
the store does not hold), `Query` (a query that does not fit the model, a `Meta.ordering` not
carried, what Django refuses on a slice, a query beyond the limits), `Unavailable` (the store
cannot be reached: a `RemoteStore` whose connection closed or whose call timed out,
[remote.md](remote.md)), and, reserved for offline stores, `Stale { model, pk }` (a write based on
an outdated row).

Their texts follow Django's, with the model's label: `library.Book matching query does not
exist.` and `get() returned more than one library.Book -- it returned at least 2!`.
`StoreError` is `#[non_exhaustive]`: a `match` on it ends with a catch-all arm, as in
[`examples/library/app/src/lib.rs`](../examples/library/app/src/lib.rs).
