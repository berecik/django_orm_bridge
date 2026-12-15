"""What Django's lazy queryset methods do to a query, as the Rust `Query` must do it.

Each case is a chain of steps on `Product.objects.all()`; Django's outcome (low and high marks,
`order_by`, `standard_ordering`, `default_ordering`, emptiness, `ordered`, the ORDER BY the
compiler writes, or the error a step raises) is kept in `rust/tests/data/django_querysets.json`,
which `rust/tests/query.rs` replays on its `Query`. This test checks that the file is what Django
does; `BRIDGE_WRITE_QUERY_RULES=1` writes it again.
"""

import json
import os
import re

from tests.example.shop.models import Product
from tests.helpers import REPO

RULES = REPO / "rust/tests/data/django_querysets.json"

# Steps: ["filter"] and ["exclude"] (title="x"), ["slice", start, stop] (None for a missing
# bound), ["order_by", [keys]], ["reverse"], ["distinct"], ["none"].
CASES = {
    "all": [],
    "filter twice": [["filter"], ["filter"]],
    "exclude": [["exclude"]],
    "slice then slice": [["slice", 5, None], ["slice", None, 3]],
    "slice inside a slice": [["slice", 2, 8], ["slice", 1, 3]],
    "slice past the end of a slice": [["slice", 2, 4], ["slice", 5, None]],
    "slice ending where it starts": [["slice", 3, 3]],
    "slice with the stop before the start": [["slice", 5, 2]],
    "slice of a slice with a stop": [["slice", 10, None], ["slice", 2, 5]],
    "filter after a slice": [["slice", 1, 3], ["filter"]],
    "exclude after a slice": [["slice", 1, 3], ["exclude"]],
    "order_by after a slice": [["slice", 1, 3], ["order_by", ["title"]]],
    "reverse after a slice": [["slice", None, 3], ["reverse"]],
    "distinct after a slice": [["slice", 1, None], ["distinct"]],
    "order_by replaces": [["order_by", ["title"]], ["order_by", ["-id", "title"]]],
    "order_by with no keys": [["order_by", ["title"]], ["order_by", []]],
    "reverse without an order": [["reverse"]],
    "reverse then order_by": [["reverse"], ["order_by", ["title"]]],
    "reverse twice": [["order_by", ["title"]], ["reverse"], ["reverse"]],
    "reverse flips every key": [["order_by", ["-title", "id"]], ["reverse"]],
    "order_by with no keys then reverse": [["order_by", []], ["reverse"]],
    "distinct": [["distinct"]],
    "none": [["none"]],
    "none of a slice": [["slice", 1, 3], ["none"]],
    "slice of none": [["none"], ["slice", 1, 3]],
    "filter after none": [["none"], ["filter"]],
}


def apply(qs, step):
    match step:
        case ["filter"]:
            return qs.filter(title="x")
        case ["exclude"]:
            return qs.exclude(title="x")
        case ["slice", start, stop]:
            return qs[start:stop]
        case ["order_by", keys]:
            return qs.order_by(*keys)
        case ["reverse"]:
            return qs.reverse()
        case ["distinct"]:
            return qs.distinct()
        case ["none"]:
            return qs.none()
    raise ValueError(step)


def effective(qs):
    """The ORDER BY the compiler writes, as Django's keys (`-title` for descending)."""
    keys = []
    for _, (sql, _, _) in qs.query.get_compiler("default").get_order_by():
        column, direction = re.fullmatch(r'"\w+"\."(\w+)" (ASC|DESC)', sql).groups()
        keys.append(("-" if direction == "DESC" else "") + column)
    return keys


def outcome(steps):
    qs = Product.objects.all()
    for i, step in enumerate(steps):
        try:
            qs = apply(qs, step)
        except TypeError as error:
            return {"error": str(error), "at": i}
    q = qs.query
    return {
        "offset": q.low_mark,
        "limit": None if q.high_mark is None else q.high_mark - q.low_mark,
        "order": list(q.order_by),
        "reversed": not q.standard_ordering,
        "default_ordering": q.default_ordering,
        "distinct": q.distinct,
        "empty": q.is_empty(),
        "filtered": bool(q.where),
        "ordered": qs.ordered,
        "effective": effective(qs),
    }


def test_the_rules_file_is_what_django_does():
    found = [{"case": name, "steps": steps, "django": outcome(steps)} for name, steps in CASES.items()]
    text = json.dumps(found, indent=1) + "\n"
    if os.environ.get("BRIDGE_WRITE_QUERY_RULES"):
        RULES.parent.mkdir(exist_ok=True)
        RULES.write_text(text, encoding="utf-8")
    assert RULES.read_text(encoding="utf-8") == text, "run with BRIDGE_WRITE_QUERY_RULES=1 and review the diff"


def test_a_few_rules_spelled_out():
    rules = {r["case"]: r["django"] for r in json.loads(RULES.read_text(encoding="utf-8"))}
    assert (rules["slice then slice"]["offset"], rules["slice then slice"]["limit"]) == (5, 3)
    assert rules["filter after a slice"] == {"error": "Cannot filter a query once a slice has been taken.", "at": 1}
    # reverse() on an unordered queryset leaves it unordered; it flips an ordering set later
    assert rules["reverse without an order"]["effective"] == []
    assert rules["reverse then order_by"]["effective"] == ["-title"]
    assert rules["order_by with no keys"]["default_ordering"] is False
