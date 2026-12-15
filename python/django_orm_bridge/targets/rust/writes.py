"""What Django does on a write in Python, as generated Rust: defaults, `auto_now`, bulk writes, `on_delete`.

The database knows none of it: field defaults and `auto_now(_add)` are filled in by `Model.save()`,
and `on_delete` is followed by Django's collector (the foreign keys Django creates do nothing on
delete). So every model gets `apply_write_defaults`, which the custom file's `before_save` calls,
bulk functions that apply it as well, and `delete_cascade`, which follows `on_delete`.
"""

import datetime
import decimal
import math
import uuid

from .. import TargetError
from . import types

SET = "sea_orm::ActiveValue::Set"

# Callable defaults with a Rust counterpart: path -> (the Rust type it fits, the value).
_CALLABLES = {
    "builtins.dict": (types.JSON, "serde_json::json!({})"),
    "builtins.list": (types.JSON, "serde_json::json!([])"),
    "django.utils.timezone.now": (types.DATETIME, "now"),
    "uuid.uuid4": (types.UUID, "django_orm_bridge::__private::uuid4()"),
}
# What `auto_now` and `auto_now_add` store, by the Rust type of the column; `now` is a local.
_NOW = {types.DATETIME: "now", types.DATE: "django_orm_bridge::__private::today()", types.TIME: "django_orm_bridge::__private::time_now()"}
_INTEGERS = ("i16", "i32", "i64")


# --- values ---------------------------------------------------------------------------------------


def _rust(entity, f: dict) -> str:
    """The Rust type of a column, without `Option`."""
    return types.entry({**f, "model": entity.label}).rust


def _json(value) -> str | None:
    """A JSON value as the tokens of `serde_json::json!`; None when it has none."""
    if value is None:
        return "null"
    if isinstance(value, bool):
        return "true" if value else "false"
    if isinstance(value, int):
        return str(value) if -(2 ** 63) <= value < 2 ** 64 else None
    if isinstance(value, float):
        return repr(value) if math.isfinite(value) else None
    if isinstance(value, str):
        return types.rust_string(value)
    if isinstance(value, (list, tuple)):
        items = [_json(v) for v in value]
        return None if None in items else "[" + ", ".join(items) + "]"
    if isinstance(value, dict) and all(isinstance(k, str) for k in value):
        items = [_json(v) for v in value.values()]
        if None in items:
            return None
        return "{" + ", ".join(f"{types.rust_string(k)}: {v}" for k, v in zip(value, items)) + "}"
    return None


def _plain(rust: str, value) -> str | None:
    """A constant default as a Rust value of the column type; None when there is none."""
    if rust in _INTEGERS and isinstance(value, int):
        bits = int(rust[1:]) - 1
        return f"{int(value)}{rust}" if -(2 ** bits) <= value < 2 ** bits else None
    if rust == "f64" and isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value):
        return repr(float(value))
    if rust == "bool" and isinstance(value, bool):
        return "true" if value else "false"
    if rust == "String" and isinstance(value, str):
        return f"{types.rust_string(value)}.to_owned()"
    if rust == types.JSON:
        tokens = _json(value)
        return None if tokens is None else f"serde_json::json!({tokens})"
    if rust == types.DECIMAL and isinstance(value, (int, float, str)) and not isinstance(value, bool):
        try:
            number = decimal.Decimal(str(value))
        except decimal.InvalidOperation:
            return None
        return f"{types.rust_string(format(number, 'f'))}.parse::<Decimal>().unwrap()" if number.is_finite() else None
    if rust == types.UUID and isinstance(value, str):
        try:
            return f"Uuid::from_u128({uuid.UUID(value).int:#x})"
        except ValueError:
            return None
    return None


def _point(f: dict, value) -> str | None:
    """A point default as a `Geometry` of the column; None unless its SRID is the column's (Django
    would transform it) and its coordinates are finite."""
    try:
        _, _, srid = types.geometry_type(f)
    except TargetError:
        return None
    x, y = value.get("x"), value.get("y")
    if value.get("srid") != int(srid) or not all(isinstance(c, float) and math.isfinite(c) for c in (x, y)):
        return None
    return f"django_orm_bridge::Geometry::point({x!r}, {y!r}, {srid})"


def _tagged(rust: str, f: dict, tag: str, value) -> str | None:
    """A constant exported as text with a type tag, as a Rust value of the column type; None when
    it has none (a naive datetime, whose instant depends on Django's TIME_ZONE, has none)."""
    if tag in ("decimal", "uuid") and isinstance(value, str):
        return _plain(rust, value) if rust == {"decimal": types.DECIMAL, "uuid": types.UUID}[tag] else None
    if tag == "date" and rust == types.DATE:
        d = datetime.date.fromisoformat(value)
        return f"Date::from_ymd_opt({d.year}, {d.month}, {d.day}).unwrap()"
    if tag == "time" and rust == types.TIME:
        t = datetime.time.fromisoformat(value)
        if t.tzinfo is not None:
            return None
        return f"Time::from_hms_micro_opt({t.hour}, {t.minute}, {t.second}, {t.microsecond}).unwrap()"
    if tag == "datetime" and rust == types.DATETIME:
        moment = datetime.datetime.fromisoformat(value)
        offset = moment.utcoffset()
        if offset is None or offset.seconds % 60 or offset.microseconds:   # RFC 3339 offsets are whole minutes
            return None
        return f"{types.DATETIME}::parse_from_rfc3339({types.rust_string(moment.isoformat())}).unwrap()"
    if tag == "point" and rust == types.GEOMETRY_RUST and isinstance(value, dict):
        return _point(f, value)
    return None


def constant(entity, f: dict, value, tag: str | None = None) -> str | None:
    """A constant default as a Rust value of the field's type, `Option` included; None when it has none.
    `tag` is the type of a constant exported as text (`decimal`, `uuid`, `date`, `time`, `datetime`, `point`)."""
    if value is None:
        return "None" if f["null"] else None
    rust = _rust(entity, f)
    text = _plain(rust, value) if tag is None else _tagged(rust, {**f, "model": entity.label}, tag, value)
    if text is None or not f["null"]:
        return text
    return f"Some({text})"


def default_value(entity, f: dict) -> str | None:
    """The Rust value of a field's constant default; None when it has no constant one or no Rust value."""
    default = f["default"]
    if default["kind"] != "constant":
        return None
    return constant(entity, f, default["value"], default.get("type"))


def _shown(default: dict) -> str:
    """A default as a comment shows it, on one line."""
    match default["kind"]:
        case "constant":
            text = repr(default["value"]) if "type" not in default else f"{default['type']} {default['value']!r}"
        case "opaque":
            text = default["repr"]
        case _:
            text = default["path"] or f"<a {default['of']}>"
    return text.replace("\r", "\\r").replace("\n", "\\n")


def _optional(f: dict, value: str) -> str:
    return f"Some({value})" if f["null"] else value


# --- write defaults -------------------------------------------------------------------------------


def apply_write_defaults(entity) -> str:
    unset, on_insert, always, comments = [], [], [], []
    for f in entity.desc["fields"]:
        name = types.rust_name(f["name"], entity.label)
        rust = _rust(entity, f)
        default = f["default"]
        if f["auto_now"] or f["auto_now_add"]:
            value = _NOW.get(rust)
            if value is None:
                comments.append(f"// {f['name']} is auto_now on a {rust} column, which has no clock here: "
                                "set this column yourself")
                continue
            # as Django's `pre_save`: auto_now_add overwrites on insert even a value the caller set
            (always if f["auto_now"] else on_insert).append((name, _optional(f, value)))
        elif default["kind"] == "constant":
            value = default_value(entity, f)
            if value is None:
                comments.append(f"// default {_shown(default)} has no Rust value of {rust}: "
                                f"set this column yourself ({f['name']})")
                continue
            unset.append((name, value))
        elif default["kind"] == "opaque":
            comments.append(f"// default {_shown(default)} has no Rust value: set this column yourself ({f['name']})")
        elif default["kind"] == "none" and types.field_kind({**f, "model": entity.label}).endswith("::File"):
            # Django stores a FileField without a file as "" (its FieldFile's empty name), even a nullable one
            unset.append((name, _optional(f, "String::new()")))
        elif default["kind"] == "callable":
            fits, value = _CALLABLES.get(default["path"], (None, None))
            if fits != rust:
                comments.append(f"// default {_shown(default)} is Python-only: set this column yourself ({f['name']})")
                continue
            unset.append((name, _optional(f, value)))
    statements = [f"    {c}" for c in comments]
    if any(value in ("now", "Some(now)") for _, value in unset + on_insert + always):
        statements.append("    let now = django_orm_bridge::__private::now();")
    for name, value in unset:
        statements.append(f"    if insert && model.{name}.is_not_set() {{\n"
                          f"        model.{name} = {SET}({value});\n    }}")
    if on_insert:
        statements.append("    if insert {\n" + "".join(f"        model.{name} = {SET}({value});\n"
                                                    for name, value in on_insert) + "    }")
    statements += [f"    model.{name} = {SET}({value});" for name, value in always]
    doc = ("/// Django's write-time values: on insert, the defaults of the columns left `NotSet` and the\n"
           "/// `auto_now_add` timestamps (set even over a value given, as Django does); on every save, the\n"
           "/// `auto_now` timestamps. The custom file's `before_save` calls it, and `insert_many` does for\n"
           "/// every row.\n")
    model = "model" if unset or on_insert or always else "_model"
    insert = "insert" if unset or on_insert else "_insert"
    params = f"{model}: &mut ActiveModel, {insert}: bool"
    if not statements:
        return f"{doc}pub fn apply_write_defaults({params}) {{}}"
    return f"{doc}pub fn apply_write_defaults({params}) {{\n" + "\n".join(statements) + "\n}"


def insert_many() -> str:
    return (
        "/// `Entity::insert_many` with `apply_write_defaults` applied to every row: SeaORM's bulk insert\n"
        "/// does not call `before_save`. Rows that leave other columns `NotSet` insert NULL there.\n"
        "pub async fn insert_many<C: ConnectionTrait>(db: &C, rows: Vec<ActiveModel>) -> Result<(), DbErr> {\n"
        "    if rows.is_empty() {\n        return Ok(());\n    }\n"
        "    let rows = rows.into_iter().map(|mut row| {\n"
        "        apply_write_defaults(&mut row, true);\n        row\n    });\n"
        "    Entity::insert_many(rows).exec_without_returning(db).await?;\n    Ok(())\n}"
    )


def update_many(entity) -> str:
    sets = []
    for f in entity.desc["fields"]:
        value = _NOW.get(_rust(entity, f))
        if f["auto_now"] and value is not None:
            value = "django_orm_bridge::__private::now()" if value == "now" else value
            sets.append(f"\n        .col_expr(Column::{entity.columns[f['name']]}, Expr::value({value}))")
    return ("/// `Entity::update_many` with the `auto_now` columns already set to now, as saving each row\n"
            "/// would set them (Django's own `QuerySet.update` leaves them alone).\n"
            "pub fn update_many() -> sea_orm::UpdateMany<Entity> {\n"
            f"    Entity::update_many(){''.join(sets)}\n}}")


# --- delete ---------------------------------------------------------------------------------------


def _field(entity, name: str) -> dict:
    found = next((f for f in entity.desc["fields"] if f["name"] == name), None)
    if found is None:
        raise TargetError(f"{entity.label}: no field {name}")
    return found


def target_field(target, to_field: str) -> dict:
    """The field a relation points to (a relation's own column when it is one)."""
    for r in target.desc["relations"]:
        if r["name"] == to_field:
            return next(f for f in target.desc["fields"] if f["column"] == r["column"])
    found = next((f for f in target.desc["fields"] if f["name"] == to_field), None)
    if found is None:
        raise TargetError(f"{target.label}: no field {to_field} to point a relation at")
    return found


def referrers(entities: dict) -> dict[str, list]:
    """Per model label, every (entity, relation) that points to it, hidden reverse relations
    (`related_name="+"`, automatic many-to-many through tables) included, as Django's collector has them."""
    found = {label: [] for label in entities}
    for entity in entities.values():
        for r in entity.desc["relations"]:
            if r["to"] not in found:
                raise TargetError(f"{entity.label}.{r['name']} points to {r['to']}, which is not exported")
            found[r["to"]].append((entity, r))
    return found


def _indent(text: str, by: str = "    ") -> str:
    return "\n".join(by + line if line else line for line in text.split("\n"))


def _any(column: str, values: str, f: dict) -> str:
    """`column = ANY($1)` with the values bound as one array of the column's type (PostgreSQL takes
    at most 65 535 parameters in a statement)."""
    return f"django_orm_bridge::__private::any_of({column}, {values}.iter(), {types.rust_string(f['db_type'])})"


def _later(kind: str, write: str) -> str:
    """Record a write that `Deletion::finish` runs once nothing refuses the delete."""
    call = kind if kind.endswith(", ") else f"{kind}("
    return f"state.{call}move |db| {{\n    Box::pin(async move {{\n{_indent(write, ' ' * 8)}\n    }})\n}});"


def _on_delete(entity, source, r: dict, values: str) -> list[str]:
    """The statements for the rows of `source` whose relation `r` points to the rows of `values`."""
    where = f"{source.label}.{r['name']}"
    if r["db_on_delete"] or r["on_delete"] == "DO_NOTHING":
        return [f"// {where}: left to the database"]
    own = next(f for f in source.desc["fields"] if f["column"] == r["column"])
    column = f"{source.path}::Column::{source.columns[own['name']]}"
    source_pk = _field(source, source.desc["pk"])
    rows = (f"let rows: Vec<{_rust(source, source_pk)}> = {source.path}::Entity::find()\n"
            f"    .select_only()\n    .column({source.path}::Column::{source.columns[source_pk['name']]})\n"
            f"    .filter({_any(column, values, own)})\n    .into_tuple()\n    .all(db)\n"
            "    .await?;")
    lines = [f"// {where}: {r['on_delete']}"]
    match r["on_delete"]:
        case "CASCADE":
            lines += [rows, f"{source.path}::collect(db, rows, state).await?;"]
        case "RESTRICT":
            lines += [rows, (f"state.restrict({types.rust_string(entity.label)}, {types.rust_string(where)}, "
                             f"{types.rust_string(source.label)}, rows.iter().map(ToString::to_string));")]
        case "PROTECT":
            lines.append(f"if {source.path}::Entity::find()\n    .filter({_any(column, values, own)})\n"
                         "    .count(db)\n    .await?\n    > 0\n{\n"
                         f"    return Err(django_orm_bridge::BridgeError::Protected {{ model: "
                         f"{types.rust_string(entity.label)}, by: {types.rust_string(where)} }});\n}}")
        case "SET_NULL" | "SET_DEFAULT":
            value = "None"
            if r["on_delete"] == "SET_DEFAULT":
                default = own["default"]
                value = default_value(source, own)
                if value is None:
                    raise TargetError(f"{where}: on_delete SET_DEFAULT needs a constant default with a Rust value; "
                                      f"{own['name']} has {default}")
            if value == "None":
                value = f"Option::<{_rust(source, own)}>::None"
            lines += [f"let values = {values}.clone();", _later("update", (
                f"{source.path}::Entity::update_many()\n    .col_expr({column}, Expr::value({value}))\n"
                f"    .filter({_any(column, 'values', own)})\n    .exec(db)\n    .await\n    .map(|_| 0)"))]
        case other:
            raise TargetError(f"{where}: on_delete {other} is not supported")
    return lines


def delete(entity, pointing: list) -> list[str]:
    """`delete_cascade`, and `collect`, which the `collect` of other models call.

    As Django's `Collector`: every row the delete reaches is found first, and a `PROTECT` from any
    of them refuses the whole delete before anything is written; `Deletion::finish` then checks
    `RESTRICT`, runs the updates and the deletes."""
    pk = _field(entity, entity.desc["pk"])
    pk_type = _rust(entity, pk)
    body, values_of, select = [], {}, False
    # PROTECT first: the refusal comes before reading further (nothing is written while collecting)
    for source, r in sorted(pointing, key=lambda p: p[1]["on_delete"] != "PROTECT" or p[1]["db_on_delete"]):
        target = target_field(entity, r["to_field"])
        if not (r["db_on_delete"] or r["on_delete"] == "DO_NOTHING") and target["name"] not in values_of:
            if target is pk:
                values_of[target["name"]] = "pks"
            else:
                var = f"{target['name']}_values"
                values_of[target["name"]] = var
                column = f"Column::{entity.columns[target['name']]}"
                body.append(f"let {var}: Vec<{_rust(entity, target)}> = Entity::find()\n    .select_only()\n"
                            f"    .column({column})\n"
                            f"    .filter({_any('Column::' + entity.columns[pk['name']], 'pks', pk)})\n"
                            + (f"    .filter({column}.is_not_null())\n" if target["null"] else "")
                            + "    .into_tuple()\n    .all(db)\n    .await?;")
                select = True
        body += _on_delete(entity, source, r, values_of.get(target["name"], ""))
        select = select or (r["on_delete"] in ("CASCADE", "RESTRICT") and not r["db_on_delete"])
    delete_own = _later(f"delete_of({types.rust_string(entity.label)}, ",
                        f"Entity::delete_many()\n    .filter({_any('Column::' + entity.columns[pk['name']], 'pks', pk)})"
                        "\n    .exec(db)\n    .await\n    .map(|done| done.rows_affected)")
    head = []
    if select:
        head.append("use sea_orm::QuerySelect;")
    head += [(f"let pks: Vec<{pk_type}> = pks.into_iter()"
              f".filter(|pk| state.visit({types.rust_string(entity.label)}, pk.to_string())).collect();"),
             "if pks.is_empty() {\n    return Ok(());\n}"]
    inner = _indent("\n".join(head + body + [delete_own, "Ok(())"]))
    bridge = "django_orm_bridge"
    cascade = (
        "/// Deletes the row `pk` as Django's `Model.delete()` does, in one transaction: rows that point to\n"
        "/// it follow their `on_delete` (`CASCADE` deletes them in turn, `SET_NULL` and `SET_DEFAULT` set\n"
        "/// them, `PROTECT` and `RESTRICT` refuse with `BridgeError::Protected`; `DO_NOTHING` and the\n"
        "/// database-level forms are left to the database). All rows are found before any is written.\n"
        "/// The rows deleted, in all and per model, as Django's `(total, {label: n})`; nothing when there\n"
        "/// is no row `pk`.\n"
        f"pub async fn delete_cascade<C: sea_orm::TransactionTrait>(db: &C, pk: {pk_type}) -> "
        f"Result<{bridge}::Deleted, {bridge}::BridgeError> {{\n"
        "    delete_cascade_many(db, vec![pk]).await\n}"
    )
    cascade_many = (
        "/// Deletes the rows `pks` as Django's `QuerySet.delete()` does: one collector over all of them\n"
        "/// (a `RESTRICT` is lifted when the restricting row goes in the same delete), in one transaction;\n"
        "/// the rows deleted in all and per model, as Django's `(total, {label: n})`.\n"
        f"pub async fn delete_cascade_many<C: sea_orm::TransactionTrait>(db: &C, pks: Vec<{pk_type}>) -> "
        f"Result<{bridge}::Deleted, {bridge}::BridgeError> {{\n"
        "    let txn = db.begin().await?;\n"
        f"    let mut state = {bridge}::__private::Deletion::default();\n"
        "    collect(&txn, pks, &mut state).await?;\n"
        "    let deleted = state.finish_counted(&txn).await?;\n    txn.commit().await?;\n    Ok(deleted)\n}"
    )
    collect = (
        "/// Collects the rows of `pks` that `state` has not visited yet into the delete, and what\n"
        "/// `on_delete` says about the rows that point to them; refuses on `PROTECT`. Writes nothing.\n"
        f"pub(crate) fn collect<'a>(\n    db: &'a sea_orm::DatabaseTransaction,\n    pks: Vec<{pk_type}>,\n"
        f"    state: &'a mut {bridge}::__private::Deletion,\n) -> {bridge}::__private::CollectFuture<'a> {{\n"
        "    Box::pin(collect_unvisited(db, pks, state))\n}"
    )
    protects = any(r["on_delete"] == "PROTECT" and not r["db_on_delete"] for _, r in pointing)
    reads = "db" if select or protects else "_db"   # the updates and deletes get their own `db`
    unvisited = (
        f"async fn collect_unvisited(\n    {reads}: &sea_orm::DatabaseTransaction,\n    pks: Vec<{pk_type}>,\n"
        f"    state: &mut {bridge}::__private::Deletion,\n) -> Result<(), {bridge}::BridgeError> {{\n{inner}\n}}"
    )
    return [cascade, cascade_many, collect, unvisited]


def items(entity, pointing: list) -> list[str]:
    """The write and delete items of a model's generated file."""
    return [apply_write_defaults(entity), insert_many(), update_many(entity), *delete(entity, pointing)]
