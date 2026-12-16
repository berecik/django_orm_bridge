"""The Rust target: plain serialisable models, SeaORM entities behind the crate's `seaorm` feature."""

from .. import Target
from . import crate, printer, types, upgrade


class Rust(Target):
    name = "rust"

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

    def render(self, description: dict, crate_name: str, bridge_crate: str):
        return crate.render(description, crate_name, bridge_crate)

    def refusals(self, out) -> list[str]:
        return upgrade.refusals(out)

    def support(self, out, rendered) -> tuple[list[str], list[str]]:
        return upgrade.support(out, rendered.support)

    def after_write(self, out) -> list[str]:
        return upgrade.after_write(out)


target = Rust()
