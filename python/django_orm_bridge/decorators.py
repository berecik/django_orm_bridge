"""Decorators marking model members whose logic is carried to the target ORM."""

from dataclasses import dataclass
from typing import Any, Literal

Rust = Literal["generated", "native"]


@dataclass
class Member:
    name: str
    kind: Literal["shared", "expression"]
    rust: Rust
    returns: Any
    func: Any = None
    expr: Any = None


def _returns(func) -> Any:
    annotations = getattr(func, "__annotations__", {})
    if "return" not in annotations:
        qualname = getattr(func, "__qualname__", repr(func))
        raise TypeError(f"{qualname}: a return type annotation is required")
    return annotations["return"]


def _check_rust(rust) -> None:
    if rust not in ("generated", "native"):
        raise ValueError(f'rust must be "generated" or "native", not {rust!r}')


def shared(func=None, *, rust: Rust = "generated"):
    """Mark a method (or the function under a `@property`) as shared with the target ORM."""
    _check_rust(rust)

    def mark(f):
        f.__orm_bridge__ = Member(
            name=f.__name__, kind="shared", rust=rust, returns=_returns(f), func=f
        )
        return f

    return mark if func is None else mark(func)


class Expression:
    """Data descriptor: a value computed by the database from `expr`."""

    def __init__(self, member: Member):
        self.member = member
        self.expr = member.expr
        self.name = member.name

    def __get__(self, instance, owner=None):
        if instance is None:
            return self
        if self.name in instance.__dict__:
            return instance.__dict__[self.name]
        if instance.pk is None:
            raise AttributeError(f"{type(instance).__name__}.{self.name} needs a saved row")
        # the export compiles the expression on `_base_manager` too: a default manager may filter rows out
        queryset = type(instance)._base_manager.filter(pk=instance.pk)
        return queryset.annotate(_bridge_value=self.expr).values_list("_bridge_value", flat=True).get()

    def __set__(self, instance, value):
        instance.__dict__[self.name] = value


def expression(expr, *, rust: Rust = "generated"):
    _check_rust(rust)

    def decorate(func):
        member = Member(
            name=func.__name__, kind="expression", rust=rust, returns=_returns(func), func=func, expr=expr
        )
        return Expression(member)

    return decorate


def _member_of(value) -> Member | None:
    if isinstance(value, Expression):
        return value.member
    if isinstance(value, property):
        value = value.fget
    return getattr(value, "__orm_bridge__", None)


def members_of(model) -> list[Member]:
    """The bridge members of `model`, inherited ones included, in declaration order.

    A subclass overrides a base member by name; overriding without a decorator removes it.
    """
    found: dict[str, Member | None] = {}
    for klass in reversed(model.__mro__):
        for name, value in vars(klass).items():
            member = _member_of(value)
            if member is not None:
                found[name] = member
            elif name in found:
                found[name] = None
    return [m for m in found.values() if m is not None]
