"""ORM targets. A target is a package under `targets/` whose module exposes `target`, a `Target`."""

import importlib
import pkgutil

from django.core.management import CommandError


class TargetError(Exception):
    """Something in the description that a target cannot express exactly: generation stops."""


class Target:
    name: str

    def rust_type(self, field: dict) -> str:
        """The type of a column, `Option<...>` when it is nullable."""
        raise NotImplementedError

    def column_attrs(self, field: dict) -> list[str]:
        """The items of the column's `#[sea_orm(...)]` attribute."""
        raise NotImplementedError

    def sample(self, field: dict, n: int) -> str:
        """An expression of a valid value of the column, distinct per `n` where the type allows."""
        raise NotImplementedError

    def print_expr(self, tree: dict) -> str:
        """The expression of a `@shared` member's tree, in the target's language."""
        raise NotImplementedError

    def render(self, description: dict, crate_name: str, bridge_crate: str):
        """The files of a crate for a description: a `generate.Rendered`."""
        raise NotImplementedError


def _available() -> list[str]:
    return sorted(m.name for m in pkgutil.iter_modules(__path__) if m.ispkg)


def get_target(name: str) -> Target:
    names = _available()
    if name not in names:
        raise CommandError(f"unknown target '{name}'; available: {', '.join(names)}")
    return importlib.import_module(f"{__name__}.{name}").target
