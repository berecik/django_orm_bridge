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
use crate::store::{
    DELETE_SLICED, Deleted, Store, StoreError, UPDATE_SLICED, key_change, no_changes, unsliced,
};
use crate::types::Decimal;

/// The mean radius of the earth (IUGG), for great-circle distances.
pub(crate) const EARTH_RADIUS_M: f64 = 6_371_008.8;

type Row = Map<String, Value>;

/// The rows of one model, with the position of each by its key, and, built on first use and kept
/// up to date, the keys of its rows by the value of a foreign key (for cascades).
#[derive(Clone, Default)]
struct Table {
    /// The model's label (for the journal of an atomic unit).
    label: String,
    rows: Vec<Row>,
    keys: Vec<String>,
    index: HashMap<String, usize>,
    /// By the field of a foreign key: the kind its values are keyed by, and the keys of the rows
    /// holding each value.
    refs: HashMap<&'static str, (FieldKind, HashMap<String, HashSet<String>>)>,
}

/// A row as it was before a write of an atomic unit: what undoing the write puts back (`None`:
/// the row was not there).
struct Before {
    label: String,
    key: String,
    row: Option<Row>,
}

thread_local! {
    /// The journal of the atomic unit whose write runs now on this thread: a write of
    /// `MemoryStore` completes in one poll, so what it changes is recorded here, and only that
    /// (a write of another task, outside the unit, is not).
    static JOURNAL: std::cell::RefCell<Option<Journal>> = const { std::cell::RefCell::new(None) };
    /// The store whose atomic unit is being polled on this thread, by address: a write on that
    /// store itself (not the unit's) would wait for the unit's gate forever, so it is refused.
    static IN_UNIT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A unit's future, polled with its store marked on this thread ([`IN_UNIT`]).
struct Marked<'a, F> {
    run: std::pin::Pin<Box<F>>,
    store: &'a MemoryStore,
}

impl<F: std::future::Future> std::future::Future for Marked<'_, F> {
    type Output = F::Output;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        struct Unmark(usize);
        impl Drop for Unmark {
            fn drop(&mut self) {
                IN_UNIT.with(|m| m.set(self.0));
            }
        }
        let outer = IN_UNIT.with(|m| m.replace(self.store as *const MemoryStore as usize));
        let _unmark = Unmark(outer);
        self.run.as_mut().poll(cx)
    }
}

/// The journal of a unit: shared, never moved out, so a write that panics leaves it whole.
type Journal = std::sync::Arc<std::sync::Mutex<Vec<Before>>>;

fn entries(journal: &Journal) -> std::sync::MutexGuard<'_, Vec<Before>> {
    journal.lock().unwrap_or_else(|p| p.into_inner())
}

/// Records the row `key` of `label` as it is, before a write changes it, when a unit's write runs.
fn journal(label: &str, key: &str, row: impl FnOnce() -> Option<Row>) {
    let current = JOURNAL.with(|j| j.borrow().clone());
    if let Some(journal) = current {
        entries(&journal).push(Before {
            label: label.to_owned(),
            key: key.to_owned(),
            row: row(),
        });
    }
}

/// The table of `label`, created empty (and named) on first use.
fn table_of<'s>(state: &'s mut State, label: &str) -> &'s mut Table {
    let table = state.tables.entry(label.to_owned()).or_default();
    if table.label.is_empty() {
        table.label = label.to_owned();
    }
    table
}

impl Table {
    fn find(&self, key: &str) -> Option<&Row> {
        self.index.get(key).map(|&i| &self.rows[i])
    }

    fn link(&mut self, at: usize, add: bool) {
        let (row, key) = (&self.rows[at], &self.keys[at]);
        for (field, (kind, by_value)) in self.refs.iter_mut() {
            let Some(value) = row.get(*field).filter(|v| !v.is_null()) else {
                continue;
            };
            let value = key_of(*kind, value);
            if add {
                by_value.entry(value).or_default().insert(key.clone());
            } else if let Some(keys) = by_value.get_mut(&value) {
                keys.remove(key);
            }
        }
    }

    /// Puts a row, replacing the one with the same key.
    fn put(&mut self, key: String, row: Row) {
        journal(&self.label, &key, || self.find(&key).cloned());
        match self.index.get(&key) {
            Some(&i) => {
                self.link(i, false);
                self.rows[i] = row;
                self.link(i, true);
            }
            None => {
                let at = self.rows.len();
                self.index.insert(key.clone(), at);
                self.rows.push(row);
                self.keys.push(key);
                self.link(at, true);
            }
        }
    }

    /// Removes the row `key` (the last row takes its place); whether there was one.
    fn remove(&mut self, key: &str) -> bool {
        let Some(at) = self.index.get(key).copied() else {
            return false;
        };
        journal(&self.label, key, || Some(self.rows[at].clone()));
        self.link(at, false);
        self.index.remove(key);
        self.rows.swap_remove(at);
        self.keys.swap_remove(at);
        if at < self.rows.len() {
            self.index.insert(self.keys[at].clone(), at);
        }
        true
    }

    /// The keys of the rows whose `field` holds each value (of `kind`), built on first use.
    fn referring(
        &mut self,
        field: &'static str,
        kind: FieldKind,
    ) -> &HashMap<String, HashSet<String>> {
        if !self.refs.contains_key(field) {
            let mut by_value: HashMap<String, HashSet<String>> = HashMap::new();
            for (row, key) in self.rows.iter().zip(&self.keys) {
                if let Some(value) = row.get(field).filter(|v| !v.is_null()) {
                    by_value
                        .entry(key_of(kind, value))
                        .or_default()
                        .insert(key.clone());
                }
            }
            self.refs.insert(field, (kind, by_value));
        }
        &self.refs[field].1
    }
}

#[derive(Clone, Default)]
struct State {
    /// By model label.
    tables: HashMap<String, Table>,
    /// By (model label, member): the member's value by row key.
    members: HashMap<(String, String), HashMap<String, Value>>,
    /// The models whose every row the store holds (`mark_complete`): queries, relation steps and
    /// cascades read only those.
    complete: HashSet<String>,
}

impl State {
    /// The rows of `label`, which a relation step or a cascade needs in full: `NotCached` unless
    /// the store was told it holds every row of that model.
    fn full(&self, label: &str, needed_by: &str) -> Result<(), StoreError> {
        if self.complete.contains(label) {
            return Ok(());
        }
        Err(StoreError::NotCached {
            model: label.to_owned(),
            what: format!(
                "every row (needed by {needed_by}; mark the model complete once it is loaded)"
            ),
        })
    }
}

/// A store holding rows in memory. Its registry (a generated crate's `registry()`) gives the
/// metadata of every model by label: what a relation step and a cascading delete need.
///
/// Writes apply nothing implicitly: a field the caller's `New` leaves out is NULL when the field
/// is nullable, an integer key is the largest one plus 1, and anything else missing is refused
/// (Django's defaults and `auto_now` are the SQL store's, which applies them as Django does). No
/// foreign key is checked on a write.
///
/// [`MemoryStore`]: rows held in memory as the models' JSON form, every query evaluated in plain
/// Rust with the semantics of the query contract ([`crate::query`]). No feature, no database: it
/// runs in WebAssembly, and it is the reference the SQL store is compared with.
///
/// Rows are indexed by primary key (compared by the key's kind, not its JSON text), a relation step
/// is answered from a hash set of the matching related keys built once per query, and a cascading
/// delete walks a work list, so loading, `get` and a relation step over tens of thousands of rows
/// take milliseconds and a long chain of cascades cannot overflow the stack.
pub struct MemoryStore {
    registry: &'static [ModelMeta],
    state: RwLock<State>,
    /// Held by the atomic unit running now: units run one at a time.
    unit: Gate,
}

/// A lock that is awaited, not blocked on, and holds no guard of `std` across an `.await` (so a
/// future holding it stays `Send`).
#[derive(Default)]
struct Gate {
    state: std::sync::Mutex<(bool, std::collections::VecDeque<std::task::Waker>)>,
}

struct Held<'a>(&'a Gate);

impl Gate {
    async fn hold(&self) -> Held<'_> {
        std::future::poll_fn(|cx| {
            let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if state.0 {
                state.1.push_back(cx.waker().clone());
                std::task::Poll::Pending
            } else {
                state.0 = true;
                std::task::Poll::Ready(())
            }
        })
        .await;
        Held(self)
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let waiting = {
            let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            state.0 = false;
            std::mem::take(&mut state.1)
        };
        waiting.into_iter().for_each(std::task::Waker::wake);
    }
}

fn backend(error: impl std::fmt::Display) -> StoreError {
    StoreError::Backend(error.to_string())
}

/// A JSON value of the store that does not read: the kind found, never the value.
fn json(error: serde_json::Error) -> StoreError {
    crate::store::json_error("MemoryStore", &error)
}

/// A value in the JSON form the store holds rows in: secret fields included, as the rows are
/// this process's ([`crate::secret::with_secrets`]).
fn held_json<T: serde::Serialize>(value: &T) -> Result<Value, StoreError> {
    crate::secret::with_secrets(|| serde_json::to_value(value)).map_err(json)
}

/// A row loaded from JSON without its secret fields (as `parity --rows` writes it): each is
/// `null`, a secret not read, as the model reads it.
fn fill_secrets(meta: &ModelMeta, row: &mut Value) {
    if let Value::Object(row) = row {
        for field in meta.fields.iter().filter(|f| f.secret) {
            row.entry(field.name.to_owned()).or_insert(Value::Null);
        }
    }
}

fn refused(text: impl Into<String>) -> StoreError {
    StoreError::Refused(text.into())
}

fn kind_of(fields: &[FieldMeta], name: &str) -> FieldKind {
    fields
        .iter()
        .find(|f| f.name == name)
        .map_or(FieldKind::Other, |f| f.kind)
}

/// The one text of a value of a kind by which keys are compared: `"9.5"` and `"9.50"` alike, a
/// datetime at UTC, a UUID in lower case; NULL is `null`.
fn key_of(kind: FieldKind, value: &Value) -> String {
    use FieldKind as K;
    if value.is_null() {
        return "null".to_owned();
    }
    let found = match kind {
        K::Int { .. } => value.as_i64().map(|n| n.to_string()),
        // -0.0 and 0.0 are one key, as PostgreSQL compares them
        K::Float => value.as_f64().map(|f| {
            if f == 0.0 {
                "0.0".to_owned()
            } else {
                format!("{f:?}")
            }
        }),
        K::Decimal { .. } => decimal(value).map(|d| d.normalize().to_string()),
        K::DateTime => datetime_of(value).map(|d| d.naive_utc().to_string()),
        K::Uuid => value
            .as_str()
            .and_then(|t| t.parse::<crate::types::Uuid>().ok())
            .map(|u| u.to_string()),
        K::Text | K::File | K::Ip => value.as_str().map(str::to_owned),
        _ => None,
    };
    found.unwrap_or_else(|| value.to_string())
}

/// A row of `meta` to load, checked against its metadata: a JSON object with every field, each
/// value of the field's kind (or null where the field may be), and nothing else.
fn check_row(meta: &ModelMeta, index: usize, row: Value) -> Result<Row, StoreError> {
    let label = meta.label;
    let Value::Object(row) = row else {
        return Err(refused(format!(
            "{label}: row {index} is not a JSON object"
        )));
    };
    for field in meta.fields {
        let Some(value) = row.get(field.name) else {
            return Err(refused(format!(
                "{label}: row {index} has no field {}",
                field.name
            )));
        };
        let null_allowed = field.nullable
            || field.secret   // a secret not read
            || matches!(field.kind, FieldKind::Json | FieldKind::Other) && field.name != meta.pk;
        let fits = if value.is_null() {
            null_allowed
        } else {
            crate::query::value_fits(field.kind, value)
        };
        if !fits {
            let shown = if field.secret {
                "<secret>".to_owned()
            } else {
                value.to_string()
            };
            return Err(refused(format!(
                "{label}: row {index}, field {}: {shown} is not a value of kind {}{}",
                field.name,
                field.kind,
                if field.nullable { " or null" } else { "" }
            )));
        }
    }
    if let Some(extra) = row
        .keys()
        .find(|k| meta.fields.iter().all(|f| f.name != k.as_str()))
    {
        return Err(refused(format!(
            "{label}: row {index}: {extra} is not a field of the model"
        )));
    }
    Ok(row)
}

impl MemoryStore {
    /// The gate of the atomic units, taken by every write and unit. Refused on the thread that
    /// polls a unit of this very store: a write there must go through the unit's store, else it
    /// would wait for the unit to end, which waits for it.
    async fn gate(&self) -> Result<Held<'_>, StoreError> {
        if IN_UNIT.with(|m| m.get()) == self as *const MemoryStore as usize {
            return Err(StoreError::Refused(
                "MemoryStore: a write on the store inside one of its own atomic units: write \
                 through the store the unit is given"
                    .to_owned(),
            ));
        }
        Ok(self.unit.hold().await)
    }

    /// An empty store whose models are those of `registry` (a generated crate's `registry()`).
    pub fn new(registry: &'static [ModelMeta]) -> MemoryStore {
        MemoryStore {
            registry,
            state: RwLock::new(State::default()),
            unit: Gate::default(),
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
        let pk_kind = kind_of(meta.fields, meta.pk);
        // every row checked before any is put: a refused load changes nothing
        let mut checked = Vec::new();
        for (i, mut row) in rows.into_iter().enumerate() {
            fill_secrets(meta, &mut row);
            checked.push(check_row(meta, i, row)?);
        }
        let mut state = self.write()?;
        let table = table_of(&mut state, meta.label);
        for row in checked {
            let key = key_of(pk_kind, &row[meta.pk]);
            table.put(key, row);
        }
        Ok(())
    }

    /// Puts typed rows.
    pub fn load<M: BridgeModel>(
        &self,
        rows: impl IntoIterator<Item = M>,
    ) -> Result<(), StoreError> {
        let rows: Result<Vec<Value>, _> = rows.into_iter().map(|r| held_json(&r)).collect();
        self.load_json(M::LABEL, rows?)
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
        let values: Result<Vec<(Value, Value)>, StoreError> = values
            .into_iter()
            .map(|(pk, v)| Ok((serde_json::to_value(pk).map_err(json)?, v)))
            .collect();
        self.load_expression_json(M::LABEL, name, values?)
    }

    /// The same by label, keys as JSON.
    pub fn load_expression_json(
        &self,
        label: &str,
        name: &str,
        values: impl IntoIterator<Item = (Value, Value)>,
    ) -> Result<(), StoreError> {
        let meta = self.meta(label)?;
        let pk_kind = kind_of(meta.fields, meta.pk);
        let mut state = self.write()?;
        let held = state
            .members
            .entry((meta.label.to_owned(), name.to_owned()))
            .or_default();
        for (pk, value) in values {
            held.insert(key_of(pk_kind, &pk), value);
        }
        Ok(())
    }

    /// Tells the store it holds every row of `M` (after loading them). Queries on a model, relation
    /// steps and cascades into it, and `get` of a key not held, are answered only for such models;
    /// for the others they answer `NotCached` (see [`crate::store`]).
    pub fn mark_complete<M: BridgeModel>(&self) -> Result<(), StoreError> {
        self.mark_complete_label(M::LABEL)
    }

    /// The same by label.
    pub fn mark_complete_label(&self, label: &str) -> Result<(), StoreError> {
        let meta = self.meta(label)?;
        self.write()?.complete.insert(meta.label.to_owned());
        Ok(())
    }

    /// Every model of the registry: the store holds all their rows (a whole `parity --rows`, say).
    pub fn mark_all_complete(&self) -> Result<(), StoreError> {
        let mut state = self.write()?;
        state
            .complete
            .extend(self.registry.iter().map(|m| m.label.to_owned()));
        Ok(())
    }

    /// The rows of a model in its JSON form (in no particular order): without its secret fields,
    /// as the model writes them.
    pub fn rows_json(&self, label: &str) -> Result<Vec<Value>, StoreError> {
        let secrets: Vec<&str> = self
            .meta(label)
            .map(|m| {
                m.fields
                    .iter()
                    .filter(|f| f.secret)
                    .map(|f| f.name)
                    .collect()
            })
            .unwrap_or_default();
        Ok(self
            .read()?
            .tables
            .get(label)
            .map(|t| {
                t.rows
                    .iter()
                    .map(|row| {
                        let mut row = row.clone();
                        for name in &secrets {
                            row.remove(*name);
                        }
                        Value::Object(row)
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// The JSON rows of a query on `M`, ordered and sliced.
    fn select<M: BridgeModel>(
        &self,
        query: &Query<M>,
        ordered: bool,
    ) -> Result<Vec<Row>, StoreError> {
        query.check()?;
        let raw = query.raw();
        if raw.empty {
            return Ok(Vec::new());
        }
        let mut order = if ordered {
            query.effective_order()?
        } else {
            Vec::new()
        };
        if ordered
            && !order
                .iter()
                .any(|k| matches!(k, Order::Field { name, .. } if name == M::PK))
        {
            order.push(Order::Field {
                name: M::PK.to_owned(),
                desc: false,
            });
        }
        let state = self.read()?;
        // a query answers from every row of the model: never from part of them
        state.full(M::LABEL, &format!("a query on {}", M::LABEL))?;
        let model = Ctx {
            label: M::LABEL,
            pk: M::PK,
            fields: M::FIELDS,
            expressions: M::EXPRESSIONS,
        };
        let mut steps = Steps::default();
        if let Some(cond) = &raw.filter {
            steps.prepare(&state, &model, M::RELATIONS, cond)?;
        }
        let mut found = Vec::new();
        for row in state.tables.get(M::LABEL).into_iter().flat_map(|t| &t.rows) {
            let keep = match &raw.filter {
                Some(cond) => model.matches(&state, &steps, row, cond)? == Some(true),
                None => true,
            };
            if keep {
                found.push(row);
            }
        }
        // every key of every row first: a member that is not cached, or a value that does not
        // read, is an error, not a guess, and the comparison is a total order
        let mut keyed = Vec::with_capacity(found.len());
        for row in found {
            let keys: Result<Vec<(SortKey, bool)>, StoreError> = order
                .iter()
                .map(|k| model.sort_key(&state, row, k))
                .collect();
            keyed.push((keys?, row));
        }
        keyed.sort_by(|(a, _), (b, _)| {
            for ((x, desc), (y, _)) in a.iter().zip(b) {
                let ordering = x.cmp(y);
                let ordering = if *desc { ordering.reverse() } else { ordering };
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
    serde_json::from_value(Value::Object(row)).map_err(|e| crate::store::json_error(M::LABEL, &e))
}

/// A sort key: NULL after every value (ascending), then the value by its kind; values of kinds
/// without an order by their JSON text. A total order.
#[derive(PartialEq)]
enum SortKey {
    Value(Sortable),
    Null,
}

#[derive(PartialEq, PartialOrd)]
enum Sortable {
    Int(i64),
    Float(f64),
    Decimal(Decimal),
    DateTime(chrono::NaiveDateTime),
    Date(crate::types::Date),
    Time(crate::types::Time),
    Bool(bool),
    Text(String),
}

impl Eq for SortKey {}

impl Ord for SortKey {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (SortKey::Null, SortKey::Null) => Ordering::Equal,
            (SortKey::Null, _) => Ordering::Greater,
            (_, SortKey::Null) => Ordering::Less,
            // floats are finite here (`check` refuses others): -0.0 equals 0.0, as in PostgreSQL
            (SortKey::Value(a), SortKey::Value(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
        }
    }
}

impl PartialOrd for SortKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn sortable(kind: FieldKind, value: &Value) -> Option<SortKey> {
    use FieldKind as K;
    if value.is_null() {
        return Some(SortKey::Null);
    }
    let found = match kind {
        K::Int { .. } => Sortable::Int(value.as_i64()?),
        K::Float => Sortable::Float(value.as_f64()?),
        K::Decimal { .. } => Sortable::Decimal(decimal(value)?),
        K::DateTime => Sortable::DateTime(datetime_of(value)?.naive_utc()),
        K::Date => Sortable::Date(date_of(value)?),
        K::Time => Sortable::Time(time_of(value)?),
        K::Bool => Sortable::Bool(value.as_bool()?),
        K::Text | K::File | K::Uuid | K::Ip => Sortable::Text(value.as_str()?.to_owned()),
        _ => Sortable::Text(value.to_string()),
    };
    Some(SortKey::Value(found))
}

/// The keys of the related rows that meet the condition of each relation step of a query, by the
/// step's address in the condition: built once per query.
#[derive(Default)]
struct Steps {
    /// The step's field of this model, its kind, and the matching keys.
    sets: HashMap<*const Cond, (&'static str, FieldKind, HashSet<String>)>,
}

impl Steps {
    fn prepare(
        &mut self,
        state: &State,
        model: &Ctx,
        relations: &[RelationMeta],
        cond: &Cond,
    ) -> Result<(), StoreError> {
        match cond {
            Cond::Via {
                relation,
                cond: inner,
            } => {
                let rel = relations
                    .iter()
                    .find(|r| r.name == relation)
                    .ok_or_else(|| {
                        refused(format!("{} has no relation {relation}", model.label))
                    })?;
                let set = related_keys(state, model, rel, inner)?;
                self.sets
                    .insert(cond as *const Cond, (rel.field, model.kind(rel.field), set));
            }
            Cond::And(parts) | Cond::Or(parts) => {
                for part in parts {
                    self.prepare(state, model, relations, part)?;
                }
            }
            Cond::Not(inner) => self.prepare(state, model, relations, inner)?,
            _ => {}
        }
        Ok(())
    }
}

/// The values of `model`'s field `rel.field` that some related row meeting `cond` matches.
fn related_keys(
    state: &State,
    model: &Ctx,
    rel: &RelationMeta,
    cond: &Cond,
) -> Result<HashSet<String>, StoreError> {
    let target = Ctx {
        label: rel.target,
        pk: "",
        fields: rel.target_fields,
        expressions: &[],
    };
    let needed_by = format!("{}.{}", model.label, rel.name);
    state.full(rel.target, &needed_by)?;
    if let (RelationKind::ManyToMany, Some(through)) = (&rel.kind, &rel.through) {
        state.full(through.label, &needed_by)?;
    }
    let target_kind = kind_of(rel.target_fields, rel.target_field);
    // a step inside the step (a server's narrowing composed into a request): its keys once
    let mut inner = Steps::default();
    let target_relations = rel.target_relations.map_or(&[][..], |r| r.get());
    inner.prepare(state, &target, target_relations, cond)?;
    let mut keys = HashSet::new();
    for row in state
        .tables
        .get(rel.target)
        .into_iter()
        .flat_map(|t| &t.rows)
    {
        let Some(value) = row.get(rel.target_field).filter(|v| !v.is_null()) else {
            continue;
        };
        if target.matches(state, &inner, row, cond)? == Some(true) {
            keys.insert(key_of(target_kind, value));
        }
    }
    match (&rel.kind, &rel.through) {
        (RelationKind::ManyToMany, Some(through)) => {
            let here_kind = kind_of(model.fields, rel.field);
            let mut linked = HashSet::new();
            for link in state
                .tables
                .get(through.label)
                .into_iter()
                .flat_map(|t| &t.rows)
            {
                let (Some(source), Some(target)) = (
                    link.get(through.source_field),
                    link.get(through.target_field),
                ) else {
                    continue;
                };
                if keys.contains(&key_of(target_kind, target)) {
                    linked.insert(key_of(here_kind, source));
                }
            }
            Ok(linked)
        }
        (RelationKind::ManyToMany, None) => Err(refused(format!(
            "{}.{}: a many-to-many relation without its through table",
            model.label, rel.name
        ))),
        _ => Ok(keys),
    }
}

/// The metadata a condition is evaluated with.
struct Ctx<'a> {
    label: &'a str,
    pk: &'a str,
    fields: &'static [FieldMeta],
    expressions: &'static [ExpressionMeta],
}

impl Ctx<'_> {
    fn kind(&self, field: &str) -> FieldKind {
        kind_of(self.fields, field)
    }

    fn member_kind(&self, name: &str) -> FieldKind {
        self.expressions
            .iter()
            .find(|e| e.name == name)
            .map_or(FieldKind::Other, |e| e.kind)
    }

    fn member(&self, state: &State, row: &Row, name: &str) -> Result<Value, StoreError> {
        let pk = key_of(self.kind(self.pk), row.get(self.pk).unwrap_or(&Value::Null));
        state
            .members
            .get(&(self.label.to_owned(), name.to_owned()))
            .and_then(|values| values.get(&pk))
            .cloned()
            .ok_or_else(|| StoreError::NotCached {
                model: self.label.to_owned(),
                // no key: the row may be one the caller of a server may not read
                what: format!("the member {name} of a row it does not hold"),
            })
    }

    /// Whether the row meets `cond`: `Some(true)`, `Some(false)`, or None (unknown) where an
    /// `@expression` member is NULL, carried through `Not`, `And` and `Or` as SQL carries it.
    fn matches(
        &self,
        state: &State,
        steps: &Steps,
        row: &Row,
        cond: &Cond,
    ) -> Result<Option<bool>, StoreError> {
        Ok(match cond {
            Cond::Lookup { field, op, value } => Some(lookup(
                self.kind(field),
                *op,
                row.get(field).unwrap_or(&Value::Null),
                value,
            )?),
            Cond::Member { name, op, value } => {
                let actual = self.member(state, row, name)?;
                if actual.is_null() && *op != Op::Isnull {
                    None
                } else {
                    Some(lookup(self.member_kind(name), *op, &actual, value)?)
                }
            }
            Cond::Via { relation, .. } => {
                let (field, kind, set) =
                    steps.sets.get(&(cond as *const Cond)).ok_or_else(|| {
                        refused(format!(
                            "{}.{relation}: a relation step not prepared",
                            self.label
                        ))
                    })?;
                let here = row.get(*field).unwrap_or(&Value::Null);
                Some(!here.is_null() && set.contains(&key_of(*kind, here)))
            }
            Cond::All => Some(true),
            Cond::And(parts) => {
                let mut result = Some(true);
                for part in parts {
                    match self.matches(state, steps, row, part)? {
                        Some(false) => return Ok(Some(false)),
                        None => result = None,
                        Some(true) => {}
                    }
                }
                result
            }
            Cond::Or(parts) => {
                let mut result = Some(false);
                for part in parts {
                    match self.matches(state, steps, row, part)? {
                        Some(true) => return Ok(Some(true)),
                        None => result = None,
                        Some(false) => {}
                    }
                }
                result
            }
            Cond::Not(inner) => self.matches(state, steps, row, inner)?.map(|b| !b),
            // a lookup on a secret field: its error names the field, never the value
            Cond::Secret(inner) => self.matches(state, steps, row, inner).map_err(|_| {
                refused(format!(
                    "{}.{}: the value of a condition on a secret field does not fit it",
                    self.label,
                    crate::query::secret_field_of(inner)
                ))
            })?,
        })
    }

    fn sort_key(
        &self,
        state: &State,
        row: &Row,
        key: &Order,
    ) -> Result<(SortKey, bool), StoreError> {
        let (kind, value, desc) = match key {
            Order::Field { name, desc } => (
                self.kind(name),
                row.get(name).cloned().unwrap_or(Value::Null),
                *desc,
            ),
            Order::Member { name, desc } => (
                self.member_kind(name),
                self.member(state, row, name)?,
                *desc,
            ),
            Order::Distance { field, point, desc } => {
                let value = match row.get(field) {
                    None | Some(Value::Null) => Value::Null,
                    Some(value) => Value::from(distance(value, point)?),
                };
                (FieldKind::Float, value, *desc)
            }
        };
        let found = sortable(kind, &value).ok_or_else(|| {
            backend(format!(
                "{}: a value is not of kind {kind} to order by (the value is left out)",
                self.label
            ))
        })?;
        Ok((found, desc))
    }
}

/// The great-circle distance in metres between a stored point and a point.
fn distance(stored: &Value, point: &Geometry) -> Result<f64, StoreError> {
    let stored: Geometry = serde_json::from_value(stored.clone()).map_err(json)?;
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
        K::Json => json_equal(a, b).then_some(Ordering::Equal),
        _ => (a == b).then_some(Ordering::Equal),
    }
}

/// JSON values equal as `jsonb` compares them: numbers numerically (`1` equals `1.0`).
fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (decimal(a), decimal(b)) {
            (Some(x), Some(y)) => x == y,
            _ => x.as_f64() == y.as_f64(),
        },
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| json_equal(v, w)))
        }
        _ => a == b,
    }
}

fn decimal(value: &Value) -> Option<Decimal> {
    match value {
        Value::String(text) => text.parse().ok(),
        Value::Number(n) => {
            let text = n.to_string();
            text.parse()
                .ok()
                .or_else(|| Decimal::from_scientific(&text).ok())
        }
        _ => None,
    }
}

fn equal(kind: FieldKind, a: &Value, b: &Value) -> bool {
    compare(kind, a, b) == Some(Ordering::Equal)
}

fn text(value: &Value) -> Option<&str> {
    value.as_str()
}

/// Upper case as PostgreSQL's `UPPER` with a libc collation, and so Django's case-insensitive
/// lookups: each code point by Unicode's simple mapping, kept when its upper case is not one
/// code point.
pub(crate) fn upper(text: &str) -> String {
    text.chars().map(simple_upper).collect()
}

/// Unicode's simple upper-case mapping of a code point (the tables of the Rust toolchain:
/// Unicode 17.0 on Rust 1.94 to 1.96): `char::to_uppercase` where it gives one code point; where it
/// gives several (the full, special-casing mapping), the simple mapping of `UnicodeData.txt`,
/// which is one code point for the Greek letters with ypogegrammeni and none (the code point
/// itself) for every other.
fn simple_upper(c: char) -> char {
    let mut upper = c.to_uppercase();
    match (upper.next(), upper.next()) {
        (Some(u), None) => u,
        _ => {
            let code = c as u32;
            let mapped = match code {
                // ᾀ..ᾇ, ᾐ..ᾗ, ᾠ..ᾧ: their capital with prosgegrammeni, 8 further on
                0x1F80..=0x1F87 | 0x1F90..=0x1F97 | 0x1FA0..=0x1FA7 => code + 8,
                0x1FB3 => 0x1FBC,
                0x1FC3 => 0x1FCC,
                0x1FF3 => 0x1FFC,
                _ => code,
            };
            char::from_u32(mapped).unwrap_or(c)
        }
    }
}

/// A lookup of the column value `actual` against `wanted`.
fn lookup(kind: FieldKind, op: Op, actual: &Value, wanted: &Value) -> Result<bool, StoreError> {
    if op == Op::Isnull {
        return Ok(actual.is_null() == wanted.as_bool().unwrap_or(false));
    }
    if actual.is_null() {
        return Ok(false);
    }
    let up = |v: &Value| text(v).map(upper);
    let ordered = |want: Ordering| compare(kind, actual, wanted).is_some_and(|o| o == want);
    Ok(match op {
        Op::Exact => equal(kind, actual, wanted),
        Op::Iexact => up(actual).is_some() && up(actual) == up(wanted),
        Op::Contains => matches!((text(actual), text(wanted)), (Some(a), Some(w)) if a.contains(w)),
        Op::Icontains => matches!((up(actual), up(wanted)), (Some(a), Some(w)) if a.contains(&w)),
        Op::Startswith => {
            matches!((text(actual), text(wanted)), (Some(a), Some(w)) if a.starts_with(w))
        }
        Op::Istartswith => {
            matches!((up(actual), up(wanted)), (Some(a), Some(w)) if a.starts_with(&w))
        }
        Op::Endswith => {
            matches!((text(actual), text(wanted)), (Some(a), Some(w)) if a.ends_with(w))
        }
        Op::Iendswith => matches!((up(actual), up(wanted)), (Some(a), Some(w)) if a.ends_with(&w)),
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
            let point: Geometry = serde_json::from_value(wanted["point"].clone()).map_err(json)?;
            let metres = wanted["metres"].as_f64().unwrap_or(-1.0);
            distance(actual, &point)? <= metres
        }
        Op::Isnull => unreachable!("handled above"),
    })
}

/// What a delete reaches, as Django's collector decides it.
#[derive(Default)]
struct Plan {
    /// By label: the keys of the rows deleted.
    deleted: HashMap<&'static str, HashSet<String>>,
    restricted: Vec<(&'static str, String, &'static str, &'static str)>,
    updates: Vec<(&'static str, String, &'static str, Value)>,
}

impl Plan {
    fn is_deleted(&self, label: &str, key: &str) -> bool {
        self.deleted
            .get(label)
            .is_some_and(|keys| keys.contains(key))
    }
}

impl MemoryStore {
    /// What deleting the rows `keys` of `label` deletes and changes, as Django's collector
    /// decides it, over one work list (no recursion); refuses on `PROTECT`, and on `RESTRICT`
    /// unless the row goes too.
    fn collect(
        &self,
        state: &mut State,
        label: &'static str,
        keys: Vec<String>,
        plan: &mut Plan,
    ) -> Result<(), StoreError> {
        let mut work = vec![(label, keys)];
        while let Some((label, keys)) = work.pop() {
            let meta = self.meta(label)?;
            let fresh: Vec<String> = keys
                .into_iter()
                .filter(|k| {
                    plan.deleted
                        .entry(meta.label)
                        .or_default()
                        .insert(k.clone())
                })
                .collect();
            if fresh.is_empty() {
                continue;
            }
            for model in self.registry {
                for rel in model.relations {
                    if rel.target != label
                        || !matches!(rel.kind, RelationKind::ForeignKey | RelationKind::OneToOne)
                        || rel.on_delete == OnDelete::DoNothing
                    {
                        continue;
                    }
                    state.full(
                        model.label,
                        &format!("deleting {label} ({}.{})", model.label, rel.name),
                    )?;
                    let kind = kind_of(meta.fields, rel.target_field);
                    // the values the referring rows point to: the deleted rows' target field
                    let pointed: Vec<String> = {
                        let table = state.tables.get(label);
                        fresh
                            .iter()
                            .filter_map(|k| table.and_then(|t| t.find(k)))
                            .filter_map(|r| r.get(rel.target_field).filter(|v| !v.is_null()))
                            .map(|v| key_of(kind, v))
                            .collect()
                    };
                    let Some(referring) = state.tables.get_mut(model.label) else {
                        continue;
                    };
                    let by_value = referring.referring(rel.field, kind);
                    let mut their: Vec<String> = pointed
                        .iter()
                        .filter_map(|v| by_value.get(v))
                        .flatten()
                        .cloned()
                        .collect();
                    their.sort();
                    their.dedup();
                    if their.is_empty() {
                        continue;
                    }
                    match rel.on_delete {
                        OnDelete::Cascade => work.push((model.label, their)),
                        OnDelete::Protect => {
                            return Err(refused(format!(
                                "Cannot delete some instances of model '{label}' because they are referenced through \
                                 protected foreign keys: '{}.{}'.",
                                model.label, rel.name
                            )));
                        }
                        OnDelete::Restrict => plan
                            .restricted
                            .extend(their.into_iter().map(|k| (model.label, k, rel.name, label))),
                        OnDelete::SetNull => plan.updates.extend(
                            their
                                .into_iter()
                                .map(|k| (model.label, k, rel.field, Value::Null)),
                        ),
                        OnDelete::SetDefault(Some(json)) => {
                            let value: Value = serde_json::from_str(json).map_err(self::json)?;
                            plan.updates.extend(
                                their
                                    .into_iter()
                                    .map(|k| (model.label, k, rel.field, value.clone())),
                            );
                        }
                        OnDelete::SetDefault(None) => {
                            return Err(refused(format!(
                                "{}.{}: SET_DEFAULT with a default that is not a constant",
                                model.label, rel.name
                            )));
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// Deletes the rows `keys` of `label` in one collector; what was deleted, per model.
    fn delete_keys(&self, label: &'static str, keys: Vec<String>) -> Result<Deleted, StoreError> {
        let mut state = self.write()?;
        let keys: Vec<String> = keys
            .into_iter()
            .filter(|k| state.tables.get(label).is_some_and(|t| t.find(k).is_some()))
            .collect();
        if keys.is_empty() {
            return Ok(Deleted::default());
        }
        let mut plan = Plan::default();
        self.collect(&mut state, label, keys, &mut plan)?;
        // the refusal names the relation, never the key of the row that restricts (a row the
        // caller of a server may not read)
        if let Some((model, _, relation, of)) = plan
            .restricted
            .iter()
            .find(|(m, k, _, _)| !plan.is_deleted(m, k))
        {
            return Err(refused(format!(
                "Cannot delete some instances of model '{of}' because they are referenced through restricted \
                 foreign keys: '{model}.{relation}'."
            )));
        }
        for (model, key, field, value) in &plan.updates {
            if plan.is_deleted(model, key) {
                continue;
            }
            if let Some(table) = state.tables.get_mut(*model)
                && let Some(mut row) = table.find(key).cloned()
            {
                row.insert((*field).to_owned(), value.clone());
                table.put(key.clone(), row);
            }
        }
        let mut counts = Vec::new();
        for (label, keys) in &plan.deleted {
            if let Some(table) = state.tables.get_mut(*label) {
                let n = keys.iter().filter(|k| table.remove(k)).count() as u64;
                counts.push(((*label).to_owned(), n));
            }
        }
        Ok(Deleted::from_counts(counts))
    }

    fn changes_of<M: BridgeModel>(changes: M::Changes) -> Result<Row, StoreError> {
        match held_json(&changes)? {
            Value::Object(changes) => Ok(changes),
            _ => Err(refused(format!(
                "{}: Changes is not a JSON object",
                M::LABEL
            ))),
        }
    }

    /// The row `key` with `changes` applied; a change of its key refused.
    fn changed<M: BridgeModel>(key: &str, mut row: Row, changes: &Row) -> Result<Row, StoreError> {
        if let Some(pk) = changes.get(M::PK)
            && key_of(kind_of(M::FIELDS, M::PK), pk) != key
        {
            return Err(key_change(M::LABEL));
        }
        row.extend(changes.clone());
        Ok(row)
    }

    fn pk_key<M: BridgeModel>(pk: &M::Pk) -> Result<String, StoreError> {
        Ok(key_of(
            kind_of(M::FIELDS, M::PK),
            &serde_json::to_value(pk).map_err(json)?,
        ))
    }

    fn row_keys<M: BridgeModel>(rows: &[Row]) -> Vec<String> {
        let kind = kind_of(M::FIELDS, M::PK);
        rows.iter()
            .map(|r| key_of(kind, r.get(M::PK).unwrap_or(&Value::Null)))
            .collect()
    }
}

impl Store for MemoryStore {
    /// One rule: every write takes the gate of the units, and a unit holds it for its whole
    /// duration. So units run one at a time, and a write outside a unit waits while one is open:
    /// nothing is written that undoing a unit could overwrite. The unit's writes are journalled
    /// (each row as it was) and undone when it fails, panics or its future is dropped before it
    /// ends. A unit nested in a unit (on the store the outer unit is given) is a savepoint, as on
    /// `SeaOrmStore`: its failure undoes its own writes only, and the outer unit goes on. Reads
    /// do not wait.
    async fn atomic<U: crate::store::AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        let _held = self.gate().await?;
        let journal: Journal = Default::default();
        let mut undo = UndoOnDrop {
            store: self,
            journal: &journal,
            ended: false,
        };
        let in_unit = InUnit {
            store: self,
            journal: &journal,
        };
        let done = Marked {
            run: Box::pin(unit.run(&in_unit)),
            store: self,
        }
        .await;
        if done.is_err() {
            self.undo(&journal, 0)?;
        }
        undo.ended = true;
        done
    }

    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        let key = Self::pk_key::<M>(&pk)?;
        let state = self.read()?;
        let found = state
            .tables
            .get(M::LABEL)
            .and_then(|t| t.find(&key))
            .cloned();
        if found.is_none() && !state.complete.contains(M::LABEL) {
            // absent here is not absent on the server: only a complete model says "no such row"
            return Err(StoreError::NotCached {
                model: M::LABEL.to_owned(),
                what: format!(
                    "the row {key} (the store does not hold every row; mark the model complete once it is loaded)"
                ),
            });
        }
        found.map(typed).transpose()
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.select(&query, true)?.into_iter().map(typed).collect()
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        // ordered only when a slice depends on the order
        let ordered = query.raw().is_sliced();
        Ok(self.select(&query, ordered)?.len() as u64)
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        let state = self.read()?;
        let table = state.tables.get(M::LABEL);
        let ctx = Ctx {
            label: M::LABEL,
            pk: M::PK,
            fields: M::FIELDS,
            expressions: M::EXPRESSIONS,
        };
        let mut found = Vec::new();
        for pk in pks {
            let Some(row) = table.and_then(|t| t.find(&Self::pk_key::<M>(&pk).ok()?)) else {
                continue;
            };
            found.push((pk, ctx.member(&state, row, name)?));
        }
        Ok(found)
    }

    /// Takes the gate of the atomic units, as every write does: no write lands inside a unit
    /// that could be undone over it.
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let _held = self.gate().await?;
        self.insert_now::<M>(new).await
    }

    /// Takes the gate of the atomic units, as every write does: no write lands inside a unit
    /// that could be undone over it.
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let _held = self.gate().await?;
        self.update_now::<M>(pk, changes).await
    }

    /// Takes the gate of the atomic units, as every write does: no write lands inside a unit
    /// that could be undone over it.
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        let _held = self.gate().await?;
        self.save_now(row).await
    }

    /// Takes the gate of the atomic units, as every write does: no write lands inside a unit
    /// that could be undone over it.
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        let _held = self.gate().await?;
        self.delete_now::<M>(pk).await
    }

    /// Takes the gate of the atomic units, as every write does: no write lands inside a unit
    /// that could be undone over it.
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        let _held = self.gate().await?;
        self.update_where_now(query, changes).await
    }

    /// Takes the gate of the atomic units, as every write does: no write lands inside a unit
    /// that could be undone over it.
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        let _held = self.gate().await?;
        self.delete_where_now(query).await
    }
}

/// The writes themselves, without the gate: what a unit's store (which holds it) calls.
impl MemoryStore {
    async fn insert_now<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        let Value::Object(mut row) = held_json(&new)? else {
            return Err(refused(format!("{}: New is not a JSON object", M::LABEL)));
        };
        let mut state = self.write()?;
        let table = table_of(&mut state, M::LABEL);
        for field in M::FIELDS {
            if row.get(field.name).is_some_and(|v| !v.is_null()) {
                continue;
            }
            if field.name == M::PK && matches!(field.kind, FieldKind::Int { .. }) {
                let next = table
                    .rows
                    .iter()
                    .filter_map(|r| r.get(M::PK)?.as_i64())
                    .max()
                    .unwrap_or(0)
                    .checked_add(1)
                    .ok_or_else(|| refused(format!("{}: no key above {}", M::LABEL, i64::MAX)))?;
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
        let key = key_of(kind_of(M::FIELDS, M::PK), &pk);
        if table.find(&key).is_some() {
            return Err(StoreError::Conflict(format!(
                "{}: a row with the key {pk} exists already",
                M::LABEL
            )));
        }
        let model: M = typed(row.clone())?;
        table.put(key, row);
        Ok(model)
    }

    async fn update_now<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        let key = Self::pk_key::<M>(&pk)?;
        let changes = Self::changes_of::<M>(changes)?;
        let mut state = self.write()?;
        let table = state.tables.get_mut(M::LABEL);
        let row = table
            .as_ref()
            .and_then(|t| t.find(&key))
            .cloned()
            .ok_or_else(|| StoreError::DoesNotExist {
                model: M::LABEL.to_owned(),
            })?;
        let changed = Self::changed::<M>(&key, row, &changes)?;
        let model: M = typed(changed.clone())?;
        if let Some(table) = table {
            table.put(key, changed);
        }
        Ok(model)
    }

    /// The whole row written; a secret field the row did not read (`None`) keeps its stored value,
    /// and a new row with one is refused ([`crate::secret`]).
    async fn save_now<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        let key = Self::pk_key::<M>(&row.pk())?;
        let withheld = crate::secret::withheld(&row).map_err(json)?;
        let mut json = held_json(&row)?;
        if !withheld.is_empty() {
            let state = self.read()?;
            let Some(stored) = state.tables.get(M::LABEL).and_then(|t| t.find(&key)) else {
                return Err(crate::secret::not_read(M::LABEL, withheld[0]));
            };
            if let Value::Object(fields) = &mut json {
                for name in withheld {
                    if let Some(value) = stored.get(name) {
                        fields.insert(name.to_owned(), value.clone());
                    }
                }
            }
        }
        self.load_json(M::LABEL, [json])?;
        let stored = self
            .read()?
            .tables
            .get(M::LABEL)
            .and_then(|t| t.find(&key))
            .cloned();
        stored.map_or(Ok(row), typed)
    }

    async fn delete_now<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        let label = self.meta(M::LABEL)?.label;
        self.delete_keys(label, vec![Self::pk_key::<M>(&pk)?])
    }

    /// Every row of the query changed at once (all checked before any is written); no
    /// `auto_now`, as Django's `QuerySet.update()`; 0 for no changes; a slice or a key change
    /// refused.
    async fn update_where_now<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        unsliced(&query, UPDATE_SLICED)?;
        if no_changes(&changes)? {
            return Ok(0);
        }
        let changes = Self::changes_of::<M>(changes)?;
        let keys = Self::row_keys::<M>(&self.select(&query, false)?);
        let mut state = self.write()?;
        let Some(table) = state.tables.get_mut(M::LABEL) else {
            return Ok(0);
        };
        let mut changed = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(row) = table.find(&key).cloned() {
                let row = Self::changed::<M>(&key, row, &changes)?;
                typed::<M>(row.clone())?;
                changed.push((key, row));
            }
        }
        let n = changed.len() as u64;
        for (key, row) in changed {
            table.put(key, row);
        }
        Ok(n)
    }

    /// Every row of the query in one collector, as Django's `QuerySet.delete()`; a slice refused.
    async fn delete_where_now<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> Result<Deleted, StoreError> {
        unsliced(&query, DELETE_SLICED)?;
        let label = self.meta(M::LABEL)?.label;
        let keys = Self::row_keys::<M>(&self.select(&query, false)?);
        self.delete_keys(label, keys)
    }
}

impl MemoryStore {
    /// Undoes the journalled writes from `mark` on, the last first.
    fn undo(&self, journal: &Journal, mark: usize) -> Result<(), StoreError> {
        let entries: Vec<Before> = {
            let mut journal = entries(journal);
            let at = mark.min(journal.len());
            journal.split_off(at)
        };
        // a write that panicked inside the unit poisoned the lock: the journal still holds every
        // row as it was before the unit, so the whole unit's undo puts the store back as it was
        // and it works on
        let (mut state, poisoned) = match self.state.write() {
            Ok(state) => (state, false),
            Err(poisoned) => (poisoned.into_inner(), true),
        };
        for before in entries.into_iter().rev() {
            let table = table_of(&mut state, &before.label);
            match before.row {
                Some(row) => table.put(before.key, row),
                None => {
                    table.remove(&before.key);
                }
            }
        }
        drop(state);
        if poisoned {
            if mark == 0 {
                self.state.clear_poison();
            } else {
                return Err(backend("the store's lock is poisoned"));
            }
        }
        Ok(())
    }
}

/// Undoes a unit whose future is dropped before it ends (a cancelled request).
struct UndoOnDrop<'a> {
    store: &'a MemoryStore,
    journal: &'a Journal,
    ended: bool,
}

impl Drop for UndoOnDrop<'_> {
    fn drop(&mut self) {
        if !self.ended {
            let _ = self.store.undo(self.journal, 0);
        }
    }
}

/// The store a unit of `MemoryStore` runs on: its writes are journalled.
struct InUnit<'a> {
    store: &'a MemoryStore,
    journal: &'a Journal,
}

/// A write of the store, polled with the unit's journal on this thread.
struct Journaled<'a, F> {
    write: std::pin::Pin<Box<F>>,
    journal: &'a Journal,
}

/// Puts back the thread's journal as it was, also when the write panics.
struct Restore(Option<Journal>);

impl Drop for Restore {
    fn drop(&mut self) {
        let outer = self.0.take();
        JOURNAL.with(|j| *j.borrow_mut() = outer);
    }
}

impl<F: std::future::Future> std::future::Future for Journaled<'_, F> {
    type Output = F::Output;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<F::Output> {
        let outer = JOURNAL.with(|j| j.replace(Some(self.journal.clone())));
        let _restore = Restore(outer);
        self.write.as_mut().poll(cx)
    }
}

impl<'a> InUnit<'a> {
    fn journaled<F: std::future::Future>(&self, write: F) -> Journaled<'a, F> {
        Journaled {
            write: Box::pin(write),
            journal: self.journal,
        }
    }
}

impl Store for InUnit<'_> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.store.get(pk).await
    }

    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.store.list(query).await
    }

    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.store.count(query).await
    }

    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.journaled(self.store.insert_now::<M>(new)).await
    }

    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        self.journaled(self.store.update_now::<M>(pk, changes))
            .await
    }

    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.journaled(self.store.save_now(row)).await
    }

    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.journaled(self.store.delete_now::<M>(pk)).await
    }

    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.store.expression_values::<M>(name, pks).await
    }

    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.journaled(self.store.update_where_now(query, changes))
            .await
    }

    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.journaled(self.store.delete_where_now(query)).await
    }

    /// A savepoint: the inner unit's failure undoes its own writes, the outer unit goes on.
    async fn atomic<U: crate::store::AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        let mark = entries(self.journal).len();
        let done = unit.run(self).await;
        if done.is_err() {
            self.store.undo(self.journal, mark)?;
        }
        done
    }
}
