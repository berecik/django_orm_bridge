//! [`MemoryStore`]: rows held in memory as the models' JSON form, every query evaluated in plain
//! Rust with the semantics of the query contract ([`crate::query`]). No feature, no database: it
//! runs in WebAssembly, and it is the reference the SQL store is compared with.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::RwLock;

use serde_json::Map;

use crate::geometry::Geometry;
use crate::model::{
    BridgeModel, ExpressionMeta, FieldKind, FieldMeta, ModelMeta, OnDelete, RelationKind,
    RelationMeta,
};
use crate::query::{Cond, Op, Order, Query, Value, date_of, datetime_of, time_of};
use crate::store::{Store, StoreError};
use crate::types::Decimal;

/// The mean radius of the earth (IUGG), for great-circle distances.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

type Row = Map<String, Value>;

#[derive(Default)]
struct State {
    /// By model label, in the order they were loaded or inserted.
    rows: HashMap<String, Vec<Row>>,
    /// By (model label, member): the member's value by row key.
    members: HashMap<(String, String), HashMap<String, Value>>,
}

/// A store holding rows in memory. Its registry (a generated crate's `registry()`) gives the
/// metadata of every model by label: what a relation step and a cascading delete need.
///
/// Writes apply nothing implicitly: a field the caller's `New` leaves out is NULL when the field
/// is nullable, an integer key is the largest one plus 1, and anything else missing is refused
/// (Django's defaults and `auto_now` are the SQL store's, which applies them as Django does).
pub struct MemoryStore {
    registry: &'static [ModelMeta],
    state: RwLock<State>,
}

fn key(value: &Value) -> String {
    value.to_string()
}

fn backend(error: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(error.to_string())
}

fn refused(text: impl Into<String>) -> StoreError {
    StoreError::Refused(text.into())
}

impl MemoryStore {
    pub fn new(registry: &'static [ModelMeta]) -> MemoryStore {
        MemoryStore {
            registry,
            state: RwLock::new(State::default()),
        }
    }

    fn meta(&self, label: &str) -> Result<&'static ModelMeta, StoreError> {
        self.registry
            .iter()
            .find(|m| m.label == label)
            .ok_or_else(|| refused(format!("the store's registry has no model {label}")))
    }

    fn read(&self) -> Result<std::sync::RwLockReadGuard<'_, State>, StoreError> {
        self.state
            .read()
            .map_err(|_| backend("the store's lock is poisoned"))
    }

    fn write(&self) -> Result<std::sync::RwLockWriteGuard<'_, State>, StoreError> {
        self.state
            .write()
            .map_err(|_| backend("the store's lock is poisoned"))
    }

    /// Puts rows of the model `label` (each a JSON object in the model's form), replacing a row
    /// with the same key.
    pub fn load_json(
        &self,
        label: &str,
        rows: impl IntoIterator<Item = Value>,
    ) -> Result<(), StoreError> {
        let meta = self.meta(label)?;
        let mut state = self.write()?;
        let held = state.rows.entry(meta.label.to_owned()).or_default();
        for row in rows {
            let Value::Object(row) = row else {
                return Err(refused(format!("{label}: a row is not a JSON object")));
            };
            let pk = row.get(meta.pk).cloned().unwrap_or(Value::Null);
            match held.iter_mut().find(|r| r.get(meta.pk) == Some(&pk)) {
                Some(old) => *old = row,
                None => held.push(row),
            }
        }
        Ok(())
    }

    /// Puts typed rows.
    pub fn load<M: BridgeModel>(
        &self,
        rows: impl IntoIterator<Item = M>,
    ) -> Result<(), StoreError> {
        let rows: Result<Vec<Value>, _> =
            rows.into_iter().map(|r| serde_json::to_value(r)).collect();
        self.load_json(M::LABEL, rows.map_err(backend)?)
    }

    /// Puts the output of `manage.py orm_bridge parity --rows`: `[{"model": label, "row": {...}}]`.
    /// A model the registry does not have is refused.
    pub fn load_parity_rows(&self, entries: &[Value]) -> Result<usize, StoreError> {
        for entry in entries {
            let label = entry["model"]
                .as_str()
                .ok_or_else(|| refused("an entry without a model"))?;
            self.load_json(label, [entry["row"].clone()])?;
        }
        Ok(entries.len())
    }

    /// Holds the values of the `@expression` member `name` for rows of `M`.
    pub fn load_expression_values<M: BridgeModel>(
        &self,
        name: &str,
        values: impl IntoIterator<Item = (M::Pk, Value)>,
    ) -> Result<(), StoreError> {
        let mut state = self.write()?;
        let held = state
            .members
            .entry((M::LABEL.to_owned(), name.to_owned()))
            .or_default();
        for (pk, value) in values {
            held.insert(key(&serde_json::to_value(pk).map_err(backend)?), value);
        }
        Ok(())
    }

    /// The same by label, keys as JSON.
    pub fn load_expression_json(
        &self,
        label: &str,
        name: &str,
        values: impl IntoIterator<Item = (Value, Value)>,
    ) -> Result<(), StoreError> {
        let meta = self.meta(label)?;
        let mut state = self.write()?;
        let held = state
            .members
            .entry((meta.label.to_owned(), name.to_owned()))
            .or_default();
        for (pk, value) in values {
            held.insert(key(&pk), value);
        }
        Ok(())
    }

    /// The rows of a model as JSON, in order of loading.
    pub fn rows_json(&self, label: &str) -> Result<Vec<Value>, StoreError> {
        Ok(self
            .read()?
            .rows
            .get(label)
            .map(|rows| rows.iter().cloned().map(Value::Object).collect())
            .unwrap_or_default())
    }

    /// The JSON rows of a query on `M`, ordered and sliced.
    fn select<M: BridgeModel>(&self, query: &Query<M>) -> Result<Vec<Row>, StoreError> {
        query.check()?;
        let raw = query.raw();
        if raw.empty {
            return Ok(Vec::new());
        }
        let order = query.effective_order()?;
        let state = self.read()?;
        let model = Ctx {
            label: M::LABEL,
            pk: M::PK,
            fields: M::FIELDS,
            relations: M::RELATIONS,
            expressions: M::EXPRESSIONS,
        };
        let mut found = Vec::new();
        for row in state.rows.get(M::LABEL).into_iter().flatten() {
            let keep = match &raw.filter {
                Some(cond) => model.matches(&state, row, cond)?,
                None => true,
            };
            if keep {
                found.push(row);
            }
        }
        // every key of every row first, so a member that is not cached is an error, not a guess
        let mut keyed = Vec::with_capacity(found.len());
        for row in found {
            let keys: Result<Vec<Value>, StoreError> = order
                .iter()
                .map(|k| model.sort_key(&state, row, k))
                .collect();
            keyed.push((keys?, row));
        }
        keyed.sort_by(|(a, _), (b, _)| {
            for (i, key) in order.iter().enumerate() {
                let (kind, desc) = model.key_kind(key);
                let ordering = match (a[i].is_null(), b[i].is_null()) {
                    (true, true) => Ordering::Equal,
                    // NULLs last ascending, first descending, as PostgreSQL
                    (true, false) => Ordering::Greater,
                    (false, true) => Ordering::Less,
                    (false, false) => compare(kind, &a[i], &b[i]).unwrap_or(Ordering::Equal),
                };
                let ordering = if desc { ordering.reverse() } else { ordering };
                if ordering != Ordering::Equal {
                    return ordering;
                }
            }
            Ordering::Equal
        });
        let offset = usize::try_from(raw.offset).unwrap_or(usize::MAX);
        let rows = keyed.into_iter().map(|(_, row)| row.clone()).skip(offset);
        Ok(match raw.limit {
            Some(limit) => rows
                .take(usize::try_from(limit).unwrap_or(usize::MAX))
                .collect(),
            None => rows.collect(),
        })
    }
}

fn typed<M: BridgeModel>(row: Row) -> Result<M, StoreError> {
    serde_json::from_value(Value::Object(row)).map_err(|e| backend(format!("{}: {e}", M::LABEL)))
}

/// The metadata a condition is evaluated with.
struct Ctx<'a> {
    label: &'a str,
    pk: &'a str,
    fields: &'static [FieldMeta],
    relations: &'static [RelationMeta],
    expressions: &'static [ExpressionMeta],
}

impl Ctx<'_> {
    fn kind(&self, field: &str) -> FieldKind {
        self.fields
            .iter()
            .find(|f| f.name == field)
            .map_or(FieldKind::Other, |f| f.kind)
    }

    fn member(&self, state: &State, row: &Row, name: &str) -> Result<Value, StoreError> {
        let pk = row.get(self.pk).map(key).unwrap_or_default();
        state
            .members
            .get(&(self.label.to_owned(), name.to_owned()))
            .and_then(|values| values.get(&pk))
            .cloned()
            .ok_or_else(|| StoreError::NotCached {
                model: self.label.to_owned(),
                member: name.to_owned(),
                pk,
            })
    }

    fn matches(&self, state: &State, row: &Row, cond: &Cond) -> Result<bool, StoreError> {
        Ok(match cond {
            Cond::Lookup { field, op, value } => lookup(
                self.kind(field),
                *op,
                row.get(field).unwrap_or(&Value::Null),
                value,
            )?,
            Cond::Member { name, op, value } => {
                let kind = self
                    .expressions
                    .iter()
                    .find(|e| e.name == name)
                    .map_or(FieldKind::Other, |e| e.kind);
                lookup(kind, *op, &self.member(state, row, name)?, value)?
            }
            Cond::Via { relation, cond } => {
                let meta = self
                    .relations
                    .iter()
                    .find(|r| r.name == relation)
                    .ok_or_else(|| refused(format!("{} has no relation {relation}", self.label)))?;
                self.via(state, row, meta, cond)?
            }
            Cond::And(parts) => {
                for part in parts {
                    if !self.matches(state, row, part)? {
                        return Ok(false);
                    }
                }
                true
            }
            Cond::Or(parts) => {
                for part in parts {
                    if self.matches(state, row, part)? {
                        return Ok(true);
                    }
                }
                false
            }
            Cond::Not(inner) => !self.matches(state, row, inner)?,
        })
    }

    /// Some row reached through the relation meets `cond`.
    fn via(
        &self,
        state: &State,
        row: &Row,
        rel: &RelationMeta,
        cond: &Cond,
    ) -> Result<bool, StoreError> {
        let here = row.get(rel.field).unwrap_or(&Value::Null);
        if here.is_null() {
            return Ok(false);
        }
        let target = Ctx {
            label: rel.target,
            pk: "",
            fields: rel.target_fields,
            relations: &[],
            expressions: &[],
        };
        let kind = target.kind(rel.target_field);
        let targets = state
            .rows
            .get(rel.target)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let wanted: Vec<&Value> = match (&rel.kind, &rel.through) {
            (RelationKind::ManyToMany, Some(through)) => state
                .rows
                .get(through.label)
                .into_iter()
                .flatten()
                .filter(|t| {
                    t.get(through.source_field)
                        .is_some_and(|v| equal(self.kind(rel.field), v, here))
                })
                .filter_map(|t| t.get(through.target_field))
                .collect(),
            (RelationKind::ManyToMany, None) => {
                return Err(refused(format!(
                    "{}.{}: a many-to-many relation without its through table",
                    self.label, rel.name
                )));
            }
            _ => vec![here],
        };
        for candidate in targets {
            let Some(value) = candidate.get(rel.target_field) else {
                continue;
            };
            if wanted.iter().any(|w| equal(kind, value, w))
                && target.matches(state, candidate, cond)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn key_kind(&self, key: &Order) -> (FieldKind, bool) {
        match key {
            Order::Field { name, desc } => (self.kind(name), *desc),
            Order::Member { name, desc } => (
                self.expressions
                    .iter()
                    .find(|e| e.name == name)
                    .map_or(FieldKind::Other, |e| e.kind),
                *desc,
            ),
            Order::Distance { desc, .. } => (FieldKind::Float, *desc),
        }
    }

    fn sort_key(&self, state: &State, row: &Row, key: &Order) -> Result<Value, StoreError> {
        Ok(match key {
            Order::Field { name, .. } => row.get(name).cloned().unwrap_or(Value::Null),
            Order::Member { name, .. } => self.member(state, row, name)?,
            Order::Distance { field, point, .. } => match row.get(field) {
                None | Some(Value::Null) => Value::Null,
                Some(value) => Value::from(distance(value, point)?),
            },
        })
    }
}

/// The great-circle distance in metres between a stored point and a point.
fn distance(stored: &Value, point: &Geometry) -> Result<f64, StoreError> {
    let stored: Geometry = serde_json::from_value(stored.clone()).map_err(backend)?;
    let (Some(x1), Some(y1), Some(x2), Some(y2)) = (stored.x(), stored.y(), point.x(), point.y())
    else {
        return Err(refused(
            "the in-memory store computes distances between points only",
        ));
    };
    let (phi1, phi2) = (y1.to_radians(), y2.to_radians());
    let (dphi, dlambda) = ((y2 - y1).to_radians(), (x2 - x1).to_radians());
    let h = (dphi / 2.0).sin().powi(2) + phi1.cos() * phi2.cos() * (dlambda / 2.0).sin().powi(2);
    Ok(2.0 * EARTH_RADIUS_M * h.sqrt().min(1.0).asin())
}

/// The order of two values of a kind; None where the kind has none or a value does not read.
fn compare(kind: FieldKind, a: &Value, b: &Value) -> Option<Ordering> {
    use FieldKind as K;
    match kind {
        K::Int { .. } => match (a.as_i64(), b.as_i64()) {
            (Some(a), Some(b)) => Some(a.cmp(&b)),
            _ => a.as_f64()?.partial_cmp(&b.as_f64()?),
        },
        K::Float => a.as_f64()?.partial_cmp(&b.as_f64()?),
        K::Decimal { .. } => decimal(a)?.partial_cmp(&decimal(b)?),
        K::DateTime => Some(datetime_of(a)?.cmp(&datetime_of(b)?)),
        K::Date => Some(date_of(a)?.cmp(&date_of(b)?)),
        K::Time => Some(time_of(a)?.cmp(&time_of(b)?)),
        K::Bool => Some(a.as_bool()?.cmp(&b.as_bool()?)),
        K::Text | K::File | K::Uuid | K::Ip => Some(a.as_str()?.cmp(b.as_str()?)),
        _ => (a == b).then_some(Ordering::Equal),
    }
}

fn decimal(value: &Value) -> Option<Decimal> {
    match value {
        Value::String(text) => text.parse().ok(),
        Value::Number(n) => n.to_string().parse().ok(),
        _ => None,
    }
}

fn equal(kind: FieldKind, a: &Value, b: &Value) -> bool {
    compare(kind, a, b) == Some(Ordering::Equal)
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// A lookup of the column value `actual` against `wanted`.
fn lookup(kind: FieldKind, op: Op, actual: &Value, wanted: &Value) -> Result<bool, StoreError> {
    if op == Op::Isnull {
        return Ok(actual.is_null() == wanted.as_bool().unwrap_or(false));
    }
    if actual.is_null() {
        return Ok(false);
    }
    let lower = |v: &Value| text(v).map(str::to_lowercase);
    let ordered = |want: Ordering| compare(kind, actual, wanted).is_some_and(|o| o == want);
    Ok(match op {
        Op::Exact => equal(kind, actual, wanted),
        Op::Iexact => lower(actual).is_some() && lower(actual) == lower(wanted),
        Op::Contains => matches!((text(actual), text(wanted)), (Some(a), Some(w)) if a.contains(w)),
        Op::Icontains => {
            matches!((lower(actual), lower(wanted)), (Some(a), Some(w)) if a.contains(&w))
        }
        Op::Startswith => {
            matches!((text(actual), text(wanted)), (Some(a), Some(w)) if a.starts_with(w))
        }
        Op::Istartswith => {
            matches!((lower(actual), lower(wanted)), (Some(a), Some(w)) if a.starts_with(&w))
        }
        Op::Endswith => {
            matches!((text(actual), text(wanted)), (Some(a), Some(w)) if a.ends_with(w))
        }
        Op::Iendswith => {
            matches!((lower(actual), lower(wanted)), (Some(a), Some(w)) if a.ends_with(&w))
        }
        Op::Gt => ordered(Ordering::Greater),
        Op::Gte => ordered(Ordering::Greater) || ordered(Ordering::Equal),
        Op::Lt => ordered(Ordering::Less),
        Op::Lte => ordered(Ordering::Less) || ordered(Ordering::Equal),
        Op::In => wanted
            .as_array()
            .is_some_and(|all| all.iter().any(|w| equal(kind, actual, w))),
        Op::Range => match wanted.as_array().map(Vec::as_slice) {
            Some([low, high]) => {
                compare(kind, actual, low).is_some_and(|o| o != Ordering::Less)
                    && compare(kind, actual, high).is_some_and(|o| o != Ordering::Greater)
            }
            _ => false,
        },
        Op::Dwithin | Op::DistanceLte => {
            let point: Geometry =
                serde_json::from_value(wanted["point"].clone()).map_err(backend)?;
            let metres = wanted["metres"].as_f64().unwrap_or(-1.0);
            distance(actual, &point)? <= metres
        }
        Op::Isnull => unreachable!("handled above"),
    })
}

impl MemoryStore {
    /// What deleting the rows `keys` of `label` deletes and changes, as Django's collector
    /// decides it; refuses on `PROTECT`, and on `RESTRICT` unless the row goes too.
    fn collect(
        &self,
        state: &State,
        label: &'static str,
        pks: Vec<Value>,
        plan: &mut Plan,
    ) -> Result<(), StoreError> {
        let meta = self.meta(label)?;
        let pks: Vec<Value> = pks
            .into_iter()
            .filter(|pk| plan.deleted.insert((label, key(pk))))
            .collect();
        if pks.is_empty() {
            return Ok(());
        }
        let ctx = Ctx {
            label,
            pk: meta.pk,
            fields: meta.fields,
            relations: meta.relations,
            expressions: meta.expressions,
        };
        let rows: Vec<&Row> = state
            .rows
            .get(label)
            .into_iter()
            .flatten()
            .filter(|r| {
                r.get(meta.pk)
                    .is_some_and(|v| pks.iter().any(|pk| equal(ctx.kind(meta.pk), v, pk)))
            })
            .collect();
        for model in self.registry {
            for rel in model.relations {
                if rel.target != label
                    || !matches!(rel.kind, RelationKind::ForeignKey | RelationKind::OneToOne)
                {
                    continue;
                }
                let kind = ctx.kind(rel.target_field);
                let pointed: Vec<&Value> = rows
                    .iter()
                    .filter_map(|r| r.get(rel.target_field))
                    .filter(|v| !v.is_null())
                    .collect();
                let referrers: Vec<&Row> = state
                    .rows
                    .get(model.label)
                    .into_iter()
                    .flatten()
                    .filter(|r| {
                        r.get(rel.field)
                            .is_some_and(|v| pointed.iter().any(|p| equal(kind, v, p)))
                    })
                    .collect();
                if referrers.is_empty() {
                    continue;
                }
                let their_pks: Vec<Value> = referrers
                    .iter()
                    .filter_map(|r| r.get(model.pk).cloned())
                    .collect();
                match rel.on_delete {
                    OnDelete::Cascade => self.collect(state, model.label, their_pks, plan)?,
                    OnDelete::Protect => {
                        return Err(refused(format!(
                            "Cannot delete some instances of model '{label}' because they are referenced through \
                             protected foreign keys: '{}.{}'.",
                            model.label, rel.name
                        )));
                    }
                    OnDelete::Restrict => {
                        plan.restricted
                            .extend(their_pks.iter().map(|pk| (model.label, key(pk), rel.name)));
                    }
                    OnDelete::SetNull => {
                        plan.updates.extend(
                            their_pks
                                .iter()
                                .map(|pk| (model.label, key(pk), rel.field, Value::Null)),
                        );
                    }
                    OnDelete::SetDefault(Some(json)) => {
                        let value: Value = serde_json::from_str(json).map_err(backend)?;
                        plan.updates.extend(
                            their_pks
                                .iter()
                                .map(|pk| (model.label, key(pk), rel.field, value.clone())),
                        );
                    }
                    OnDelete::SetDefault(None) => {
                        return Err(refused(format!(
                            "{}.{}: SET_DEFAULT with a default that is not a constant",
                            model.label, rel.name
                        )));
                    }
                    OnDelete::DoNothing => {}
                }
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Plan {
    deleted: HashSet<(&'static str, String)>,
    restricted: Vec<(&'static str, String, &'static str)>,
    updates: Vec<(&'static str, String, &'static str, Value)>,
}

impl Store for MemoryStore {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        let pk = serde_json::to_value(pk).map_err(backend)?;
        let kind = M::FIELDS
            .iter()
            .find(|f| f.name == M::PK)
            .map_or(FieldKind::Other, |f| f.kind);
        let found = self
            .read()?
            .rows
            .get(M::LABEL)
            .into_iter()
            .flatten()
            .find(|r| r.get(M::PK).is_some_and(|v| equal(kind, v, &pk)))
            .cloned();
        found.map(typed).transpose()
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.select(&query)?.into_iter().map(typed).collect()
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        Ok(self.select(&query)?.len() as u64)
    }

    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let Value::Object(mut row) = serde_json::to_value(new).map_err(backend)? else {
            return Err(refused(format!("{}: New is not a JSON object", M::LABEL)));
        };
        let mut state = self.write()?;
        let held = state.rows.entry(M::LABEL.to_owned()).or_default();
        for field in M::FIELDS {
            if row.get(field.name).is_some_and(|v| !v.is_null()) {
                continue;
            }
            if field.name == M::PK && matches!(field.kind, FieldKind::Int { .. }) {
                let next = held
                    .iter()
                    .filter_map(|r| r.get(M::PK)?.as_i64())
                    .max()
                    .unwrap_or(0)
                    + 1;
                row.insert(field.name.to_owned(), Value::from(next));
            } else if field.nullable {
                row.insert(field.name.to_owned(), Value::Null);
            } else {
                return Err(refused(format!(
                    "{}.{}: no value given, and the in-memory store applies no default",
                    M::LABEL,
                    field.name
                )));
            }
        }
        let pk = row[M::PK].clone();
        if held.iter().any(|r| r.get(M::PK) == Some(&pk)) {
            return Err(refused(format!(
                "{}: a row with the key {pk} exists already",
                M::LABEL
            )));
        }
        let model: M = typed(row.clone())?;
        held.push(row);
        Ok(model)
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let pk = serde_json::to_value(pk).map_err(backend)?;
        let Value::Object(changes) = serde_json::to_value(changes).map_err(backend)? else {
            return Err(refused(format!(
                "{}: Changes is not a JSON object",
                M::LABEL
            )));
        };
        let mut state = self.write()?;
        let row = state
            .rows
            .get_mut(M::LABEL)
            .and_then(|rows| rows.iter_mut().find(|r| r.get(M::PK) == Some(&pk)))
            .ok_or_else(|| StoreError::DoesNotExist {
                model: M::LABEL.to_owned(),
            })?;
        let mut changed = row.clone();
        changed.extend(changes);
        let model: M = typed(changed.clone())?;
        *row = changed;
        Ok(model)
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.load(std::iter::once(row.clone()))?;
        Ok(row)
    }

    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<u64, StoreError> {
        let pk = serde_json::to_value(pk).map_err(backend)?;
        let label = self.meta(M::LABEL)?.label;
        let mut state = self.write()?;
        let exists = state
            .rows
            .get(label)
            .into_iter()
            .flatten()
            .any(|r| r.get(M::PK) == Some(&pk));
        if !exists {
            return Ok(0);
        }
        let mut plan = Plan::default();
        self.collect(&state, label, vec![pk], &mut plan)?;
        if let Some((model, pk, relation)) = plan
            .restricted
            .iter()
            .find(|(m, k, _)| !plan.deleted.contains(&(*m, k.clone())))
        {
            return Err(refused(format!(
                "Cannot delete some instances of model '{label}' because they are referenced through restricted \
                 foreign keys: '{model}.{relation}' (row {pk})."
            )));
        }
        for (model, row_key, field, value) in &plan.updates {
            if plan.deleted.contains(&(*model, row_key.clone())) {
                continue;
            }
            let pk_name = self.meta(model)?.pk;
            if let Some(row) = state.rows.get_mut(*model).and_then(|rows| {
                rows.iter_mut()
                    .find(|r| r.get(pk_name).map(key).as_deref() == Some(row_key))
            }) {
                row.insert((*field).to_owned(), value.clone());
            }
        }
        let mut deleted = 0;
        for (model, rows) in state.rows.iter_mut() {
            let Ok(meta) = self.meta(model) else { continue };
            let before = rows.len();
            rows.retain(|r| {
                !plan
                    .deleted
                    .contains(&(meta.label, r.get(meta.pk).map(key).unwrap_or_default()))
            });
            deleted += (before - rows.len()) as u64;
        }
        Ok(deleted)
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        let state = self.read()?;
        let held = state.rows.get(M::LABEL);
        let ctx = Ctx {
            label: M::LABEL,
            pk: M::PK,
            fields: M::FIELDS,
            relations: M::RELATIONS,
            expressions: M::EXPRESSIONS,
        };
        let mut found = Vec::new();
        for pk in pks {
            let value = serde_json::to_value(&pk).map_err(backend)?;
            let Some(row) =
                held.and_then(|rows| rows.iter().find(|r| r.get(M::PK) == Some(&value)))
            else {
                continue;
            };
            found.push((pk, ctx.member(&state, row, name)?));
        }
        Ok(found)
    }
}
