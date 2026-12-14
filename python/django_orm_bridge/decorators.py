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


def shared(func=None, *, rust: Rust = "generated"):
    """Mark a method (or the function under a `@property`) as shared with the target ORM."""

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
        queryset = type(instance)._default_manager.filter(pk=instance.pk)
        return queryset.annotate(_bridge_value=self.expr).values_list("_bridge_value", flat=True).get()

    def __set__(self, instance, value):
        instance.__dict__[self.name] = value


def expression(expr, *, rust: Rust = "generated"):
    def decorate(func):
        member = Member(
            name=func.__name__, kind="expression", rust=rust, returns=_returns(func), expr=expr
        )
        return Expression(member)

    return decorate


def members_of(model) -> list[Member]:
    """The bridge members declared on `model`, in declaration order."""
    found = []
    for value in vars(model).values():
        if isinstance(value, Expression):
            found.append(value.member)
        elif isinstance(value, property):
            member = getattr(value.fget, "__orm_bridge__", None)
            if member:
                found.append(member)
        elif member := getattr(value, "__orm_bridge__", None):
            found.append(member)
    return found
