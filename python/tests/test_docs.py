"""The documentation stays whole: `llms-full.txt` is what its script writes, every docs page is
indexed everywhere, every link between the files resolves to a file and heading that exist, and
the README's code is the example's. Standard library only; no database, no Cargo."""

import importlib.util
import re
from pathlib import Path

import pytest

from tests.helpers import PYTHON, REPO

RAW = "https://raw.githubusercontent.com/berecik/django_orm_bridge/main/"
GITHUB = re.compile(r"https://github\.com/berecik/django_orm_bridge/(?:blob|tree)/main/(.*)")
CHECKED = ["README.md", "AGENTS.md", "llms.txt", "CONTRIBUTING.md", "examples/library/README.md",
           *sorted(str(p.relative_to(REPO)) for p in (REPO / "docs").glob("*.md"))]
LINK = re.compile(r"\]\(([^)\s]+)\)")


def _script():
    spec = importlib.util.spec_from_file_location("build_llms_full", PYTHON / "scripts" / "build_llms_full.py")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def prose(text: str) -> str:
    """The text without fenced code blocks and inline code, where a `[x](y)` is no link."""
    text = re.sub(r"^```.*?^```", "", text, flags=re.MULTILINE | re.DOTALL)
    return re.sub(r"`[^`\n]*`", "", text)


def slug(heading: str) -> str:
    """GitHub's anchor of a heading: lower case, punctuation dropped (not `-` or `_`), spaces to `-`."""
    text = re.sub(r"`|\*\*", "", heading.strip().lower())
    return re.sub(r"[^\w\- ]", "", text).replace(" ", "-")


def anchors(path: Path) -> set[str]:
    found, seen = set(), {}
    for line in re.sub(r"^```.*?^```", "", path.read_text(encoding="utf-8"), flags=re.MULTILINE | re.DOTALL).splitlines():
        if m := re.match(r"#{1,6} (.+)", line):
            base = slug(m[1])
            n = seen.get(base, 0)
            seen[base] = n + 1
            found.add(base if n == 0 else f"{base}-{n}")
    return found


def test_llms_full_is_what_the_script_writes():
    assert (REPO / "llms-full.txt").read_text(encoding="utf-8") == _script().build(), \
        "llms-full.txt is not current: run python3 python/scripts/build_llms_full.py"


def test_every_docs_page_is_indexed_everywhere():
    pages = sorted(p.name for p in (REPO / "docs").glob("*.md") if p.name != "README.md")
    indexed = [p.removeprefix("docs/") for p in _script().pages()]
    assert sorted(indexed) == pages, "docs/README.md must list every page once"
    llms = (REPO / "llms.txt").read_text(encoding="utf-8")
    full = (REPO / "llms-full.txt").read_text(encoding="utf-8")
    for page in pages:
        assert f"({RAW}docs/{page})" in llms, f"llms.txt does not link docs/{page}"
        assert f"\ndocs/{page}\n" in full, f"llms-full.txt has no docs/{page}"
    for name in ("llms.txt", "llms-full.txt"):
        assert name in (REPO / "README.md").read_text(encoding="utf-8")
    assert "llms-full.txt" in llms


def test_every_page_starts_with_a_title_and_a_summary():
    for page in (REPO / "docs").glob("*.md"):
        lines = page.read_text(encoding="utf-8").splitlines()
        assert lines[0].startswith("# ") and lines[1] == "" and lines[2] and not lines[2].startswith("#"), page.name


@pytest.mark.parametrize("name", CHECKED)
def test_links_resolve(name):
    source = REPO / name
    broken = []
    for target in LINK.findall(prose(source.read_text(encoding="utf-8"))):
        if target.startswith(RAW):
            path, anchor = REPO / target.removeprefix(RAW), ""
        elif m := GITHUB.match(target):
            path, anchor = REPO / m[1], ""
        elif re.match(r"[a-z]+:", target):
            continue   # another site
        else:
            rel, _, anchor = target.partition("#")
            path = (source.parent / rel).resolve() if rel else source
        if not path.exists():
            broken.append(f"{target}: no file {path}")
        elif anchor and path.suffix == ".md" and anchor not in anchors(path):
            broken.append(f"{target}: no heading #{anchor} in {path.relative_to(REPO)}")
    assert not broken, "\n".join(broken)


FILE_BLOCK = re.compile(r"<!-- file: (\S+) -->\n```\w*\n(.*?)```", re.DOTALL)


@pytest.mark.parametrize("name", ["README.md", *sorted(str(p.relative_to(REPO)) for p in (REPO / "docs").glob("*.md"))])
def test_a_block_marked_with_a_file_is_that_file(name):
    """`<!-- file: <path> -->` before a fenced block: the block is that file of the repository, byte
    for byte (the quick start's code is examples/library's, which the example's test builds and runs)."""
    for path, block in FILE_BLOCK.findall((REPO / name).read_text(encoding="utf-8")):
        assert block == (REPO / path).read_text(encoding="utf-8"), f"{name}: the block of {path} differs from the file"


EXCERPT_BLOCK = re.compile(r"<!-- from: (\S+) -->\n```\w*\n(.*?)```", re.DOTALL)
PAGES_WITH_CODE = ["README.md", "examples/library/README.md", "skills/django-orm-bridge/SKILL.md",
                   *sorted(str(p.relative_to(REPO)) for p in (REPO / "docs").glob("*.md"))]


@pytest.mark.parametrize("name", PAGES_WITH_CODE)
def test_a_block_marked_from_a_file_is_a_part_of_that_file(name):
    """`<!-- from: <path> -->` before a fenced block: the block is whole lines of that file, in one
    piece (code the docs show is code that is compiled and run: an example's program, a test)."""
    for path, block in EXCERPT_BLOCK.findall((REPO / name).read_text(encoding="utf-8")):
        source = (REPO / path).read_text(encoding="utf-8")
        assert block.endswith("\n") and ("\n" + block in "\n" + source), \
            f"{name}: the block from {path} is not a part of the file (lines in one piece)"


def test_the_excerpt_check_catches_a_changed_line(tmp_path):
    source = "fn a() {}\nfn b() {}\nfn c() {}\n"
    assert "\n" + "fn b() {}\nfn c() {}\n" in "\n" + source
    assert "\n" + "fn b() {}\nfn d() {}\n" not in "\n" + source
    assert "\n" + "n b() {}\n" not in "\n" + source   # a part of a line is not a line


def test_the_quickstart_and_the_readme_show_the_programs_whole():
    quickstart = dict(FILE_BLOCK.findall((REPO / "docs" / "quickstart.md").read_text(encoding="utf-8")))
    assert set(quickstart) == {f"examples/library/{p}" for p in (
        "library/models.py", "library/fixtures/library.json", "offline/Cargo.toml", "offline/src/main.rs",
        "postgres/Cargo.toml", "postgres/src/main.rs")}
    readme = dict(FILE_BLOCK.findall((REPO / "README.md").read_text(encoding="utf-8")))
    assert set(readme) == {f"examples/library/{p}" for p in (
        "library/models.py", "offline/Cargo.toml", "offline/src/main.rs")}
