"""ORM targets. A target is a package under `targets/` whose module exposes `target`, a `Target`."""

import importlib
import pkgutil


class TargetError(Exception):
    """Something in the description that a target cannot express exactly: generation stops."""


class Target:
    name: str

    def rust_type(self, field: dict) -> str:
        """The type of a column, `Option<...>` when it is nullable."""
        raise NotImplementedError

    def column_attrs(self, field: dict) -> list[str]:
        """The items of the column's `sea_orm(...)` attribute."""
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

    def refusals(self, out) -> list[str]:
        """Why the crate already at `out` cannot take the rendered files (checked before anything
        is written): what its owner has to change in a created-once file."""
        return []

    def support(self, out, rendered) -> tuple[list[str], list[str]]:
        """The support crate the crate at `out` is locked to, against what `rendered` needs
        (`Rendered.support`): why the files cannot be written (checked before anything is), and
        notes to print once they are."""
        return [], []

    def after_write(self, out) -> list[str]:
        """Warnings about the crate at `out` once it is written: what its owner's files still need."""
        return []


# Former names of targets, still accepted, and what the command says when one is used.
_ALIASES = {"seaorm": "rust"}
ALIAS_NOTICES = {
    "seaorm": 'the target "seaorm" is now "rust" (SeaORM is its feature "seaorm"); this name goes away in 0.4',
}


def _available() -> list[str]:
    return sorted(m.name for m in pkgutil.iter_modules(__path__) if m.ispkg)


def get_target(name: str) -> Target:
    names = _available()
    name = _ALIASES.get(name, name)
    if name not in names:
        raise TargetError(f"unknown target '{name}'; available: {', '.join(names)}")
    return importlib.import_module(f"{__name__}.{name}").target
