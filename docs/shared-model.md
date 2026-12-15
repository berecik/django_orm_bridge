# SharedModel

`SharedModel` and its `shared` interface: the ORM calls a model's members may make so that they
mean the same in Python and in Rust, the system checks, and the table of the interface.

A `@shared` member is translated to Rust ([decorators.md](decorators.md)); in Rust it runs on a
store ([stores.md](stores.md)), whose querysets have Django's interface but not all of it
([django-interface.md](django-interface.md)). `SharedModel` draws that line in Python: its
`Model.shared` offers exactly the calls the Rust support crate has, and refuses the rest at once,
so a member written against it computes in Django what its translation computes in Rust.

```python
from django.db import models
from django_orm_bridge import shared
from django_orm_bridge.models import SharedModel


class Shop(SharedModel):
    name = models.CharField(max_length=64)


class Product(SharedModel):
    shop = models.ForeignKey(Shop, on_delete=models.CASCADE, related_name="products")
    price_cents = models.IntegerField(default=0)

    @property
    @shared
    def tier(self) -> str:
        return "premium" if self.price_cents >= 10000 else "standard"


Product.shared.filter(price_cents__gt=1).count()     # the same count as Product.objects...
Product.shared.annotate                               # NotSharedError
```

## Adopting it

`SharedModel` is an abstract model without fields: changing a model's base from `models.Model` to
`SharedModel` needs no migration (`makemigrations --check` stays clean). It adds `shared`, a
descriptor and not a Django manager, so Django's managers do not change: `objects` stays the
default manager and `_base_manager` stays Django's, on a model that declares no manager as on one
with a custom `objects`; the admin, `dumpdata` and every other part of Django read through them
as before. The export marks such a model `"shared": true` in the description (an older
description, without the key, reads as `false`); `explain --format json` says `"shared"` too.

`Model.shared` holds every row of the model, as the Rust `Model::objects(&store)` does: a custom
default manager that leaves rows out is not followed (that filter does not exist in Rust).

## `Model.shared`

`Model.shared` and everything it returns lazily is a `SharedQuerySet`: a wrapper around a Django
queryset, not a subclass, so no other method leaks through. Any name outside the interface
raises `NotSharedError` with the reason, when there is one:

```text
QuerySet.annotate is not in the shared interface (django_orm_bridge): use @expression
```

The same error comes for a lookup outside the table (`title__regex`), a lookup on a field of
another kind (`price_cents__icontains`: text lookups apply to text fields, as `Op::applies_to`
says in Rust), a lookup path across more than one relation (`shop__categories__slug`), a relation
to a model that is not a `SharedModel`, a value that is an expression (`F("x")`, a queryset, any
other expression: give the value), `None` in an `__in` list, `Q(...) ^ Q(...)`, an index
(`qs[0]`: use `qs[a:b]` or `first()`), `bool(qs)` (use `exists()`), `values_list` other than
`values_list(field, flat=True)`, and an ordering by a relation path or `"?"`. An `@expression`
member is a value of the row: `filter(product_count__gt=0)` and `order_by("product_count")`
compute it as the export compiles it (a subquery on the row, so other joins do not change it), as
the Rust `Cond::Member` and `Order::Member` do. Ordering by distance is
`order_by(Distance("location", point))` (or its `.desc()`), as Django writes it.

`create` on a related queryset (`shop.products`) does not set the key, in Rust and here: pass it.

`Model.shared` is every row of the model: Django's own `QuerySet`, neither the default manager nor
a base manager the model names (`Meta.base_manager_name`). A lookup on an `@expression` member
applies to the member's kind, as its annotation says (`product_count__icontains` is refused on an
`int`); a transform (`opened__date__gt`) is not in the interface; a `Q` holds `Q` objects and
`field__lookup=value` pairs only (`Q(Exists(...))` is refused). Two attributes are deliberate
escapes, for code outside the members: `SharedQuerySet.model` (the Django model class) and
`SharedView.instance` (the model instance); a member that uses them leaves the interface.

## The rows: `shared_view`

The rows a `SharedQuerySet` gives are ordinary model instances: Django code keeps working with
them. `shared_view(instance)` wraps one in the interface: its fields read and write as on the
instance; `save()`, `delete()` and `refresh_from_db()` work; a forward or one-to-one relation gives
a view of the related row and a reverse or many-to-many relation a `SharedQuerySet`; anything
else raises `NotSharedError`. A view, and a view of a related row, are values like the instance
they wrap (`Product.shared.filter(shop=self)`, `create(shop=self.shop)`). A `@shared` member read on
the view runs with the view as `self`, so a test can run a member against exactly what Rust has:

```python
from django_orm_bridge.models import shared_view

view = shared_view(Shop.objects.get(name="Corner"))
assert view.products.filter(price_cents__gt=300).count() == 1
```

The view is Django's queryset API, not another one: a member answers on it what it answers on the
plain instance (a many-to-many manager's queryset is the manager's own, so the next filter reuses
its join as in Django), which a test checks for every member of the proof. The proof itself
(`orm_bridge parity`) runs the members on the plain instance.

The limit: the view protects what the member reaches through `self`. A member that imports a
model and calls `Model.objects` itself, or reaches Django another way, is not seen by the view; the
system checks below read the source for that, and the translator refuses what it cannot carry.

## The system checks

`manage.py check` (and every `runserver` reload) runs three checks on the generated `@shared`
members, by translating them (the translator reads the source and the models, not the database):

| Id | When |
|---|---|
| `orm_bridge.E001` | a member of a `SharedModel` cannot be translated; the message is the translator's, with its file and line |
| `orm_bridge.E002` | a member of a `SharedModel` reaches a model that is not a `SharedModel`: a relation it follows, a manager it names, a lookup across a relation, a member of a related row |
| `orm_bridge.E003` | a `SharedModel` has a field, a relation or an attribute named `shared`, which replaces the interface |
| `orm_bridge.W001` | a member that uses the database (a relation, a manager, an `@expression` member read...) on a model that is not a `SharedModel` |

E002 and W001 are what the translator finds as it follows each call ([decorators.md](decorators.md#shared-on-a-sharedmodel-members-that-use-the-database));
the export refuses the same member with the same text. W001 stays a warning so that a project can
adopt `SharedModel` model by model: such a member keeps working in Django, and the export says what
to do. A member the translator refuses for another reason gets E001 on a `SharedModel`; on another
model, W001 then comes from reading its source. Members with `rust="native"` are written in Rust by
hand and are not checked. Silence a check with Django's `SILENCED_SYSTEM_CHECKS`.

## The interface

The table is generated from `django_orm_bridge/interface.py`, the only place the list exists in
Python; `manage.py orm_bridge interface` prints it (`--format json` for tools). Each entry names
its counterpart in the Rust support crate, which a test checks against the crate's source. (Not
to be confused with the generated Rust trait `<Model>Like`, "the interface of a model", in
[generated-crate.md](generated-crate.md#the-interface-of-a-model-its-metadata-and-field-handles).)

<!-- interface: the output of `manage.py orm_bridge interface` -->
| Kind | Django | Rust (support crate) | Note |
| --- | --- | --- | --- |
| Queryset, lazy | `qs.all()` | `QuerySet::all` |  |
| Queryset, lazy | `qs.filter(...)` | `QuerySet::filter` | the lookups below, at most one relation deep |
| Queryset, lazy | `qs.exclude(...)` | `QuerySet::exclude` | as filter |
| Queryset, lazy | `qs.order_by(...)` | `QuerySet::order_by` | own fields, @expression members, Distance(field, point); no relation path, no '?' |
| Queryset, lazy | `qs.reverse()` | `QuerySet::reverse` |  |
| Queryset, lazy | `qs.distinct()` | `QuerySet::distinct` | without fields |
| Queryset, lazy | `qs[a:b]` | `QuerySet::slice` | a slice without a step; not an index |
| Queryset, lazy | `qs.none()` | `QuerySet::none` |  |
| Queryset, evaluating | `qs.get(...)` | `QuerySet::get` |  |
| Queryset, evaluating | `qs.first()` | `QuerySet::first` |  |
| Queryset, evaluating | `qs.last()` | `QuerySet::last` |  |
| Queryset, evaluating | `qs.count()` | `QuerySet::count` |  |
| Queryset, evaluating | `qs.exists()` | `QuerySet::exists` |  |
| Queryset, evaluating | `list(qs)` | `QuerySet::to_vec` | the rows; a for loop over a queryset is not translated |
| Queryset, evaluating | `qs.values_list(field, flat=True)` | `QuerySet::values_list` | one own field, flat=True |
| Queryset writes | `Model.shared.create(**fields)` | `QuerySet::create` | values, not expressions; not yet translated inside shared members |
| Queryset writes | `qs.update(**fields)` | `QuerySet::update` | own fields; values, not F expressions; not yet translated inside shared members |
| Queryset writes | `qs.delete()` | `QuerySet::delete` | not yet translated inside shared members |
| Instance | `instance.save()` | `Store::save` | generated as `model.save(&store)`; not yet translated inside shared members |
| Instance | `instance.delete()` | `Store::delete` | generated as `model.delete(&store)`; not yet translated inside shared members |
| Instance | `instance.refresh_from_db()` | `Store::get` | generated as `model.refresh_from_db(&store)`; not yet translated inside shared members |
| Instance | `self.<member>, other.<member>` | generated | another @shared member of a shared model, as a value: a method of `<Model>Shared` |
| Instance | `self.<member>; filter(<member>__gt=v), order_by('<member>')` | `Cond::Member` | an @expression member of a shared model, as a value, in a filter and in an ordering |
| Lookups | `f=v, f__exact=v` | `Op::Exact` | the default lookup |
| Lookups | `f__iexact=v` | `Op::Iexact` | text |
| Lookups | `f__contains=v` | `Op::Contains` | text |
| Lookups | `f__icontains=v` | `Op::Icontains` | text |
| Lookups | `f__startswith=v` | `Op::Startswith` | text |
| Lookups | `f__istartswith=v` | `Op::Istartswith` | text |
| Lookups | `f__endswith=v` | `Op::Endswith` | text |
| Lookups | `f__iendswith=v` | `Op::Iendswith` | text |
| Lookups | `f__gt=v` | `Op::Gt` |  |
| Lookups | `f__gte=v` | `Op::Gte` |  |
| Lookups | `f__lt=v` | `Op::Lt` |  |
| Lookups | `f__lte=v` | `Op::Lte` |  |
| Lookups | `f__in=[...]` | `Op::In` | None in the list as the Django that runs the export treats it (docs/queries.md) |
| Lookups | `f__isnull=True` | `Op::Isnull` |  |
| Lookups | `f__range=(a, b)` | `Op::Range` |  |
| Lookups | `Q(...) & Q(...)` | `Cond::And` |  |
| Lookups | `Q(...) \| Q(...)` | `Cond::Or` |  |
| Lookups | `~Q(...)` | `Cond::Not` |  |
| Relations | `self.<foreign key>` | `RelationKind::ForeignKey` | the related row |
| Relations | `self.<one-to-one field>` | `RelationKind::OneToOne` | the related row |
| Relations | `self.<related name>.<queryset method>` | `RelationKind::Reverse` | a queryset |
| Relations | `self.<related name>` | `RelationKind::ReverseOneToOne` | the related row |
| Relations | `self.<many-to-many field>.<queryset method>` | `RelationKind::ManyToMany` | a queryset |
| Relations | `filter(<relation>__<field>__<lookup>=v)` | `Cond::Via` | one relation deep |
| Geographic | `f__dwithin=(point, D(m=...))` | `Op::Dwithin` | a geography field (Django refuses a distance in metres on a geometry field); not yet translated inside shared members |
| Geographic | `f__distance_lte=(point, D(m=...))` | `Op::DistanceLte` | not yet translated inside shared members |
| Geographic | `order_by(Distance('f', point))` | `Order::Distance` | ordering by the distance to a point; not yet translated inside shared members |

| Refused | Instead |
| --- | --- |
| `F` | F expressions are not shared; give the value |
| `RawSQL` | raw SQL is not shared |
| `add` | related managers are read through a queryset; create or save the row instead |
| `aggregate` | use @expression |
| `alias` | use @expression |
| `annotate` | use @expression |
| `atomic` | transactions are not in the shared interface |
| `bulk_create` | use create() for each row |
| `bulk_update` | use save() or update() |
| `clear` | related managers are read through a queryset; delete or save the rows instead |
| `dates` | use values_list(field, flat=True) |
| `datetimes` | use values_list(field, flat=True) |
| `defer` | rows are read whole |
| `difference` | combined querysets are not shared; use Q objects |
| `earliest` | use order_by(...).first() |
| `extra` | raw SQL is not shared |
| `get_or_create` | use get() and create() |
| `in_bulk` | use filter(pk__in=...) |
| `intersection` | combined querysets are not shared; use Q objects |
| `iterator` | iterate the queryset |
| `latest` | use order_by(...).last() |
| `only` | rows are read whole |
| `prefetch_related` | a store reads related rows when they are asked for; follow the relation |
| `raw` | raw SQL is not shared |
| `remove` | related managers are read through a queryset; delete or save the row instead |
| `select_for_update` | transactions are not in the shared interface |
| `select_related` | a store reads related rows when they are asked for; follow the relation |
| `set` | related managers are read through a queryset; create, save or delete the rows instead |
| `signals` | signals are not sent by the stores |
| `union` | combined querysets are not shared; use Q objects |
| `update_or_create` | use get() and save(), or create() |
| `using` | the store decides the database |
| `values` | use values_list(field, flat=True) |
<!-- /interface -->
