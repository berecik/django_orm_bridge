"""`SharedModel`: a Django model whose members may use the ORM through the shared interface only.

`Model.shared` is the model's rows through the shared interface (`interface.py`): the calls the
Rust support crate has too, and nothing else. A member written against it computes in Python what
its translation computes in Rust. `objects` stays Django's: the class adds no field, no manager
Django knows of, and needs no migration.

What `Model.shared` gives is a `SharedQuerySet`, a wrapper and not a `QuerySet` subclass, so no
other method leaks through; any other name raises `NotSharedError`. The rows that come out of it
are ordinary model instances: `shared_view(instance)` wraps one so that its relations give
`SharedQuerySet`s too and its members run against the view, exactly what Rust has.
"""

from django.core.exceptions import FieldDoesNotExist
from django.db import models
from django.db.models import OuterRef, Q, Subquery
from django.db.models.constants import LOOKUP_SEP

from . import interface
from .decorators import members_of


class NotSharedError(Exception):
    """A call outside the shared interface: `QuerySet.annotate is not in the shared interface
    (django_orm_bridge): use @expression`."""


def _refuse(owner: str, name: str):
    raise NotSharedError(interface.message(owner, name))


def is_shared_model(model) -> bool:
    """Whether `model` (a class) adopts `SharedModel`."""
    return isinstance(model, type) and issubclass(model, SharedModel)


# --- what a filter, an ordering and a write may hold ----------------------------------------------

_TEXT = frozenset(["CharField", "TextField", "SlugField", "EmailField", "URLField", "FilePathField",
                   "FileField", "ImageField", "GenericIPAddressField"])
_TEXT_LOOKUPS = frozenset(["iexact", "contains", "icontains", "startswith", "istartswith", "endswith",
                           "iendswith"])
_ORDERING_LOOKUPS = frozenset(["gt", "gte", "lt", "lte", "range"])
_NOT_ORDERED = frozenset(["BooleanField", "JSONField", "BinaryField", "GenericIPAddressField"])


def _is_geometry(field) -> bool:
    return hasattr(field, "geom_type")


def _check_value(owner: str, value, where: str):
    """The value Django gets: a view as its instance (`filter(shop=self)` inside a view), the
    items of a list likewise. Refuse a value that is not a value: an `F`, an expression, a
    queryset."""
    if isinstance(value, SharedView):
        return value.instance
    if isinstance(value, SharedQuerySet) or hasattr(value, "resolve_expression"):
        what = "F" if type(value).__name__ == "F" else type(value).__name__
        raise NotSharedError(f"{owner}: {where} is a {what}, which is not in the shared interface "
                             f"(django_orm_bridge): {interface.reason('F') if what == 'F' else 'give a value'}")
    if isinstance(value, (list, tuple, set, frozenset)):
        return type(value)(_check_value(owner, item, where) for item in value)
    return value


def _values(owner: str, args, kwargs):
    """The conditions or fields with every view unwrapped to its instance (checked)."""

    def q(node):
        found = Q(*[q(c) if isinstance(c, Q) else (c[0], _check_value(owner, c[1], c[0])) for c in node.children],
                  _connector=node.connector, _negated=node.negated)
        return found

    return ([q(a) if isinstance(a, Q) else a for a in args],
            {k: _check_value(owner, v, k) for k, v in kwargs.items()})


def _check_lookup_on(owner: str, field, lookup: str, key: str):
    """A lookup of the interface that applies to the field's kind, as the support crate's
    `Op::applies_to` decides."""
    if interface.lookup(lookup) is None:
        raise NotSharedError(f"{owner}: the lookup {lookup} ({key}) is not in the shared interface "
                             "(django_orm_bridge)")
    kind = field.get_internal_type() if field is not None else None
    geometry = field is not None and _is_geometry(field)
    if lookup in ("dwithin", "distance_lte"):
        ok = geometry
    elif lookup in ("exact", "in"):
        ok = not geometry
    elif lookup in _TEXT_LOOKUPS:
        ok = kind in _TEXT or field is None
    elif lookup in _ORDERING_LOOKUPS:
        ok = not geometry and kind not in _NOT_ORDERED
    else:   # isnull
        ok = True
    if not ok:
        raise NotSharedError(f"{owner}: the lookup {lookup} does not apply to the field {key.split(LOOKUP_SEP)[0]} "
                             f"({kind}) in the shared interface (django_orm_bridge)")


def _check_member_lookup(model, owner: str, name: str, lookup: str):
    """A lookup on an `@expression` member that applies to the member's kind (its annotation), as
    the typed handle of the member has it in Rust."""
    from .translate import _scalar_of, returns_of

    member = next(m for m in members_of(model) if m.name == name)
    kind = _scalar_of(returns_of(member))
    base = kind["optional"] if isinstance(kind, dict) else kind
    if (lookup in _TEXT_LOOKUPS and base != "str") or (lookup in _ORDERING_LOOKUPS and base == "bool") \
            or (lookup in ("dwithin", "distance_lte")):
        raise NotSharedError(f"{owner}: the lookup {lookup} does not apply to the @expression member {name} "
                             f"({base}) in the shared interface (django_orm_bridge)")


def _expression_names(model) -> set[str]:
    return {m.name for m in members_of(model) if m.kind == "expression"}


def _target_field(model, name: str):
    """A field of the model's own table by name or attname (`pk` too); None when there is none."""
    if name == "pk":
        return model._meta.pk
    try:
        field = model._meta.get_field(name)
    except FieldDoesNotExist:
        field = next((f for f in model._meta.concrete_fields if f.attname == name), None)
    return field


def _is_relation(field, name: str) -> bool:
    """Whether `name` reaches related rows through `field`, rather than naming a column of the
    model's own table (`shop_id`, the key of `shop`, is a column)."""
    if not field.is_relation:
        return False
    return field.many_to_many or field.one_to_many or not field.concrete or field.attname != name


def _check_key(model, owner: str, key: str, value, members: set[str]):
    """A filter's `key=value`: an own field, an `@expression` member or one relation deep, then a
    lookup of the interface; a value that is a value."""
    _check_value(owner, value, key)
    parts = key.split(LOOKUP_SEP)
    # None in an `__in` list of an own field is Django's (the translator carries it as the Django
    # that runs the export: docs/queries.md); across a relation it is not translated
    if parts[-1] == "in" and len(parts) > 2 and isinstance(value, (list, tuple, set, frozenset)) and None in value:
        raise NotSharedError(f"{owner}: {key}: None in an __in list across a relation is not in the shared "
                             "interface (django_orm_bridge)")
    head = parts[0]
    if head in members:
        if len(parts) > 2:
            raise NotSharedError(f"{owner}: {key}: an @expression member takes a lookup, not a path")
        lookup = parts[1] if len(parts) == 2 else "exact"
        _check_lookup_on(owner, None, lookup, key)
        _check_member_lookup(model, owner, head, lookup)
        return
    field = _target_field(model, head)
    if field is None:
        raise NotSharedError(f"{owner}: {key}: {head} is not a field of {model._meta.label}")
    rest = parts[1:]
    if _is_relation(field, head):
        target = field.related_model
        if not is_shared_model(target):
            raise NotSharedError(f"{owner}: {key} reaches {target._meta.label}, which is not a SharedModel "
                                 "(django_orm_bridge)")
        if not rest or (len(rest) == 1 and interface.lookup(rest[0]) is not None):
            lookup = rest[0] if rest else "exact"
            _check_lookup_on(owner, target._meta.pk if lookup != "isnull" else None, lookup, key)
            return
        inner = _target_field(target, rest[0])
        if inner is None:
            raise NotSharedError(f"{owner}: {key}: {rest[0]} is not a field of {target._meta.label}")
        crosses = len(rest) > 2 or (_is_relation(inner, rest[0]) and (
            not (inner.concrete and (inner.many_to_one or inner.one_to_one))
            or (len(rest) == 2 and interface.lookup(rest[1]) is None)))
        if crosses:
            raise NotSharedError(f"{owner}: {key} crosses more than one relation, which the shared interface "
                                 "(django_orm_bridge) does not")
        lookup = rest[1] if len(rest) == 2 else "exact"
        _check_lookup_on(owner, inner.target_field if inner.is_relation else inner, lookup, key)
        return
    if len(rest) > 1:
        if interface.lookup(rest[0]) is None:
            raise NotSharedError(f"{owner}: the transform {rest[0]} ({key}) is not in the shared interface "
                                 "(django_orm_bridge)")
        raise NotSharedError(f"{owner}: {key}: {head} is not a relation")
    lookup = rest[0] if rest else "exact"
    _check_lookup_on(owner, field.target_field if field.is_relation else field, lookup, key)


def _check_q(model, owner: str, q, members: set[str]):
    if q.connector not in (Q.AND, Q.OR):
        raise NotSharedError(f"{owner}: Q(...) {q.connector} Q(...) is not in the shared interface "
                             "(django_orm_bridge): use &, | and ~")
    for child in q.children:
        if isinstance(child, Q):
            _check_q(model, owner, child, members)
        elif isinstance(child, tuple) and len(child) == 2 and isinstance(child[0], str):
            _check_key(model, owner, child[0], child[1], members)
        else:
            raise NotSharedError(f"{owner}: {type(child).__name__} in a Q: a condition is a Q object or a lookup "
                                 "(field__lookup=value) in the shared interface (django_orm_bridge)")


def _conditions(model, owner: str, args, kwargs) -> set[str]:
    """Check the arguments of a filter; the `@expression` members they name."""
    members = _expression_names(model)
    for arg in args:
        if not isinstance(arg, Q):
            raise NotSharedError(f"{owner}: a positional condition must be a Q object, not {type(arg).__name__}")
        _check_q(model, owner, arg, members)
    for key, value in kwargs.items():
        _check_key(model, owner, key, value, members)
    named = set()

    def collect(q):
        for child in q.children:
            if isinstance(child, Q):
                collect(child)
            else:
                named.add(child[0].split(LOOKUP_SEP)[0])

    collect(Q(*args, **kwargs))
    return named & members


def _distance(model, owner: str, key):
    """An ordering by `Distance(<geometry field>, <point>)`, possibly `.asc()` or `.desc()`."""
    from django.contrib.gis.db.models.functions import Distance
    from django.db.models.expressions import OrderBy

    inner = key.expression if isinstance(key, OrderBy) else key
    if isinstance(key, OrderBy) and (key.nulls_first or key.nulls_last):
        raise NotSharedError(f"{owner}: nulls_first and nulls_last are not in the shared interface (django_orm_bridge)")
    if not isinstance(inner, Distance):
        raise NotSharedError(f"{owner}: order_by({key!r}): only field names, @expression members and "
                             "Distance(field, point) are in the shared interface (django_orm_bridge)")
    source, point = inner.get_source_expressions()[:2]
    name = getattr(source, "name", None)
    field = _target_field(model, name) if name else None
    if field is None or not _is_geometry(field) or not hasattr(getattr(point, "value", None), "geom_type") \
            or len(inner.get_source_expressions()) != 2 or getattr(inner, "spheroid", None) is not None \
            or getattr(inner, "extra", None):
        raise NotSharedError(f"{owner}: order_by(Distance(...)) takes a geometry field of {model._meta.label} "
                             "and a point, and nothing else (no spheroid), in the shared interface (django_orm_bridge)")


def _ordering(model, owner: str, keys) -> set[str]:
    """Check the keys of an ordering; the `@expression` members they name."""
    members = _expression_names(model)
    named = set()
    for key in keys:
        if not isinstance(key, str):
            _distance(model, owner, key)
            continue
        name = key.removeprefix("-")
        if name == "?":
            raise NotSharedError(f"{owner}: order_by('?') is not in the shared interface (django_orm_bridge)")
        if name in members:
            named.add(name)
            continue
        field = _target_field(model, name) if LOOKUP_SEP not in name else None
        if field is None or (_is_relation(field, name) and not field.primary_key):
            raise NotSharedError(f"{owner}: order_by({key!r}): only the model's own fields are in the shared "
                                 "interface (django_orm_bridge), no relation path")
    return named


def _with_members(queryset, names):
    """The queryset with the `@expression` members `names` as annotations of the same name,
    computed as the export compiles them: a subquery on the row, so other joins do not change them."""
    model = queryset.model
    members = {m.name: m for m in members_of(model) if m.kind == "expression"}
    found = {}
    for name in sorted(names):
        if name in queryset.query.annotations:
            continue
        inner = model._base_manager.filter(pk=OuterRef("pk")).annotate(_v=members[name].expr).values("_v")
        found[name] = Subquery(inner)
    return queryset.annotate(**found) if found else queryset


class SharedQuerySet:
    """A Django queryset seen through the shared interface: the methods of `interface.QUERYSET`,
    each returning a `SharedQuerySet` (lazy) or the values Django gives (evaluating, writes)."""

    __slots__ = ("_queryset", "_fresh")

    def __init__(self, queryset, fresh=None):
        object.__setattr__(self, "_queryset", queryset)
        # a related manager's own queryset: its `.all()` is that queryset, not a step more (Django's
        # `manager.all()`), so the next filter still reuses the manager's join as Django's does; it
        # holds the related manager, which is not iterable (Django raises)
        object.__setattr__(self, "_fresh", fresh)

    @property
    def model(self):
        return self._queryset.model

    def _owner(self, name=None) -> str:
        return f"{self.model.__name__}.shared" + (f".{name}" if name else "")

    def __getattr__(self, name):
        if name.startswith("_"):
            raise AttributeError(name)
        _refuse("QuerySet", name)

    def __setattr__(self, name, value):
        raise AttributeError(f"{type(self).__name__} is read-only")

    def __repr__(self):
        return f"<SharedQuerySet {self._queryset!r}>"

    def __bool__(self):
        raise NotSharedError(interface.message("QuerySet", "__bool__") + ": use exists()")

    def _wrap(self, queryset):
        return SharedQuerySet(queryset)

    # --- lazy ---

    def all(self):
        if self._fresh is not None:
            return SharedQuerySet(self._queryset)
        return self._wrap(self._queryset.all())

    def filter(self, *args, **kwargs):
        members = _conditions(self.model, self._owner("filter"), args, kwargs)
        args, kwargs = _values(self._owner("filter"), args, kwargs)
        return self._wrap(_with_members(self._queryset, members).filter(*args, **kwargs))

    def exclude(self, *args, **kwargs):
        members = _conditions(self.model, self._owner("exclude"), args, kwargs)
        args, kwargs = _values(self._owner("exclude"), args, kwargs)
        return self._wrap(_with_members(self._queryset, members).exclude(*args, **kwargs))

    def order_by(self, *keys):
        members = _ordering(self.model, self._owner("order_by"), keys)
        return self._wrap(_with_members(self._queryset, members).order_by(*keys))

    def reverse(self):
        return self._wrap(self._queryset.reverse())

    def distinct(self, *fields):
        if fields:
            raise NotSharedError(f"{self._owner('distinct')}: distinct(*fields) is not in the shared interface "
                                 "(django_orm_bridge): use distinct()")
        return self._wrap(self._queryset.distinct())

    def none(self):
        return self._wrap(self._queryset.none())

    def __getitem__(self, key):
        if self._fresh is not None:
            raise TypeError(f"'{type(self._fresh).__name__}' object is not subscriptable")
        if not isinstance(key, slice):
            raise NotSharedError(interface.message("QuerySet", f"[{key!r}]") + ": use [a:b] or first()")
        if key.step is not None:
            raise NotSharedError(interface.message("QuerySet", "[a:b:step]") + ": use [a:b]")
        return self._wrap(self._queryset[key])

    # --- evaluating ---

    def get(self, *args, **kwargs):
        members = _conditions(self.model, self._owner("get"), args, kwargs)
        args, kwargs = _values(self._owner("get"), args, kwargs)
        return _with_members(self._queryset, members).get(*args, **kwargs)

    def first(self):
        return self._queryset.first()

    def last(self):
        return self._queryset.last()

    def count(self) -> int:
        return self._queryset.count()

    def exists(self) -> bool:
        return self._queryset.exists()

    def __iter__(self):
        if self._fresh is not None:
            raise TypeError(f"'{type(self._fresh).__name__}' object is not iterable")
        return iter(list(self._queryset))

    def values_list(self, *fields, flat=False):
        if len(fields) != 1 or not flat:
            raise NotSharedError(f"{self._owner('values_list')}: only values_list(field, flat=True) is in the "
                                 "shared interface (django_orm_bridge)")
        field = _target_field(self.model, fields[0]) if LOOKUP_SEP not in fields[0] else None
        if field is None or (_is_relation(field, fields[0]) and not field.primary_key):
            raise NotSharedError(f"{self._owner('values_list')}: {fields[0]} is not a field of the model's own "
                                 "table")
        return list(self._queryset.values_list(fields[0], flat=True))

    # --- writes ---

    def _check_fields(self, name, fields: dict):
        for key, value in fields.items():
            _check_value(self._owner(name), value, key)
            field = _target_field(self.model, key) if LOOKUP_SEP not in key else None
            if field is None or field.many_to_many or not field.concrete:
                raise NotSharedError(f"{self._owner(name)}: {key} is not a field of the model's own table")

    def create(self, **fields):
        self._check_fields("create", fields)
        return self._queryset.create(**_values(self._owner("create"), (), fields)[1])

    def update(self, **fields):
        self._check_fields("update", fields)
        return self._queryset.update(**_values(self._owner("update"), (), fields)[1])

    def delete(self):
        return self._queryset.delete()


class SharedManager:
    """`Model.shared`: every row of the model through the shared interface, as the Rust
    `Model::objects(&store)` has them (all rows: a custom default manager that leaves rows out is
    not followed). A descriptor, not a Django manager: it never becomes the default manager nor
    the base manager, and `objects` stays Django's."""

    def __set_name__(self, owner, name):
        self.name = name

    def __get__(self, instance, owner=None):
        if instance is not None:
            raise AttributeError(f"{owner.__name__}.shared is not accessible via {owner.__name__} instances; "
                                 "use shared_view(instance)")
        if owner._meta.abstract:
            raise AttributeError(f"{owner.__name__} is abstract: it has no rows")
        # every row: Django's own QuerySet, neither the default manager nor a base manager the
        # model names (Meta.base_manager_name), which may leave rows out
        return SharedQuerySet(models.QuerySet(owner))


class SharedModel(models.Model):
    """A model whose members use the ORM through the shared interface only (`Model.shared`), so the
    generator can carry them to Rust. Abstract, without fields: adopting it needs no migration."""

    shared = SharedManager()

    class Meta:
        abstract = True


# --- an instance seen through the interface -------------------------------------------------------


class SharedView:
    """An instance seen through the shared interface: its fields and members, its relations as
    `SharedQuerySet`s or as views of the related row, `save`, `delete` and `refresh_from_db`;
    nothing else. A `@shared` member read on the view runs with the view as `self`."""

    __slots__ = ("_instance",)

    def __init__(self, instance):
        model = type(instance)
        if not is_shared_model(model):
            raise NotSharedError(f"{model._meta.label} is not a SharedModel (django_orm_bridge)")
        object.__setattr__(self, "_instance", instance)

    @property
    def instance(self):
        """The model instance the view wraps."""
        return self._instance

    def __repr__(self):
        return f"<SharedView {self._instance!r}>"

    def __eq__(self, other):
        other = other._instance if isinstance(other, SharedView) else other
        return self._instance == other

    def __hash__(self):
        return hash(self._instance)

    def _field(self, name):
        meta = type(self._instance)._meta
        try:
            return meta.get_field(name)
        except FieldDoesNotExist:
            return None

    def __getattr__(self, name):
        # what Django and Python probe with hasattr (resolve_expression, _meta, _prepare...) is
        # absent, as on any value that is not an expression
        if name.startswith("_") or name == "resolve_expression":
            raise AttributeError(name)
        instance = self._instance
        model = type(instance)
        owner = model.__name__
        if name in ("save", "delete", "refresh_from_db"):
            return getattr(instance, name)
        member = next((m for m in members_of(model) if m.name == name), None)
        if member is not None:
            if member.kind == "expression":
                return getattr(instance, name)
            static = next((vars(k)[name] for k in model.__mro__ if name in vars(k)), None)
            if isinstance(static, property):
                return static.fget(self)
            return member.func.__get__(self, model)
        if name == "pk" or any(f.attname == name for f in model._meta.concrete_fields):
            return getattr(instance, name)
        # a reverse relation is read by its accessor name (`product_set`), which get_field does not know
        field = next((r for r in model._meta.related_objects if r.get_accessor_name() == name), None) \
            or self._field(name)
        if field is None or not field.is_relation:
            _refuse(owner, name)
        target = field.related_model
        if not is_shared_model(target):
            raise NotSharedError(f"{owner}.{name} reaches {target._meta.label}, which is not a SharedModel "
                                 "(django_orm_bridge)")
        if field.many_to_many or field.one_to_many:
            # the manager's queryset as Django's `self.<relation>.all()` gives it (the view must not
            # change a result: one `.all()` more would drop the many-to-many join's reuse)
            manager = getattr(instance, name)
            return SharedQuerySet(manager.get_queryset(), fresh=manager)
        related = getattr(instance, name)
        return None if related is None else SharedView(related)

    def __setattr__(self, name, value):
        model = type(self._instance)
        if name != "pk" and not any(f.attname == name or f.name == name for f in model._meta.concrete_fields):
            _refuse(model.__name__, name)
        setattr(self._instance, name, _check_value(model.__name__, value, name))


def shared_view(instance) -> SharedView:
    """`instance` seen through the shared interface: its relations give `SharedQuerySet`s (or views
    of the related row), its `@shared` members run with the view as `self`, and any other method
    raises `NotSharedError`. What a member can reach in Rust, so a test can run it against that."""
    return instance if isinstance(instance, SharedView) else SharedView(instance)


__all__ = ["NotSharedError", "SharedManager", "SharedModel", "SharedQuerySet", "SharedView",
           "is_shared_model", "shared_view"]
