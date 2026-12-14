//! A Django queryset as data: what to select ([`Cond`]), in which order ([`Order`]), which slice,
//! whether distinct or empty. Nothing is evaluated here and no SQL is assumed: a store evaluates
//! a query (over SQL, over rows held in memory, or by asking a server), so the same query runs in
//! the service, in WebAssembly and offline.
//!
//! A [`Query<M>`] is built from the typed handles of the generated `fields` modules
//! (`fields::TITLE.icontains("x")`), whose builders take only the field's own value type. Its JSON
//! form ([`RawQuery`]) names fields as text, so a server deserialises it without a model type and
//! checks it against a model's metadata with [`RawQuery::validate`]. The JSON form is
//! deterministic (fixed field order, no maps of unstable order) and strict: an unknown key or
//! lookup is an error.
//!
//! The lazy methods are Django's, as pure functions on the data: `filter` twice is an `and`,
//! `exclude(c)` is `and(not(c))`, slices compose as Django's do, `order_by` replaces the order,
//! `reverse` flips it, and what Django refuses on a sliced queryset (filter, exclude, order_by,
//! reverse, distinct) is an error.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{BitAnd, BitOr, Not};

use serde::{Deserialize, Serialize};

use crate::geometry::Geometry;
use crate::model::{BridgeModel, ExpressionMeta, Field, FieldKind, FieldMeta, Rel, RelationMeta};
use crate::types::{Date, DateTime, Decimal, IpNetwork, Json, Time, Uuid};

/// A value in a condition, in the JSON form of a model's field (the README's table): a decimal is
/// a string at the field's scale, a datetime ISO 8601 with its offset, a geometry
/// `{"srid", "wkt"}`.
pub type Value = serde_json::Value;

/// A lookup of the shared interface: Django's name, `snake_case` in JSON (`"distance_lte"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Op {
    Exact,
    Iexact,
    Contains,
    Icontains,
    Startswith,
    Istartswith,
    Endswith,
    Iendswith,
    Gt,
    Gte,
    Lt,
    Lte,
    In,
    Isnull,
    Range,
    /// Within a distance of a point, in metres: `{"point": <geometry>, "metres": <number>}`.
    Dwithin,
    /// The same, as Django's `distance_lte`.
    DistanceLte,
}

impl Op {
    pub const ALL: [Op; 17] = [
        Op::Exact,
        Op::Iexact,
        Op::Contains,
        Op::Icontains,
        Op::Startswith,
        Op::Istartswith,
        Op::Endswith,
        Op::Iendswith,
        Op::Gt,
        Op::Gte,
        Op::Lt,
        Op::Lte,
        Op::In,
        Op::Isnull,
        Op::Range,
        Op::Dwithin,
        Op::DistanceLte,
    ];

    /// Django's name of the lookup: `icontains`, `in`, `distance_lte`.
    pub fn name(self) -> &'static str {
        match self {
            Op::Exact => "exact",
            Op::Iexact => "iexact",
            Op::Contains => "contains",
            Op::Icontains => "icontains",
            Op::Startswith => "startswith",
            Op::Istartswith => "istartswith",
            Op::Endswith => "endswith",
            Op::Iendswith => "iendswith",
            Op::Gt => "gt",
            Op::Gte => "gte",
            Op::Lt => "lt",
            Op::Lte => "lte",
            Op::In => "in",
            Op::Isnull => "isnull",
            Op::Range => "range",
            Op::Dwithin => "dwithin",
            Op::DistanceLte => "distance_lte",
        }
    }

    fn is_text(self) -> bool {
        matches!(
            self,
            Op::Iexact
                | Op::Contains
                | Op::Icontains
                | Op::Startswith
                | Op::Istartswith
                | Op::Endswith
                | Op::Iendswith
        )
    }

    fn is_ordering(self) -> bool {
        matches!(self, Op::Gt | Op::Gte | Op::Lt | Op::Lte | Op::Range)
    }

    /// Whether the lookup applies to a value of this kind.
    pub fn applies_to(self, kind: FieldKind) -> bool {
        use FieldKind as K;
        match self {
            Op::Isnull => true,
            Op::Exact | Op::In => !matches!(kind, K::Geometry { .. }),
            _ if self.is_text() => matches!(kind, K::Text | K::File | K::Other),
            _ if self.is_ordering() => matches!(
                kind,
                K::Int
                    | K::Float
                    | K::Decimal { .. }
                    | K::DateTime
                    | K::Date
                    | K::Time
                    | K::Text
                    | K::File
                    | K::Uuid
                    | K::Other
            ),
            _ => matches!(kind, K::Geometry { .. }),
        }
    }
}

impl fmt::Display for Op {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A condition on the rows of a model, as Django's `Q` objects compose them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Cond {
    /// `<field>__<op>=<value>` on one of the model's own fields (its `attname`).
    Lookup {
        field: String,
        op: Op,
        value: Value,
    },
    /// The same on an `@expression` member of the model.
    Member {
        name: String,
        op: Op,
        value: Value,
    },
    /// Some row reached through the relation satisfies `cond` (a condition on the related model's
    /// own fields): one relation step. Two `Via`s in an `And` may be met by different related
    /// rows, as Django's `filter(a).filter(b)` across a multi-valued relation; for one related
    /// row to meet several conditions, put them in one `Via`. `Not(Via)` is "no related row",
    /// Django's `exclude` across a relation.
    Via {
        relation: String,
        cond: Box<Cond>,
    },
    And(Vec<Cond>),
    Or(Vec<Cond>),
    Not(Box<Cond>),
}

fn joined(a: Cond, b: Cond, and: bool) -> Cond {
    let parts = |c: Cond| match (c, and) {
        (Cond::And(parts), true) | (Cond::Or(parts), false) => parts,
        (c, _) => vec![c],
    };
    let mut all = parts(a);
    all.extend(parts(b));
    if and { Cond::And(all) } else { Cond::Or(all) }
}

/// `a & b`: both; nested `and`s are flattened, so `a & b & c` is one `and` of three.
impl BitAnd for Cond {
    type Output = Cond;

    fn bitand(self, other: Cond) -> Cond {
        joined(self, other, true)
    }
}

/// `a | b`: either; nested `or`s are flattened.
impl BitOr for Cond {
    type Output = Cond;

    fn bitor(self, other: Cond) -> Cond {
        joined(self, other, false)
    }
}

impl Not for Cond {
    type Output = Cond;

    fn not(self) -> Cond {
        Cond::Not(Box::new(self))
    }
}

/// One key of an ordering.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Order {
    /// A field of the model (`"title"` / `"-title"` in Django).
    Field { name: String, desc: bool },
    /// An `@expression` member of the model.
    Member { name: String, desc: bool },
    /// The distance of a geometry field to a point.
    Distance {
        field: String,
        point: Geometry,
        desc: bool,
    },
}

impl Order {
    /// The same key, the other way round.
    pub fn flipped(mut self) -> Order {
        match &mut self {
            Order::Field { desc, .. }
            | Order::Member { desc, .. }
            | Order::Distance { desc, .. } => *desc = !*desc,
        }
        self
    }
}

const FILTER_SLICED: &str = "Cannot filter a query once a slice has been taken.";
const REORDER_SLICED: &str = "Cannot reorder a query once a slice has been taken.";
const REVERSE_SLICED: &str = "Cannot reverse a query once a slice has been taken.";
const DISTINCT_SLICED: &str = "Cannot create distinct fields once a slice has been taken.";

/// Why a query cannot be built or does not fit a model.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum QueryError {
    /// What Django refuses on a sliced queryset, with Django's message.
    #[error("{0}")]
    Sliced(&'static str),
    #[error("{model} has no field {name}")]
    UnknownField { model: String, name: String },
    #[error("{model} has no relation {name}")]
    UnknownRelation { model: String, name: String },
    #[error("{model} has no expression member {name}")]
    UnknownMember { model: String, name: String },
    #[error("{model}.{name}: the lookup {op} does not apply to a {kind:?} value")]
    OpNotForKind {
        model: String,
        name: String,
        op: Op,
        kind: FieldKind,
    },
    #[error("{model}.{name}__{op}: {value} is not {expected}")]
    BadValue {
        model: String,
        name: String,
        op: Op,
        value: String,
        expected: String,
    },
    /// Django turns `field=None` into `field__isnull=True`; here it is written that way.
    #[error("{model}.{name}__{op}: None is not a value to compare with; use isnull")]
    NullValue { model: String, name: String, op: Op },
    #[error("{model}.{relation}: a condition across a relation cannot cross another one ({inner})")]
    NestedVia {
        model: String,
        relation: String,
        inner: String,
    },
    #[error(
        "{model}.{relation}: the related model's expression members cannot be used across a relation"
    )]
    MemberAcrossRelation { model: String, relation: String },
    #[error("an empty {0} condition")]
    EmptyGroup(&'static str),
}

/// The data of a query, without its model: the JSON form. Built through [`Query`], or read from
/// JSON and checked against a model with [`RawQuery::validate`].
///
/// `order` and `reversed` are Django's `order_by` and `not standard_ordering`: `reverse()` flips
/// whatever ordering applies, now or set later, and leaves an unordered query unordered (as
/// Django does: `reverse()` with no ordering has no effect on the rows' order). `default_ordering`
/// false is `order_by()` with no keys: not even the model's `Meta.ordering`. `offset` and `limit`
/// are Django's low mark and `high - low`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawQuery {
    pub filter: Option<Cond>,
    pub order: Vec<Order>,
    pub default_ordering: bool,
    pub reversed: bool,
    pub offset: u64,
    pub limit: Option<u64>,
    pub distinct: bool,
    pub empty: bool,
}

impl Default for RawQuery {
    /// `Model.objects.all()`.
    fn default() -> RawQuery {
        RawQuery {
            filter: None,
            order: Vec::new(),
            default_ordering: true,
            reversed: false,
            offset: 0,
            limit: None,
            distinct: false,
            empty: false,
        }
    }
}

impl RawQuery {
    /// Whether a slice was taken: Django's `is_sliced`.
    pub fn is_sliced(&self) -> bool {
        self.offset != 0 || self.limit.is_some()
    }

    fn unsliced(&self, message: &'static str) -> Result<(), QueryError> {
        if self.is_sliced() {
            Err(QueryError::Sliced(message))
        } else {
            Ok(())
        }
    }

    /// `filter(cond)`: and-ed with the conditions already there.
    pub fn filter(mut self, cond: Cond) -> Result<RawQuery, QueryError> {
        self.unsliced(FILTER_SLICED)?;
        self.filter = Some(match self.filter.take() {
            None => cond,
            Some(old) => old & cond,
        });
        Ok(self)
    }

    /// `exclude(cond)`: `filter(not cond)`.
    pub fn exclude(self, cond: Cond) -> Result<RawQuery, QueryError> {
        self.filter(!cond)
    }

    /// `order_by(*keys)`: replaces the ordering; with no keys, no ordering at all (not even the
    /// model's default). Keeps `reversed`, as Django keeps `standard_ordering`.
    pub fn order_by(mut self, keys: Vec<Order>) -> Result<RawQuery, QueryError> {
        self.unsliced(REORDER_SLICED)?;
        if keys.is_empty() {
            self.default_ordering = false;
        }
        self.order = keys;
        Ok(self)
    }

    /// `reverse()`.
    pub fn reverse(mut self) -> Result<RawQuery, QueryError> {
        self.unsliced(REVERSE_SLICED)?;
        self.reversed = !self.reversed;
        Ok(self)
    }

    /// `distinct()`.
    pub fn distinct(mut self) -> Result<RawQuery, QueryError> {
        self.unsliced(DISTINCT_SLICED)?;
        self.distinct = true;
        Ok(self)
    }

    /// `[start:stop]` (`stop` None for `[start:]`), composed with a slice already taken exactly as
    /// Django's `Query.set_limits`: `[5:][:3]` is offset 5, limit 3; `[2:8][1:3]` offset 3, limit
    /// 2; a slice that ends where it starts makes the query empty.
    pub fn slice(mut self, start: u64, stop: Option<u64>) -> RawQuery {
        let low = self.offset;
        let mut high = self.limit.map(|limit| low.saturating_add(limit));
        if let Some(stop) = stop {
            let end = low.saturating_add(stop);
            high = Some(high.map_or(end, |h| h.min(end)));
        }
        let start = low.saturating_add(start);
        let low = high.map_or(start, |h| h.min(start));
        self.offset = low;
        self.limit = high.map(|h| h - low);
        if self.limit == Some(0) {
            self.empty = true;
        }
        self
    }

    /// `none()`.
    pub fn none(mut self) -> RawQuery {
        self.empty = true;
        self
    }

    /// Django's `QuerySet.ordered`, for a model whose `Meta.ordering` is `default`: an empty query
    /// counts as ordered, as Django's `EmptyQuerySet` does.
    pub fn is_ordered(&self, default: &[Order]) -> bool {
        self.empty || !self.order.is_empty() || (self.default_ordering && !default.is_empty())
    }

    /// The keys the rows are ordered by, for a model whose `Meta.ordering` is `default`: the
    /// query's own, else the default unless `order_by()` removed it, each flipped when reversed;
    /// empty when the rows come in no defined order.
    pub fn effective_order(&self, default: &[Order]) -> Vec<Order> {
        let keys = if !self.order.is_empty() {
            &self.order[..]
        } else if self.default_ordering {
            default
        } else {
            &[]
        };
        keys.iter()
            .cloned()
            .map(|k| if self.reversed { k.flipped() } else { k })
            .collect()
    }

    /// Checks the query against the model `M`: every field, relation and expression member it
    /// names exists, every lookup applies to its field's kind, and every value has the JSON form
    /// of that kind. The typed query on success.
    pub fn validate<M: BridgeModel>(self) -> Result<Query<M>, QueryError> {
        let model = Model {
            label: M::LABEL,
            fields: M::FIELDS,
            relations: M::RELATIONS,
            expressions: M::EXPRESSIONS,
        };
        if let Some(cond) = &self.filter {
            model.check(cond, None)?;
        }
        for key in &self.order {
            model.check_order(key)?;
        }
        Ok(Query {
            raw: self,
            model: PhantomData,
        })
    }
}

/// The metadata `validate` checks against.
struct Model<'a> {
    label: &'a str,
    fields: &'static [FieldMeta],
    relations: &'static [RelationMeta],
    expressions: &'static [ExpressionMeta],
}

impl Model<'_> {
    fn field(&self, name: &str) -> Result<&'static FieldMeta, QueryError> {
        self.fields
            .iter()
            .find(|f| f.name == name)
            .ok_or_else(|| QueryError::UnknownField {
                model: self.label.to_owned(),
                name: name.to_owned(),
            })
    }

    fn member(&self, name: &str) -> Result<&'static ExpressionMeta, QueryError> {
        self.expressions
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| QueryError::UnknownMember {
                model: self.label.to_owned(),
                name: name.to_owned(),
            })
    }

    /// `across`: the relation this condition is inside of, if any.
    fn check(&self, cond: &Cond, across: Option<&str>) -> Result<(), QueryError> {
        match cond {
            Cond::Lookup { field, op, value } => {
                let meta = self.field(field)?;
                check_lookup(self.label, field, meta.kind, *op, value)
            }
            Cond::Member { name, op, value } => {
                if let Some(relation) = across {
                    return Err(QueryError::MemberAcrossRelation {
                        model: self.label.to_owned(),
                        relation: relation.to_owned(),
                    });
                }
                let meta = self.member(name)?;
                check_lookup(self.label, name, meta.kind, *op, value)
            }
            Cond::Via { relation, cond } => {
                if let Some(outer) = across {
                    return Err(QueryError::NestedVia {
                        model: self.label.to_owned(),
                        relation: outer.to_owned(),
                        inner: relation.clone(),
                    });
                }
                let meta = self
                    .relations
                    .iter()
                    .find(|r| r.name == relation)
                    .ok_or_else(|| QueryError::UnknownRelation {
                        model: self.label.to_owned(),
                        name: relation.clone(),
                    })?;
                let target = Model {
                    label: meta.target,
                    fields: meta.target_fields,
                    relations: &[],
                    expressions: &[],
                };
                target.check(cond, Some(relation)).map_err(|e| match e {
                    // name the relation from this model's side
                    QueryError::NestedVia { inner, .. } => QueryError::NestedVia {
                        model: self.label.to_owned(),
                        relation: relation.clone(),
                        inner,
                    },
                    QueryError::MemberAcrossRelation { .. } => QueryError::MemberAcrossRelation {
                        model: self.label.to_owned(),
                        relation: relation.clone(),
                    },
                    other => other,
                })
            }
            Cond::And(parts) | Cond::Or(parts) => {
                if parts.is_empty() {
                    return Err(QueryError::EmptyGroup(if matches!(cond, Cond::And(_)) {
                        "and"
                    } else {
                        "or"
                    }));
                }
                parts.iter().try_for_each(|c| self.check(c, across))
            }
            Cond::Not(inner) => self.check(inner, across),
        }
    }

    fn check_order(&self, key: &Order) -> Result<(), QueryError> {
        match key {
            Order::Field { name, .. } => self.field(name).map(|_| ()),
            Order::Member { name, .. } => self.member(name).map(|_| ()),
            Order::Distance { field, point, .. } => {
                let meta = self.field(field)?;
                if !matches!(meta.kind, FieldKind::Geometry { .. }) {
                    return Err(QueryError::OpNotForKind {
                        model: self.label.to_owned(),
                        name: field.clone(),
                        op: Op::DistanceLte,
                        kind: meta.kind,
                    });
                }
                if point.x().is_none() {
                    return Err(QueryError::BadValue {
                        model: self.label.to_owned(),
                        name: field.clone(),
                        op: Op::DistanceLte,
                        value: point.to_wkt(),
                        expected: "a point".to_owned(),
                    });
                }
                Ok(())
            }
        }
    }
}

fn check_lookup(
    model: &str,
    name: &str,
    kind: FieldKind,
    op: Op,
    value: &Value,
) -> Result<(), QueryError> {
    if !op.applies_to(kind) {
        return Err(QueryError::OpNotForKind {
            model: model.to_owned(),
            name: name.to_owned(),
            op,
            kind,
        });
    }
    let bad = |expected: &str| QueryError::BadValue {
        model: model.to_owned(),
        name: name.to_owned(),
        op,
        value: value.to_string(),
        expected: expected.to_owned(),
    };
    let one = |v: &Value| -> Result<(), QueryError> {
        if v.is_null() {
            return Err(QueryError::NullValue {
                model: model.to_owned(),
                name: name.to_owned(),
                op,
            });
        }
        if fits(kind, v) {
            Ok(())
        } else {
            Err(bad(&format!("a {kind:?} value")))
        }
    };
    match op {
        Op::Isnull => value
            .as_bool()
            .map(|_| ())
            .ok_or_else(|| bad("true or false")),
        Op::In => value
            .as_array()
            .ok_or_else(|| bad("a list"))?
            .iter()
            .try_for_each(one),
        Op::Range => match value.as_array() {
            Some(pair) if pair.len() == 2 => pair.iter().try_for_each(one),
            _ => Err(bad("a list of two values")),
        },
        Op::Dwithin | Op::DistanceLte => {
            let within = value.as_object().filter(|o| o.len() == 2).and_then(|o| {
                let point = serde_json::from_value::<Geometry>(o.get("point")?.clone()).ok()?;
                let metres = o.get("metres")?.as_f64()?;
                (point.x().is_some() && metres >= 0.0).then_some(())
            });
            within
                .ok_or_else(|| bad("{\"point\": <a point>, \"metres\": <a distance of 0 or more>}"))
        }
        _ => one(value),
    }
}

/// Whether a JSON value is the form of a value of this kind.
fn fits(kind: FieldKind, value: &Value) -> bool {
    use FieldKind as K;
    let text = value.as_str();
    match kind {
        K::Int => value.is_i64() || value.is_u64(),
        K::Float => value.is_number(),
        K::Bool => value.is_boolean(),
        K::Text | K::File => text.is_some(),
        K::Decimal { .. } => text.is_some_and(|t| t.parse::<Decimal>().is_ok()),
        K::DateTime => serde_json::from_value::<DateTimeText>(value.clone()).is_ok(),
        K::Date => serde_json::from_value::<Date>(value.clone()).is_ok(),
        K::Time => serde_json::from_value::<TimeText>(value.clone()).is_ok(),
        K::Uuid => text.is_some_and(|t| t.parse::<Uuid>().is_ok()),
        K::Json | K::Other => true,
        K::Bytes => value
            .as_array()
            .is_some_and(|a| a.iter().all(|b| b.as_u64().is_some_and(|b| b <= 255))),
        K::Geometry { .. } => serde_json::from_value::<Geometry>(value.clone()).is_ok(),
        K::Ip => text.is_some_and(|t| t.parse::<std::net::IpAddr>().is_ok()),
    }
}

// Reading a datetime or a time as the model's fields read them.
#[derive(Deserialize)]
#[serde(transparent)]
struct DateTimeText(
    #[serde(with = "crate::serde_temporal::serde_datetime")]
    #[allow(dead_code)]
    DateTime,
);

#[derive(Deserialize)]
#[serde(transparent)]
struct TimeText(
    #[serde(with = "crate::serde_temporal::serde_time")]
    #[allow(dead_code)]
    Time,
);

// --- the typed side ------------------------------------------------------------------------------

/// A query on the rows of the model `M`, built from its typed handles. It serialises as its
/// [`RawQuery`]; deserialising checks the JSON against `M` ([`RawQuery::validate`]).
pub struct Query<M> {
    raw: RawQuery,
    model: PhantomData<fn() -> M>,
}

impl<M> Query<M> {
    /// `Model.objects.all()`.
    pub fn all() -> Query<M> {
        Query {
            raw: RawQuery::default(),
            model: PhantomData,
        }
    }

    pub fn raw(&self) -> &RawQuery {
        &self.raw
    }

    pub fn into_raw(self) -> RawQuery {
        self.raw
    }

    fn with(raw: RawQuery) -> Query<M> {
        Query {
            raw,
            model: PhantomData,
        }
    }

    /// `filter(q)`; an error on a sliced query, as Django's.
    pub fn filter<D>(self, q: Q<M, D>) -> Result<Query<M>, QueryError> {
        self.raw.filter(q.cond).map(Query::with)
    }

    /// `exclude(q)`: `filter(!q)`.
    pub fn exclude<D>(self, q: Q<M, D>) -> Result<Query<M>, QueryError> {
        self.raw.exclude(q.cond).map(Query::with)
    }

    /// `order_by(keys)`: replaces the ordering; `order_by([])` orders by nothing at all.
    pub fn order_by(
        self,
        keys: impl IntoIterator<Item = OrderBy<M>>,
    ) -> Result<Query<M>, QueryError> {
        self.raw
            .order_by(keys.into_iter().map(|k| k.order).collect())
            .map(Query::with)
    }

    /// `reverse()`.
    pub fn reverse(self) -> Result<Query<M>, QueryError> {
        self.raw.reverse().map(Query::with)
    }

    /// `distinct()`.
    pub fn distinct(self) -> Result<Query<M>, QueryError> {
        self.raw.distinct().map(Query::with)
    }

    /// `[start:stop]`, see [`RawQuery::slice`].
    pub fn slice(self, start: u64, stop: Option<u64>) -> Query<M> {
        Query::with(self.raw.slice(start, stop))
    }

    /// `none()`.
    pub fn none(self) -> Query<M> {
        Query::with(self.raw.none())
    }
}

impl<M> Default for Query<M> {
    fn default() -> Query<M> {
        Query::all()
    }
}

impl<M> Clone for Query<M> {
    fn clone(&self) -> Query<M> {
        Query::with(self.raw.clone())
    }
}

impl<M> PartialEq for Query<M> {
    fn eq(&self, other: &Query<M>) -> bool {
        self.raw == other.raw
    }
}

impl<M> fmt::Debug for Query<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Query").field(&self.raw).finish()
    }
}

impl<M> Serialize for Query<M> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.raw.serialize(serializer)
    }
}

impl<'de, M: BridgeModel> Deserialize<'de> for Query<M> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Query<M>, D::Error> {
        RawQuery::deserialize(deserializer)?
            .validate::<M>()
            .map_err(serde::de::Error::custom)
    }
}

/// A condition on the model `M`, built from its handles (Django's `Q`). `D` is [`Local`] for a
/// condition on `M`'s own fields and [`Joined`] once it crosses a relation, so a condition across
/// a relation cannot be put across another one ([`Rel::via`] takes only a `Local` one).
pub struct Q<M, D = Local> {
    cond: Cond,
    marker: PhantomData<fn() -> (M, D)>,
}

/// A condition on the model's own fields.
pub struct Local;
/// A condition that crosses a relation.
pub struct Joined;

/// How deep the `and` or `or` of two conditions reaches.
pub trait Join<Other> {
    type Out;
}

impl Join<Local> for Local {
    type Out = Local;
}
impl Join<Joined> for Local {
    type Out = Joined;
}
impl Join<Local> for Joined {
    type Out = Joined;
}
impl Join<Joined> for Joined {
    type Out = Joined;
}

impl<M, D> Q<M, D> {
    fn new(cond: Cond) -> Q<M, D> {
        Q {
            cond,
            marker: PhantomData,
        }
    }

    pub fn cond(&self) -> &Cond {
        &self.cond
    }

    pub fn into_cond(self) -> Cond {
        self.cond
    }
}

impl<M, D> Clone for Q<M, D> {
    fn clone(&self) -> Q<M, D> {
        Q::new(self.cond.clone())
    }
}

impl<M, D> PartialEq for Q<M, D> {
    fn eq(&self, other: &Q<M, D>) -> bool {
        self.cond == other.cond
    }
}

impl<M, D> fmt::Debug for Q<M, D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Q").field(&self.cond).finish()
    }
}

impl<M, A: Join<B>, B> BitAnd<Q<M, B>> for Q<M, A> {
    type Output = Q<M, A::Out>;

    fn bitand(self, other: Q<M, B>) -> Q<M, A::Out> {
        Q::new(self.cond & other.cond)
    }
}

impl<M, A: Join<B>, B> BitOr<Q<M, B>> for Q<M, A> {
    type Output = Q<M, A::Out>;

    fn bitor(self, other: Q<M, B>) -> Q<M, A::Out> {
        Q::new(self.cond | other.cond)
    }
}

impl<M, D> Not for Q<M, D> {
    type Output = Q<M, D>;

    fn not(self) -> Q<M, D> {
        Q::new(!self.cond)
    }
}

/// An ordering key of the model `M`: `fields::TITLE.asc()`.
pub struct OrderBy<M> {
    order: Order,
    marker: PhantomData<fn() -> M>,
}

impl<M> OrderBy<M> {
    fn new(order: Order) -> OrderBy<M> {
        OrderBy {
            order,
            marker: PhantomData,
        }
    }

    pub fn order(&self) -> &Order {
        &self.order
    }
}

impl<M> Clone for OrderBy<M> {
    fn clone(&self) -> OrderBy<M> {
        OrderBy::new(self.order.clone())
    }
}

impl<M> fmt::Debug for OrderBy<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OrderBy").field(&self.order).finish()
    }
}

/// The distance of a geometry field to a point, to order by: `fields::LOCATION.distance_to(p).asc()`.
pub struct Distance<M> {
    field: &'static str,
    point: Geometry,
    marker: PhantomData<fn() -> M>,
}

impl<M> Distance<M> {
    pub fn asc(self) -> OrderBy<M> {
        OrderBy::new(Order::Distance {
            field: self.field.to_owned(),
            point: self.point,
            desc: false,
        })
    }

    pub fn desc(self) -> OrderBy<M> {
        OrderBy::new(Order::Distance {
            field: self.field.to_owned(),
            point: self.point,
            desc: true,
        })
    }
}

// --- the value types of the handles ---------------------------------------------------------------

/// The Rust type of a model field, as a handle `Field<M, T>` names it: the lookups take its
/// [`Self::Value`], the type itself or, for a nullable field (`Option<T>`), the `T` inside (None
/// is asked with `isnull`).
pub trait FieldType {
    type Value: LookupValue;
}

/// A value a lookup compares with, written in the JSON form of the field's kind, as the model's
/// serde writes it.
pub trait LookupValue {
    fn to_value(&self, kind: FieldKind) -> Value;
}

/// Values the text lookups (`contains`, `iexact`...) apply to.
pub trait TextValue: LookupValue {}
/// Values with an order (`gt`, `lte`, `range`...).
pub trait OrderedValue: LookupValue {}
/// Values compared by equality (`exact`, `is_in`).
pub trait ExactValue: LookupValue {}

macro_rules! field_types {
    ($($t:ty: [$($marker:ident),*];)*) => {$(
        impl FieldType for $t {
            type Value = $t;
        }
        impl FieldType for Option<$t> {
            type Value = $t;
        }
        $(impl $marker for $t {})*
    )*};
}

field_types! {
    i16: [OrderedValue, ExactValue];
    i32: [OrderedValue, ExactValue];
    i64: [OrderedValue, ExactValue];
    f64: [OrderedValue, ExactValue];
    bool: [ExactValue];
    String: [TextValue, OrderedValue, ExactValue];
    Decimal: [OrderedValue, ExactValue];
    DateTime: [OrderedValue, ExactValue];
    Date: [OrderedValue, ExactValue];
    Time: [OrderedValue, ExactValue];
    Uuid: [OrderedValue, ExactValue];
    IpNetwork: [ExactValue];
    Json: [ExactValue];
    Vec<u8>: [ExactValue];
    Geometry: [];
}

fn json<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("a value of a model field serialises to JSON")
}

macro_rules! plain_values {
    ($($t:ty),*) => {$(
        impl LookupValue for $t {
            fn to_value(&self, _: FieldKind) -> Value {
                json(self)
            }
        }
    )*};
}

plain_values!(
    i16,
    i32,
    i64,
    f64,
    bool,
    String,
    Date,
    Uuid,
    Json,
    Vec<u8>,
    Geometry
);

impl LookupValue for Decimal {
    /// At the field's scale, as the model writes it.
    fn to_value(&self, kind: FieldKind) -> Value {
        match kind {
            FieldKind::Decimal { scale } => {
                Value::String(crate::serde_decimal::decimal_text(self, scale))
            }
            _ => Value::String(self.to_string()),
        }
    }
}

impl LookupValue for DateTime {
    fn to_value(&self, _: FieldKind) -> Value {
        Value::String(crate::serde_temporal::datetime_text(self))
    }
}

impl LookupValue for Time {
    fn to_value(&self, _: FieldKind) -> Value {
        crate::serde_temporal::serde_time::serialize(self, serde_json::value::Serializer)
            .expect("a time serialises to JSON")
    }
}

impl LookupValue for IpNetwork {
    fn to_value(&self, _: FieldKind) -> Value {
        crate::serde_ip::serialize(self, serde_json::value::Serializer)
            .expect("an address serialises to JSON")
    }
}

// --- the builders --------------------------------------------------------------------------------

impl<M: BridgeModel, T: FieldType> Field<M, T> {
    fn value(&self, value: impl Into<T::Value>) -> Value {
        value.into().to_value(self.meta().kind)
    }

    fn lookup(&self, op: Op, value: Value) -> Q<M> {
        Q::new(Cond::Lookup {
            field: self.name.to_owned(),
            op,
            value,
        })
    }

    /// `field=value`. For None use `isnull(true)`.
    pub fn exact(&self, value: impl Into<T::Value>) -> Q<M>
    where
        T::Value: ExactValue,
    {
        self.lookup(Op::Exact, self.value(value))
    }

    /// `field__in=[...]`.
    pub fn is_in<V: Into<T::Value>>(&self, values: impl IntoIterator<Item = V>) -> Q<M>
    where
        T::Value: ExactValue,
    {
        self.lookup(
            Op::In,
            Value::Array(values.into_iter().map(|v| self.value(v)).collect()),
        )
    }

    /// `field__isnull=...`, on any field.
    pub fn isnull(&self, yes: bool) -> Q<M> {
        self.lookup(Op::Isnull, Value::Bool(yes))
    }

    /// `field__range=(low, high)`, both ends included.
    pub fn range(&self, low: impl Into<T::Value>, high: impl Into<T::Value>) -> Q<M>
    where
        T::Value: OrderedValue,
    {
        self.lookup(
            Op::Range,
            Value::Array(vec![self.value(low), self.value(high)]),
        )
    }

    /// Ascending, `"field"`.
    pub fn asc(&self) -> OrderBy<M> {
        OrderBy::new(Order::Field {
            name: self.name.to_owned(),
            desc: false,
        })
    }

    /// Descending, `"-field"`.
    pub fn desc(&self) -> OrderBy<M> {
        OrderBy::new(Order::Field {
            name: self.name.to_owned(),
            desc: true,
        })
    }
}

macro_rules! builders {
    ($bound:ident: $($name:ident => $op:ident, $doc:literal;)*) => {
        impl<M: BridgeModel, T: FieldType> Field<M, T>
        where
            T::Value: $bound,
        {
            $(
                #[doc = $doc]
                pub fn $name(&self, value: impl Into<T::Value>) -> Q<M> {
                    self.lookup(Op::$op, self.value(value))
                }
            )*
        }
    };
}

builders! { TextValue:
    iexact => Iexact, "`field__iexact=value`: equal, ignoring case.";
    contains => Contains, "`field__contains=value`.";
    icontains => Icontains, "`field__icontains=value`: contains, ignoring case.";
    startswith => Startswith, "`field__startswith=value`.";
    istartswith => Istartswith, "`field__istartswith=value`.";
    endswith => Endswith, "`field__endswith=value`.";
    iendswith => Iendswith, "`field__iendswith=value`.";
}

builders! { OrderedValue:
    gt => Gt, "`field__gt=value`.";
    gte => Gte, "`field__gte=value`.";
    lt => Lt, "`field__lt=value`.";
    lte => Lte, "`field__lte=value`.";
}

impl<M: BridgeModel, T: FieldType<Value = Geometry>> Field<M, T> {
    fn within(&self, op: Op, point: Geometry, metres: f64) -> Q<M> {
        let mut value = serde_json::Map::new();
        value.insert("metres".to_owned(), json(&metres));
        value.insert("point".to_owned(), json(&point));
        self.lookup(op, Value::Object(value))
    }

    /// `field__dwithin=(point, D(m=metres))`: within `metres` of the point.
    pub fn dwithin(&self, point: Geometry, metres: f64) -> Q<M> {
        self.within(Op::Dwithin, point, metres)
    }

    /// `field__distance_lte=(point, D(m=metres))`.
    pub fn distance_lte(&self, point: Geometry, metres: f64) -> Q<M> {
        self.within(Op::DistanceLte, point, metres)
    }

    /// The distance to `point`, to order by.
    pub fn distance_to(&self, point: Geometry) -> Distance<M> {
        Distance {
            field: self.name,
            point,
            marker: PhantomData,
        }
    }
}

impl<M, Target> Rel<M, Target> {
    /// Some row reached through the relation satisfies `q`: one relation step
    /// (`fields::DESCRIPTIONS.via(places_description::fields::SUMMARY.isnull(false))`).
    pub fn via(&self, q: Q<Target, Local>) -> Q<M, Joined> {
        Q::new(Cond::Via {
            relation: self.name.to_owned(),
            cond: Box::new(q.cond),
        })
    }
}
