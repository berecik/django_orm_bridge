"""Write a target's rendered files into a crate, under the two-file rule.

A generated file is rewritten on every run. A created-once file is written only when it is
absent; from then on it belongs to the developer and is never compared or overwritten.
"""

from dataclasses import dataclass, field
from pathlib import Path

# The directories whose files the generator accounts for; anything else in the crate is not ours.
GENERATED_DIR = "src/generated"
CUSTOM_DIR = "src/custom"


@dataclass
class Rendered:
    always: dict[str, str] = field(default_factory=dict)   # relative path -> content, rewritten every run
    once: dict[str, str] = field(default_factory=dict)     # relative path -> content, written when absent


def _put(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def _differs(path: Path, text: str) -> bool:
    return not path.is_file() or path.read_text(encoding="utf-8") != text


def write(rendered: Rendered, out: Path) -> None:
    """Write the files and delete the generated files no model accounts for (custom ones stay)."""
    for rel, text in rendered.always.items():
        if _differs(out / rel, text):   # an unchanged file keeps its time stamp, so cargo does not rebuild
            _put(out / rel, text)
    for rel, text in rendered.once.items():
        if not (out / rel).exists():
            _put(out / rel, text)
    for rel in orphans(rendered, out):
        if rel.startswith(GENERATED_DIR + "/"):
            (out / rel).unlink()
    generated = out / GENERATED_DIR
    for directory in sorted((d for d in generated.rglob("*") if d.is_dir()), reverse=True):
        if not any(directory.iterdir()):
            directory.rmdir()


def check(rendered: Rendered, out: Path) -> list[str]:
    """What `write` would write: each generated file that differs or is missing, each missing created-once file."""
    lines = []
    for rel, text in rendered.always.items():
        if _differs(out / rel, text):
            lines.append(f"{'differs' if (out / rel).is_file() else 'missing'}: {rel}")
    lines += [f"missing: {rel}" for rel in rendered.once if not (out / rel).is_file()]
    return lines


def orphans(rendered: Rendered, out: Path) -> list[str]:
    """The files under the generated and the custom directory that no model accounts for."""
    known = rendered.always.keys() | rendered.once.keys()
    found = []
    for directory in (GENERATED_DIR, CUSTOM_DIR):
        for path in (out / directory).rglob("*"):
            rel = path.relative_to(out).as_posix()
            if path.is_file() and rel not in known:
                found.append(rel)
    return sorted(found)
