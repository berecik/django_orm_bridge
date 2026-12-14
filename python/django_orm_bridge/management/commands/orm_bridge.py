import difflib
import sys
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError

from django_orm_bridge.export import ExportError, describe, dumps


class Command(BaseCommand):
    help = "Generate code for other ORMs from the Django models."

    def add_arguments(self, parser):
        sub = parser.add_subparsers(dest="action", required=True)
        export = sub.add_parser("export", help="Write the description file.")
        export.add_argument("--output", required=True, help="The description file to write.")
        export.add_argument("--check", action="store_true", help="Write nothing; exit 1 with a diff if the file differs.")
        export.add_argument("--database", default="default")

    def handle(self, *args, action, **options):
        getattr(self, f"_{action}")(**options)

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
