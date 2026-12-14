import difflib
import sys
import tomllib
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError

from django_orm_bridge.export import ExportError, describe, dumps
from django_orm_bridge import generate, parity
from django_orm_bridge.targets import ALIAS_NOTICES, TargetError, get_target

DEFAULT_CRATE_NAME = "django_models"
BRIDGE_CRATE = '{ git = "https://github.com/berecik/django_orm_bridge.git", tag = "v0.2.0" }'


def _crate_name(out: Path) -> str:
    """The package name in `<out>/Cargo.toml` (the generated tests name the crate, so `--check` and a
    rewrite must use the name it was created with); `django_models` for a new crate."""
    manifest = out / "Cargo.toml"
    if not manifest.is_file():
        return DEFAULT_CRATE_NAME
    try:
        name = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]["name"]
    except (tomllib.TOMLDecodeError, UnicodeDecodeError, KeyError, TypeError):
        name = None
    if not isinstance(name, str):
        raise CommandError(f"{manifest} names no package; pass --crate-name")
    return name


class Command(BaseCommand):
    help = "Generate code for other ORMs from the Django models."

    def add_arguments(self, parser):
        sub = parser.add_subparsers(dest="action", required=True)
        export = sub.add_parser("export", help="Write the description file.")
        export.add_argument("--output", required=True, help="The description file to write.")
        export.add_argument("--check", action="store_true", help="Write nothing; exit 1 with a diff if the file differs.")
        export.add_argument("--database", default="default")
        gen = sub.add_parser("generate", help="Write the crate of a target from the models.")
        gen.add_argument("--target", required=True, help="The target, e.g. rust.")
        gen.add_argument("--out", required=True, help="The crate directory.")
        gen.add_argument("--crate-name", help="The package name of the crate: by default the name in "
                                               "<out>/Cargo.toml, or django_models for a new crate.")
        gen.add_argument("--bridge-crate", default=BRIDGE_CRATE,
                              help="The Cargo dependency of the support crate django_orm_bridge.")
        gen.add_argument("--check", action="store_true",
                              help="Write nothing; exit 1 listing the files that differ, are missing or are stale, "
                                   "and what Cargo.toml lacks.")
        gen.add_argument("--database", default="default")
        par = sub.add_parser("parity", help="Write the Python values of the generated shared members on every row, "
                                            "for the generated crate's parity test, and the rows themselves, for "
                                            "its serde test.")
        par.add_argument("--out", help="The JSON file of the members' values to write.")
        par.add_argument("--rows", help="The JSON file to write every row of every model to, in the JSON form of "
                                        "the models, for the generated crate's serde test.")
        par.add_argument("--database", default="default", help="The database whose rows are read.")

    def handle(self, *args, action, **options):
        getattr(self, f"_{action}")(**options)

    def _generate(self, target, out, crate_name, bridge_crate, check, database, **_):
        out = Path(out)
        if out.exists() and not out.is_dir():
            raise CommandError(f"--out {out} is not a directory")
        if target in ALIAS_NOTICES:
            self.stderr.write(ALIAS_NOTICES[target])
        crate_name = crate_name or _crate_name(out)
        try:
            chosen = get_target(target)
            rendered = chosen.render(describe(database), crate_name=crate_name, bridge_crate=bridge_crate)
        except (ExportError, TargetError) as error:
            raise CommandError(str(error)) from error
        for warning in rendered.warnings:
            self.stderr.write(f"warning: {warning}")
        # what the owner's created-once files must change first: refused before anything is written
        refused = chosen.refusals(out)
        if check:
            lines = generate.check(rendered, out) + refused
            if lines:
                raise CommandError("\n".join(lines))
            return
        if refused:
            raise CommandError("\n".join(refused))
        gone = [rel for rel in generate.orphans(rendered, out) if rel.startswith(generate.CUSTOM_DIR + "/")]
        foreign = generate.foreign(rendered, out)
        try:
            generate.write(rendered, out)
        except generate.NotGenerated as error:
            raise CommandError(str(error)) from error
        for rel in gone:
            self.stdout.write(f"kept: {rel} (its model is gone)")
        for rel in foreign:
            self.stdout.write(f"kept: {rel} (not a generated file)")
        for warning in chosen.after_write(out):
            self.stderr.write(f"warning: {warning}")

    def _parity(self, out, rows, database, **_):
        if not out and not rows:
            raise CommandError("pass --out, --rows or both")
        try:
            texts = [(out, parity.dumps(parity.entries(database)))] if out else []
            texts += [(rows, parity.dumps(parity.rows(database)))] if rows else []
        except (ExportError, parity.ParityError) as error:
            raise CommandError(str(error)) from error
        for name, text in texts:
            path = Path(name)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")

    def _export(self, output, check, database, **_):
        try:
            text = dumps(describe(database))
        except ExportError as error:
            raise CommandError(str(error)) from error
        path = Path(output)
        if not check:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text, encoding="utf-8")
            return
        current = path.read_text(encoding="utf-8") if path.exists() else ""
        if current != text:
            diff = difflib.unified_diff(
                current.splitlines(keepends=True), text.splitlines(keepends=True),
                fromfile=f"{output} (on disk)", tofile=f"{output} (from the models)",
            )
            self.stdout.write("".join(diff))
            sys.exit(1)
