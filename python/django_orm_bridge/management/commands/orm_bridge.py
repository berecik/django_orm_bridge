import difflib
import json
import sys
import tomllib
from pathlib import Path

from django.core.management.base import BaseCommand, CommandError

from django_orm_bridge.export import ExportError, describe, dumps
from django_orm_bridge import explain, generate, parity
from django_orm_bridge.targets import ALIAS_NOTICES, TargetError, get_target

DEFAULT_CRATE_NAME = "django_models"
BRIDGE_CRATE = '"0.3"'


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
        export.add_argument("--format", choices=("text", "json"), default="text",
                            help="With --check: json prints a JSON object of the files by kind.")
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
        gen.add_argument("--format", choices=("text", "json"), default="text",
                         help="With --check: json prints a JSON object of the files by kind (differs, missing, "
                              "stale, not_generated, and refused: what Cargo.toml lacks).")
        exp = sub.add_parser("explain", help="What the tool makes of a model or a member, without generating.")
        exp.add_argument("name", help="<app.Model> or <app.Model>.<member>")
        exp.add_argument("--format", choices=("text", "json"), default="text")
        exp.add_argument("--database", default="default")
        par = sub.add_parser("parity", help="Write the Python values of the generated shared members on every row, "
                                            "for the generated crate's parity test, and the rows themselves, for "
                                            "its serde test.")
        par.add_argument("--out", help="The JSON file of the members' values to write.")
        par.add_argument("--rows", help="The JSON file to write every row of every model to, in the JSON form of "
                                        "the models, for the generated crate's serde test.")
        par.add_argument("--database", default="default", help="The database whose rows are read.")

    def handle(self, *args, action, **options):
        getattr(self, f"_{action}")(**options)

    def _json(self, value) -> None:
        self.stdout.write(json.dumps(value, indent=2, sort_keys=True, ensure_ascii=False))

    def _explain(self, name, format, database, **_):
        try:
            found = explain.explain(name, database)
        except explain.ExplainError as error:
            raise CommandError(str(error)) from error
        if format == "json":
            self._json(found)
        else:
            self.stdout.write(explain.text(found))
        if found.get("refused"):
            sys.exit(1)

    def _generate(self, target, out, crate_name, bridge_crate, check, database, format="text", **_):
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
            lines = generate.check(rendered, out)
            if format == "json" and (lines or refused):
                found = {kind: [] for kind in ("differs", "missing", "stale", "not_generated")}
                for line in lines:
                    kind, rel = line.split(": ", 1)
                    found[kind.replace(" ", "_")].append(rel)
                self._json({**found, "refused": refused})
                sys.exit(1)
            if lines + refused:
                raise CommandError("\n".join(lines + refused))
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

    def _export(self, output, check, database, format="text", **_):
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
        if current != text and format == "json":
            self._json({"differs": [output] if path.exists() else [], "missing": [] if path.exists() else [output],
                        "stale": [], "not_generated": []})
            sys.exit(1)
        if current != text:
            diff = difflib.unified_diff(
                current.splitlines(keepends=True), text.splitlines(keepends=True),
                fromfile=f"{output} (on disk)", tofile=f"{output} (from the models)",
            )
            self.stdout.write("".join(diff))
            sys.exit(1)
