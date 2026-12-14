"""The SeaORM (Rust) target."""

from .. import Target
from . import printer, types


class SeaOrm(Target):
    name = "seaorm"

    def rust_type(self, field: dict) -> str:
        return types.rust_type(field)

    def column_attrs(self, field: dict) -> list[str]:
        return types.column_attrs(field)

    def sample(self, field: dict, n: int) -> str:
        return types.sample(field, n)

    def rust_name(self, name: str, model: str | None = None) -> str:
        return types.rust_name(name, model)

    def print_expr(self, tree: dict) -> str:
        return printer.print_expr(tree)


target = SeaOrm()
