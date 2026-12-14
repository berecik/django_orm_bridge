import difflib
import sys
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError

from django_orm_bridge.export import ExportError, describe, dumps
from django_orm_bridge import generate, parity
from django_orm_bridge.targets import TargetError, get_target

BRIDGE_CRATE = '{ git = "ssh://git@gitlab.com/marysia-app/cityexplorer/django_orm_bridge.git", tag = "v0.1.0" }'


class Command(BaseCommand):
    help = "Generate code for other ORMs from the Django models."

    def add_arguments(self, parser):
        sub = parser.add_subparsers(dest="action", required=True)
        export = sub.add_parser("export", help="Write the description file.")
        export.add_argument("--output", required=True, help="The description file to write.")
        export.add_argument("--check", action="store_true", help="Write nothing; exit 1 with a diff if the file differs.")
        export.add_argument("--database", default="default")
        gen = sub.add_parser("generate", help="Write the crate of a target from the models.")
        gen.add_argument("--target", required=True, help="The target ORM, e.g. seaorm.")
        gen.add_argument("--out", required=True, help="The crate directory.")
        gen.add_argument("--crate-name", default="django_models", help="The package name of a new crate.")
        gen.add_argument("--bridge-crate", default=BRIDGE_CRATE,
                              help="The Cargo dependency of the support crate django_orm_bridge.")
        gen.add_argument("--check", action="store_true",
                              help="Write nothing; exit 1 listing the files that differ, are missing or are stale.")
        gen.add_argument("--database", default="default")
        par = sub.add_parser("parity", help="Write the Python values of the generated shared members on every row, "
                                            "for the generated crate's parity test.")
        par.add_argument("--out", required=True, help="The JSON file to write.")
        par.add_argument("--database", default="default", help="The database whose rows are read.")

    def handle(self, *args, action, **options):
        getattr(self, f"_{action}")(**options)

    def _generate(self, target, out, crate_name, bridge_crate, check, database, **_):
        try:
            rendered = get_target(target).render(describe(database), crate_name=crate_name, bridge_crate=bridge_crate)
        except (ExportError, TargetError) as error:
            raise CommandError(str(error)) from error
        out = Path(out)
        if out.exists() and not out.is_dir():
            raise CommandError(f"--out {out} is not a directory")
        if check:
            lines = generate.check(rendered, out)
            if lines:
                self.stdout.write("\n".join(lines))
                sys.exit(1)
            return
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

    def _parity(self, out, database, **_):
        try:
            text = parity.dumps(parity.entries(database))
        except (ExportError, parity.ParityError) as error:
            raise CommandError(str(error)) from error
        path = Path(out)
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
