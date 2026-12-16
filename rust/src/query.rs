//! A Django queryset as data: what to select ([`Cond`]), in which order ([`Order`]), which slice,
//! whether distinct or empty. Nothing is evaluated here and no SQL is assumed: a store evaluates
//! a query (over SQL, over rows held in memory, or by asking a server), so the same query runs in
//! the service, in WebAssembly and offline.
//!
//! A [`Query<M>`] is built from the typed handles of the generated `fields` and `expressions`
//! modules (`fields::TITLE.icontains("x")`), whose builders take only the field's own value type.
//! Its JSON form ([`RawQuery`]) names fields as text, so a server deserialises it without a model
//! type and checks it against a model's metadata with [`RawQuery::validate`].
//!
//! The lazy methods are Django's, as pure functions on the data: `filter` twice is an `and`,
//! `exclude(c)` is `and(not(c))`, slices compose as Django's do, `order_by` replaces the order,
//! `reverse` flips whatever ordering applies (an unordered query stays unordered, as in Django),
//! and what Django refuses on a sliced queryset (filter, exclude, order_by, reverse, distinct) is
//! an error. `exact(None)` does not exist: None is asked with `isnull(true)`.
//!
//! # What every store must implement
//!
//! A store (SQL, in memory, remote) gives the rows of a query with these semantics; tests compare
//! the stores with Django on the same rows (`python/tests/e2e/queries.py`).
//!
//! - **None, fields.** A lookup on a NULL column is false (`isnull` aside); `Not(lookup)` on a
//!   NULL column is true: Django's two-valued result for fields (`exclude(price__gt=5)` keeps the
//!   rows without a price; SQL: `NOT (<lookup> AND col IS NOT NULL)`).
//! - **None, `@expression` members.** Three-valued, as Django leaves annotations: a lookup on a
//!   NULL member is unknown, `Not(unknown)` is unknown, `And`/`Or` follow SQL's logic, and a row
//!   whose condition is unknown is not returned (`exclude(member=x)` drops the rows where the
//!   member is NULL).
//! - **`in`.** `in []` matches nothing; `Not(in [])` matches every row; a `null` in the list is
//!   refused (`validate`: use `isnull`), because Django gives it two meanings (see the table
//!   below).
//! - **Text.** `exact` (and `in`, `gt`...) compare text as it is, code point by code point (no
//!   collation, no normalisation). The case-insensitive lookups compare as Django does on
//!   PostgreSQL, `UPPER(a)` with `UPPER(b)`: each code point by Unicode's *simple* upper-case
//!   mapping (`UnicodeData.txt`; one code point to one; a code point without one stays; no
//!   context: a final sigma is a sigma), in the Unicode version of the Rust toolchain's tables
//!   (17.0 on Rust 1.94 to 1.96). A SQL store uses the database's `UPPER`, which follows its
//!   locale and its C library's tables: with a libc collation (`en_US.utf8`) that is the simple
//!   mapping of the library's Unicode version, so letters added in recent versions (Unicode 16
//!   and 17) can differ; with an ICU collation `upper('ß')` is `SS` and the stores differ. `contains`/`startswith`/`endswith` match literally: `%`, `_` and `\` are
//!   no wildcards. Ordering text and `gt`/`lt` on text follow the store's collation: a SQL store
//!   the database's, the in-memory store code point order. **These can differ** (accents, case),
//!   so a query that orders or compares text gives the same rows everywhere only where both
//!   orders agree.
//! - **Values.** Datetimes compare as instants whatever their offset; decimals numerically, and a
//!   decimal value is never rounded to the field's scale (`price="0.001"` does not match `0.00`;
//!   a value beyond 28 significant digits, which Django would accept, is refused); a float `-0.0`
//!   equals `0.0`; a JSON field's `exact` compares numbers numerically (`1` equals `1.0`), as
//!   `jsonb` does. `range` is inclusive at both ends (reversed bounds match nothing); `dwithin` and
//!   `distance_lte` are inclusive (`<=`).
//! - **Refused values.** A NUL character in text (or in a JSON value), which PostgreSQL cannot
//!   store; a non-finite float; `null` as a value (`isnull` instead); a value not of the field's
//!   kind or out of an integer's width.
//! - **Limits.** At most [`MAX_NODES`] condition nodes (an `in` list is one node), nesting at
//!   most [`MAX_DEPTH`] deep, an `in` list of at most [`MAX_IN`] values, at most [`MAX_ORDER`]
//!   ordering keys, an offset and a limit at most [`MAX_SLICE`] (2^63-1). Every store refuses the
//!   same queries ([`QueryError::TooLarge`]).
//! - **Ordering.** Numbers, decimals, dates, times and datetimes by value (instants), booleans
//!   `false` before `true`, text by the store's collation (below), UUIDs by their canonical
//!   lower-case text (PostgreSQL's byte order). A field holding an address, JSON, a geometry, bytes
//!   or a project type cannot be an ordering key ([`QueryError::NotOrderable`]): the stores order
//!   them differently. NULLs come last ascending and first descending, as PostgreSQL orders them. The
//!   keys are the query's, else the model's `Meta.ordering` ([`Query::effective_order`]); every
//!   store then orders by the primary key as the last key, so rows equal on every key, and the
//!   slice of an unordered query, come in the same order in every store and on every run.
//!   `get`, `count` and `exists` of an unsliced query do not order at all (Django clears the
//!   ordering there), so a `Meta.ordering` that is not carried does not stop them.
//! - **Relations.** A relation step ([`Cond::Via`]) is existential: "some related row meets the
//!   condition"; a row is returned once however many related rows match, so `distinct()` never
//!   changes the result of a `via` filter, and **`count()` across a multi-valued relation is
//!   Django's `distinct().count()`**, not its plain `count()` (which counts a row once per
//!   matching related row). A row with no related row (or a NULL forward key) meets no `via`.
//!   [`Cond::All`] is the condition every row meets: `via(rel, All)` "has a related row",
//!   `Not(via(rel, All))` "has none".
//! - **Geography.** `dwithin`, `distance_lte` and `distance_to` take a point in SRID 4326 and
//!   **metres**; `validate` allows them only on a geography field or a geometry field in SRID 4326
//!   (a projected field is an error). On a `geography` column the distance is on the WGS84
//!   spheroid (PostGIS geography); on a geometry column in SRID 4326 on a sphere of radius
//!   6371008.8 m (PostGIS `ST_DistanceSphere`, what Django's distance lookups use there).
//!   `dwithin` in metres on a geometry column in SRID 4326 is an extension: Django refuses it. The
//!   in-memory store computes on the sphere for both, so on a geography column it can differ from
//!   a SQL store by up to about 0.5 % near a threshold.
//! - **A store that holds part of the rows** (a cache) answers [`crate::StoreError::NotCached`],
//!   naming the model, for a query on a model it does not hold in full, for a relation step or a
//!   cascade into one, and for `get` of a key it does not hold; never a result computed from
//!   incomplete data. `get` of a key it holds gives the row (see [`crate::store`]).
//! - **Writes.** See [`crate::Store`]: each write is a named Django operation.
//! - **Checks.** A store calls [`Query::check`] before it runs a typed query (a non-finite float,
//!   say, is refused there) and [`RawQuery::validate`] on a query read from JSON.
//!
//! # From Django's lookups across a relation (for the translator)
//!
//! Django joins a relation (a LEFT JOIN where a missing row may match) and splits negated lookups
//! across a multi-valued relation into subqueries. As conditions (where Django versions differ,
//! the row names the version: translate for the Django version the project runs):
//!
//! | Django | condition |
//! |---|---|
//! | `filter(rel__f=v)` | `via(rel, f = v)` |
//! | `filter(rel__a=x, rel__b=y)` (one call, multi-valued `rel`) | `via(rel, a = x & b = y)`: one related row meets both |
//! | `filter(rel__a=x).filter(rel__b=y)` (two calls) | `via(rel, a = x) & via(rel, b = y)` |
//! | `filter(rel__f__isnull=True)` | `via(rel, f isnull) \| Not(via(rel, All))` (and, on a nullable forward key, the key column `isnull` — the same rows) |
//! | `filter(rel__isnull=True)` | `Not(via(rel, All))`; on a forward key, the key column `isnull` |
//! | `filter(rel__isnull=False)` | `via(rel, All)` |
//! | `exclude(rel__f=v)` | `Not(via(rel, f = v))` |
//! | `exclude(rel__a=x, rel__b=y)` (multi-valued `rel`) | `Not(via(rel, a = x) & via(rel, b = y))`, **not** `Not(via(rel, a = x & b = y))` |
//! | `filter(f__in=[None, a, ...])` | `f in [a, ...]` (Django drops the None) |
//! | `exclude(f__in=[None, a, ...])`, Django 6.1 | `Not(f in [a, ...] \| f isnull)` (Django: `NOT (f IN (...) OR f IS NULL)`) |
//! | `exclude(f__in=[None, a, ...])`, Django 5.2 and 6.0 | `Not(f in [a, ...])` (Django drops the None: `NOT (f IN (...) AND f IS NOT NULL)`) |
//! | `exclude(f__in=[None])`, Django 6.1 | `Not(f isnull)` |
//! | `exclude(f__in=[None])`, Django 5.2 and 6.0 | every row, `Not(f in [])` (Django writes no condition) |
//!
//! A Django queryset that filters across a multi-valued relation repeats a row per matching related
//! row unless it is `distinct()`; the stores answer as its `distinct()` form. The translator of
//! shared members must therefore refuse such a queryset unless it is `.distinct()` (or only
//! `exists()` / `first()` is asked of it), so that a translated `count()` means the same.
//!
//! # The JSON form
//!
//! It is a wire format and a cache key. Its keys come in a fixed order; a JSON object inside a
//! value (a `JSONField`'s) keeps serde_json's map order, which is sorted unless a crate in the
//! build enables serde_json's `preserve_order`. Every part of [`RawQuery`] is optional on input
//! and left out on output when it is at its default (`Model.objects.all()` is `{}`), so a part a
//! later version adds does not change the text of existing queries; an unknown key or lookup is
//! an error.
//!
//! **Canonical form** ([`RawQuery::canonical`], [`Query::canonical`], and what `validate` gives):
//! an empty query, or one sliced to nothing, is just `{"empty": true}`; an `and`/`or` of one
//! condition is that condition, nested ones are flattened, a double negation is removed; values
//! are written in one text per kind (a datetime at UTC in the model's form, a decimal at the
//! field's scale, a float as a float, an integer as an integer, a UUID and an address as Python
//! writes them, a geometry as `Geometry` writes it). Not normalised: the order of the operands of
//! an `and`/`or`, WKT beyond what `Geometry`'s printer gives, and conditions that are equivalent
//! but written differently.

use std::fmt;
use std::marker::PhantomData;
use std::ops::{BitAnd, BitOr, Not};

use serde::{Deserialize, Serialize};

use crate::geometry::Geometry;
use crate::model::{
    BridgeModel, DefaultOrdering, Expression, ExpressionMeta, Field, FieldKind, FieldMeta, Rel,
    RelationMeta,
};
use crate::types::{Date, DateTime, Decimal, IpNetwork, Json, Time, Uuid};

/// A value in a condition, in the JSON form of a model's field (the table in docs/json-form.md): a decimal is
/// a string at the field's scale, a datetime ISO 8601 with its offset, a geometry
/// `{"srid", "wkt"}`.
pub type Value = serde_json::Value;

/// A lookup of the shared interface: Django's name, `snake_case` in JSON (`"distance_lte"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Op {
    /// `f=v`.
    Exact,
    /// `f__iexact=v`: equal, case-insensitively.
    Iexact,
    /// `f__contains=v`: the text contains `v`.
    Contains,
    /// `f__icontains=v`: the same, case-insensitively.
    Icontains,
    /// `f__startswith=v`.
    Startswith,
    /// `f__istartswith=v`: case-insensitively.
    Istartswith,
    /// `f__endswith=v`.
    Endswith,
    /// `f__iendswith=v`: case-insensitively.
    Iendswith,
    /// `f__gt=v`.
    Gt,
    /// `f__gte=v`.
    Gte,
    /// `f__lt=v`.
    Lt,
    /// `f__lte=v`.
    Lte,
    /// `f__in=[..]`: equal to one of the list.
    In,
    /// `f__isnull=true|false`.
    Isnull,
    /// `f__range=(a, b)`: between, both ends included.
    Range,
    /// Within a distance of a point, in metres: `{"point": <geometry>, "metres": <number>}`.
    Dwithin,
    /// The same, as Django's `distance_lte`.
    DistanceLte,
}

impl Op {
    /// Every lookup, in the order of the enum.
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
                K::Int { .. }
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
///
/// A condition on a secret field ([`FieldMeta::secret`], a token's hash) is [`Cond::Secret`]: the
/// field's handle builds it so. `Debug` prints `<secret>` for its value at every level, it has no
/// JSON form (serialising it fails), and no query read from JSON names a secret field
/// ([`RawQuery::validate`] refuses it): it is run by a store in this process and never leaves it.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Cond {
    /// `<field>__<op>=<value>` on one of the model's own fields (its `attname`).
    Lookup {
        /// The field's `attname`.
        field: String,
        /// The lookup.
        op: Op,
        /// The value, in the field's JSON form.
        value: Value,
    },
    /// The same on an `@expression` member of the model.
    Member {
        /// The member's name.
        name: String,
        /// The lookup.
        op: Op,
        /// The value, in the member's JSON form.
        value: Value,
    },
    /// Some row reached through the relation satisfies `cond` (a condition on the related model's
    /// own fields): one relation step. Two `Via`s in an `And` may be met by different related
    /// rows, as Django's `filter(a).filter(b)` across a multi-valued relation; for one related
    /// row to meet several conditions, put them in one `Via`. `Not(Via)` is "no related row",
    /// Django's `exclude` across a relation.
    Via {
        /// The relation's name on the model.
        relation: String,
        /// The condition on the related model's own fields.
        cond: Box<Cond>,
    },
    /// Every row: `via(rel, All)` is "has a related row", `Not(via(rel, All))` "has none"
    /// (`Rel::exists`, `Rel::is_empty`). In JSON the string `"all"`.
    All,
    /// Every condition holds.
    And(Vec<Cond>),
    /// At least one condition holds.
    Or(Vec<Cond>),
    /// The condition does not hold (two-valued on fields, as Django's `exclude`).
    Not(Box<Cond>),
    /// A [`Cond::Lookup`] on a secret field: run as the lookup it holds, printed without its
    /// value, never serialised nor deserialised.
    #[serde(serialize_with = "no_json_form", skip_deserializing)]
    Secret(Box<Cond>),
}

/// The field a condition on a secret field names (for an error that must not hold its value).
pub(crate) fn secret_field_of(cond: &Cond) -> &str {
    secret_field(cond)
}

fn secret_field(cond: &Cond) -> &str {
    match cond {
        Cond::Lookup { field, .. } => field,
        Cond::Secret(inner) => secret_field(inner),
        _ => "?",
    }
}

#[allow(clippy::borrowed_box)] // serde's `serialize_with` passes the variant's field as it is
fn no_json_form<S: serde::Serializer>(inner: &Box<Cond>, _: S) -> Result<S::Ok, S::Error> {
    Err(serde::ser::Error::custom(format!(
        "the condition on the secret field {} has no JSON form: a query on a secret field does not leave the process",
        secret_field(inner)
    )))
}

impl fmt::Debug for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cond::Lookup { field, op, value } => f
                .debug_struct("Lookup")
                .field("field", field)
                .field("op", op)
                .field("value", value)
                .finish(),
            Cond::Member { name, op, value } => f
                .debug_struct("Member")
                .field("name", name)
                .field("op", op)
                .field("value", value)
                .finish(),
            Cond::Via { relation, cond } => f
                .debug_struct("Via")
                .field("relation", relation)
                .field("cond", cond)
                .finish(),
            Cond::All => f.write_str("All"),
            Cond::And(parts) => f.debug_tuple("And").field(parts).finish(),
            Cond::Or(parts) => f.debug_tuple("Or").field(parts).finish(),
            Cond::Not(inner) => f.debug_tuple("Not").field(inner).finish(),
            Cond::Secret(inner) => match inner.as_ref() {
                Cond::Lookup { field, op, .. } => f
                    .debug_struct("Lookup")
                    .field("field", field)
                    .field("op", op)
                    .field("value", &crate::secret::SecretDebug)
                    .finish(),
                _ => f.write_str("<secret>"),
            },
        }
    }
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
#[non_exhaustive]
pub enum Order {
    /// A field of the model (`"title"` / `"-title"` in Django).
    Field {
        /// The field's `attname`.
        name: String,
        /// Descending.
        desc: bool,
    },
    /// An `@expression` member of the model.
    Member {
        /// The member's name.
        name: String,
        /// Descending.
        desc: bool,
    },
    /// The distance of a geometry field to a point.
    Distance {
        /// The geometry field.
        field: String,
        /// The point the distance is measured to (SRID 4326).
        point: Geometry,
        /// Farthest first.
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

pub(crate) const FILTER_SLICED: &str = "Cannot filter a query once a slice has been taken.";
pub(crate) const REORDER_SLICED: &str = "Cannot reorder a query once a slice has been taken.";
pub(crate) const REVERSE_SLICED: &str = "Cannot reverse a query once a slice has been taken.";
pub(crate) const DISTINCT_SLICED: &str =
    "Cannot create distinct fields once a slice has been taken.";

/// Why a query cannot be built or does not fit a model.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum QueryError {
    #[error(
        "{model}.{field} is a secret field: a query on it has no JSON form and is not read from one (it does not leave the process)"
    )]
    /// A query read from data (JSON, a `RawQuery` built by hand) names a secret field, or a query
    /// on a secret field is asked for its JSON or canonical form.
    Secret {
        /// The model's label.
        model: String,
        /// The secret field.
        field: String,
    },
    /// What Django refuses on a sliced queryset, with Django's message.
    #[error("{0}")]
    Sliced(&'static str),
    #[error("{model} has no field {name}")]
    /// The model has no field of that name.
    UnknownField {
        /// The model's label.
        model: String,
        /// The name asked for.
        name: String,
    },
    #[error("{model} has no relation {name}")]
    /// The model has no relation of that name.
    UnknownRelation {
        /// The model's label.
        model: String,
        /// The name asked for.
        name: String,
    },
    #[error("{model} has no expression member {name}")]
    /// The model has no `@expression` member of that name.
    UnknownMember {
        /// The model's label.
        model: String,
        /// The name asked for.
        name: String,
    },
    #[error("{model}.{name}: the lookup {op} does not apply to a field of kind {kind}")]
    /// The lookup does not apply to the field's kind (`icontains` on an integer).
    OpNotForKind {
        /// The model's label.
        model: String,
        /// The field or member.
        name: String,
        /// The lookup.
        op: Op,
        /// The field's kind.
        kind: FieldKind,
    },
    #[error("{model}.{name}__{op}: {value} is not {expected}")]
    /// The value is not of the field's kind, or out of its range.
    BadValue {
        /// The model's label.
        model: String,
        /// The field or member.
        name: String,
        /// The lookup.
        op: Op,
        /// The value given, as text.
        value: String,
        /// What the field takes.
        expected: String,
    },
    /// Django turns `field=None` into `field__isnull=True`; here it is written that way.
    #[error("{model}.{name}__{op}: None is not a value to compare with; use isnull")]
    /// A `null` where a value is needed.
    NullValue {
        /// The model's label.
        model: String,
        /// The field or member.
        name: String,
        /// The lookup.
        op: Op,
    },
    /// A distance in metres on a field whose SRID is a projection.
    #[error(
        "{model}.{name}: the field is projected (SRID {srid}); a distance in metres is defined only on a \
         geography field or a geometry field in SRID 4326"
    )]
    Projected {
        /// The model's label.
        model: String,
        /// The field or member.
        name: String,
        /// The field's SRID.
        srid: i32,
    },
    #[error("{model}.{relation}: a condition across a relation cannot cross another one ({inner})")]
    /// A condition across a relation that crosses another one.
    NestedVia {
        /// The model's label.
        model: String,
        /// The relation.
        relation: String,
        /// The relation it crosses inside.
        inner: String,
    },
    #[error(
        "{model}.{relation}: the related model's expression members cannot be used across a relation"
    )]
    /// An `@expression` member of the related model in a condition across a relation.
    MemberAcrossRelation {
        /// The model's label.
        model: String,
        /// The relation crossed.
        relation: String,
    },
    #[error("an empty {0} condition")]
    /// An `and` or `or` with no condition in it.
    EmptyGroup(&'static str),
    /// The query relies on `Meta.ordering`, which the generator could not carry.
    #[error(
        "{model}: the query is ordered by Meta.ordering, which is not carried to Rust ({reason}); order it explicitly"
    )]
    /// `Meta.ordering` is needed but not carried.
    OrderingNotCarried {
        /// The model's label.
        model: String,
        /// Why `Meta.ordering` is not carried.
        reason: String,
    },
    /// Beyond a limit of the contract ([`MAX_NODES`], [`MAX_DEPTH`], [`MAX_IN`], [`MAX_ORDER`],
    /// [`MAX_SLICE`]): every store refuses the same queries.
    #[error("the query is too large: {0}")]
    TooLarge(String),
    /// A value read from data (a row, a key, a `New` or `Changes` of a remote request) that does not
    /// read as the model's: what is wrong, naming the field or the kind of value found, never the
    /// value (`missing field \`title\``, `invalid type: string, expected i64`).
    #[error("{model}: {what}")]
    BadJson {
        /// The model's label.
        model: String,
        /// What does not read, without the value.
        what: String,
    },
    /// Ordering by a field whose order the stores do not share (an address, JSON, a geometry,
    /// bytes, a project type).
    #[error("{model}.{name}: a field of kind {kind} cannot be an ordering key")]
    NotOrderable {
        /// The model's label.
        model: String,
        /// The field or member.
        name: String,
        /// The field's kind.
        kind: FieldKind,
    },
}

/// The most condition nodes a query may have (every lookup, `via`, `and`, `or`, `not` and `all`
/// counts one; an `in` list is one node).
pub const MAX_NODES: usize = 1_000;
/// The deepest nesting of conditions (`not`, `and`, `or` and `via` each add a level).
pub const MAX_DEPTH: usize = 32;
/// The most values in one `in` list.
pub const MAX_IN: usize = 100_000;
/// The most ordering keys.
pub const MAX_ORDER: usize = 1_000;
/// The largest offset and limit: PostgreSQL's `bigint`.
pub const MAX_SLICE: u64 = i64::MAX as u64;

/// The size limits, checked without recursion, so a query of any shape is refused before
/// anything walks it.
pub(crate) fn check_size(raw: &RawQuery) -> Result<(), QueryError> {
    if raw.offset > MAX_SLICE || raw.limit.is_some_and(|l| l > MAX_SLICE) {
        return Err(QueryError::TooLarge(format!(
            "an offset or a limit above {MAX_SLICE}"
        )));
    }
    if raw.order.len() > MAX_ORDER {
        return Err(QueryError::TooLarge(format!(
            "more than {MAX_ORDER} ordering keys"
        )));
    }
    let Some(cond) = &raw.filter else {
        return Ok(());
    };
    let mut stack = vec![(cond, 1usize)];
    let mut nodes = 0;
    while let Some((cond, depth)) = stack.pop() {
        nodes += 1;
        if nodes > MAX_NODES {
            return Err(QueryError::TooLarge(format!(
                "more than {MAX_NODES} condition nodes"
            )));
        }
        if depth > MAX_DEPTH {
            return Err(QueryError::TooLarge(format!(
                "conditions nested deeper than {MAX_DEPTH}"
            )));
        }
        match cond {
            Cond::And(parts) | Cond::Or(parts) => {
                stack.extend(parts.iter().map(|p| (p, depth + 1)))
            }
            Cond::Not(inner) | Cond::Secret(inner) => stack.push((inner, depth + 1)),
            Cond::Via { cond, .. } => stack.push((cond, depth + 1)),
            Cond::Lookup {
                op: Op::In, value, ..
            }
            | Cond::Member {
                op: Op::In, value, ..
            } if value.as_array().is_some_and(|v| v.len() > MAX_IN) => {
                return Err(QueryError::TooLarge(format!(
                    "an in list of more than {MAX_IN} values"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

fn yes() -> bool {
    true
}

fn is_yes(value: &bool) -> bool {
    *value
}

/// The data of a query, without its model: the JSON form. Built through [`Query`], or read from
/// JSON and checked against a model with [`RawQuery::validate`].
///
/// `order` and `reversed` are Django's `order_by` and `not standard_ordering`: `reverse()` flips
/// whatever ordering applies, now or set later, and leaves an unordered query unordered (as
/// Django does: `reverse()` with no ordering has no effect on the rows' order). `default_ordering`
/// false is `order_by()` with no keys: not even the model's `Meta.ordering`. `offset` and `limit`
/// are Django's low mark and `high - low`. Every part is optional in JSON and left out when it is
/// at its default (see the module documentation).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct RawQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The condition; None is every row.
    pub filter: Option<Cond>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /// The ordering keys; empty is the default ordering (or none, see `default_ordering`).
    pub order: Vec<Order>,
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    /// Whether `Meta.ordering` applies when `order` is empty (false after `order_by()`).
    pub default_ordering: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    /// Whether `reverse()` was applied an odd number of times.
    pub reversed: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    /// The slice's start.
    pub offset: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// The slice's length; None is no end.
    pub limit: Option<u64>,
    #[serde(default, skip_serializing_if = "is_default")]
    /// `distinct()`.
    pub distinct: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    /// `none()`: no row at all.
    pub empty: bool,
    #[serde(skip)]
    /// `select_for_update()`: the rows read are locked until the end of the transaction they are
    /// read in (`SeaOrmStore`: `FOR UPDATE`; `MemoryStore` runs one unit at a time and needs no
    /// lock). Never in the JSON form: a store's own query, in a unit of its own.
    pub for_update: bool,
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
            for_update: false,
        }
    }
}

/// The canonical form of a condition: groups of one are their member, nested groups of the same
/// kind are flattened, a double negation is removed.
fn canonical_cond(cond: Cond) -> Cond {
    let group = |parts: Vec<Cond>, and: bool| {
        let mut flat = Vec::with_capacity(parts.len());
        for part in parts.into_iter().map(canonical_cond) {
            match (part, and) {
                (Cond::And(inner), true) | (Cond::Or(inner), false) => flat.extend(inner),
                (other, _) => flat.push(other),
            }
        }
        // an empty group stays, for `validate` to refuse
        if and && !flat.is_empty() {
            flat.retain(|c| *c != Cond::All);
            if flat.is_empty() {
                return Cond::All;
            }
        } else if !and && flat.contains(&Cond::All) {
            return Cond::All;
        }
        if flat.len() == 1 {
            flat.pop().expect("one part")
        } else if and {
            Cond::And(flat)
        } else {
            Cond::Or(flat)
        }
    };
    match cond {
        Cond::And(parts) => group(parts, true),
        Cond::Or(parts) => group(parts, false),
        Cond::Not(inner) => match canonical_cond(*inner) {
            Cond::Not(twice) => *twice,
            other => Cond::Not(Box::new(other)),
        },
        Cond::Via { relation, cond } => Cond::Via {
            relation,
            cond: Box::new(canonical_cond(*cond)),
        },
        Cond::Secret(inner) => Cond::Secret(Box::new(canonical_cond(*inner))),
        lookup => lookup,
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

    /// Whether the rows' order comes from the model's `Meta.ordering`.
    pub fn uses_default_ordering(&self) -> bool {
        self.order.is_empty() && self.default_ordering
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

    /// The structural canonical form (see the module documentation): an empty query (also one
    /// sliced to nothing) is just `empty`; groups of one, nested groups and double negations are
    /// folded. The values are put in their canonical text by [`RawQuery::validate`], which knows
    /// their kinds.
    pub fn canonical(self) -> RawQuery {
        if self.empty || self.limit == Some(0) {
            return RawQuery {
                empty: true,
                ..RawQuery::default()
            };
        }
        RawQuery {
            filter: self.filter.map(canonical_cond),
            ..self
        }
    }

    /// Checks the query against the model `M`: every field, relation and expression member it
    /// names exists, every lookup applies to its field's kind, and every value has the JSON form
    /// of that kind and fits it (an integer its width, a distance a geographic field). The typed
    /// query on success, in canonical form, values included: a datetime at UTC in the model's
    /// text, a decimal at the field's scale, a float as a float, a UUID and an address as Python
    /// writes them.
    ///
    /// A condition on a secret field is refused ([`QueryError::Secret`]): a query read from data
    /// never names one. A store checks its own typed queries with [`Query::check`], which accepts
    /// the conditions the handles built.
    pub fn validate<M: BridgeModel>(self) -> Result<Query<M>, QueryError> {
        self.validate_with::<M>(false)
    }

    /// `validate`, accepting conditions on secret fields when `secrets` (a store's own check of a
    /// typed query, in this process), each then a [`Cond::Secret`].
    fn validate_with<M: BridgeModel>(self, secrets: bool) -> Result<Query<M>, QueryError> {
        let model = Model {
            label: M::LABEL,
            fields: M::FIELDS,
            relations: Some(M::RELATIONS),
            expressions: M::EXPRESSIONS,
            secrets,
        };
        check_size(&self)?;
        // checked before the canonical form, so a part it would fold away (`or` with `all`) is
        // checked too: a query naming a secret or unknown field is refused wherever it names it
        let mut raw = self;
        if let Some(cond) = raw.filter.take() {
            raw.filter = Some(model.check(cond, None)?);
        }
        let raw = raw.canonical();
        for key in &raw.order {
            model.check_order(key)?;
        }
        Ok(Query {
            raw,
            model: PhantomData,
        })
    }
}

/// The metadata `validate` checks against.
struct Model<'a> {
    label: &'a str,
    fields: &'static [FieldMeta],
    /// The model's relations; `None` for a related model whose relations its relation does not
    /// give ([`RelationMeta::target_relations`]).
    relations: Option<&'static [RelationMeta]>,
    expressions: &'static [ExpressionMeta],
    /// Whether the query is a store's own, in this process: conditions on secret fields are
    /// accepted, and a relation step inside a step (a server's composed narrowing).
    secrets: bool,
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

    /// The condition checked, with its values in canonical form. `across`: the relation this
    /// condition is inside of, if any.
    fn check(&self, cond: Cond, across: Option<&str>) -> Result<Cond, QueryError> {
        Ok(match cond {
            Cond::Lookup { field, op, value } => {
                let meta = self.field(&field)?;
                if meta.secret {
                    if !self.secrets {
                        return Err(QueryError::Secret {
                            model: self.label.to_owned(),
                            field,
                        });
                    }
                    // an error names the field and the lookup, never the value
                    let value = check_lookup(self.label, &field, meta.kind, op, value).map_err(
                        |e| match e {
                            QueryError::BadValue {
                                model,
                                name,
                                op,
                                expected,
                                ..
                            } => QueryError::BadValue {
                                model,
                                name,
                                op,
                                value: "<secret>".to_owned(),
                                expected,
                            },
                            other => other,
                        },
                    )?;
                    return Ok(Cond::Secret(Box::new(Cond::Lookup { field, op, value })));
                }
                let value = check_lookup(self.label, &field, meta.kind, op, value)?;
                Cond::Lookup { field, op, value }
            }
            Cond::Secret(inner) => {
                if !self.secrets {
                    return Err(QueryError::Secret {
                        model: self.label.to_owned(),
                        field: secret_field(&inner).to_owned(),
                    });
                }
                match self.check(*inner, across)? {
                    checked @ Cond::Secret(_) => checked,
                    other => Cond::Secret(Box::new(other)),
                }
            }
            Cond::Member { name, op, value } => {
                if let Some(relation) = across {
                    return Err(QueryError::MemberAcrossRelation {
                        model: self.label.to_owned(),
                        relation: relation.to_owned(),
                    });
                }
                let meta = self.member(&name)?;
                if meta.secret && !self.secrets {
                    return Err(QueryError::Secret {
                        model: self.label.to_owned(),
                        field: name,
                    });
                }
                let value = check_lookup(self.label, &name, meta.kind, op, value)?;
                Cond::Member { name, op, value }
            }
            Cond::Via { relation, cond } => {
                // a query read from data crosses one relation; a store's own (a server's
                // narrowing composed into a step) may cross more, where the relations are known
                let known = self.relations.is_some();
                if let (Some(outer), false) = (across, self.secrets && known) {
                    return Err(QueryError::NestedVia {
                        model: self.label.to_owned(),
                        relation: outer.to_owned(),
                        inner: relation,
                    });
                }
                let meta = self
                    .relations
                    .unwrap_or_default()
                    .iter()
                    .find(|r| r.name == relation)
                    .ok_or_else(|| QueryError::UnknownRelation {
                        model: self.label.to_owned(),
                        name: relation.clone(),
                    })?;
                let target = Model {
                    label: meta.target,
                    fields: meta.target_fields,
                    relations: meta.target_relations.map(crate::TargetRelations::get),
                    expressions: &[],
                    secrets: self.secrets,
                };
                let cond = target.check(*cond, Some(&relation)).map_err(|e| match e {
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
                })?;
                Cond::Via {
                    relation,
                    cond: Box::new(cond),
                }
            }
            Cond::All => Cond::All,
            Cond::And(parts) if parts.is_empty() => return Err(QueryError::EmptyGroup("and")),
            Cond::Or(parts) if parts.is_empty() => return Err(QueryError::EmptyGroup("or")),
            Cond::And(parts) => Cond::And(self.check_all(parts, across)?),
            Cond::Or(parts) => Cond::Or(self.check_all(parts, across)?),
            Cond::Not(inner) => Cond::Not(Box::new(self.check(*inner, across)?)),
        })
    }

    fn check_all(&self, parts: Vec<Cond>, across: Option<&str>) -> Result<Vec<Cond>, QueryError> {
        parts.into_iter().map(|c| self.check(c, across)).collect()
    }

    fn check_order(&self, key: &Order) -> Result<(), QueryError> {
        // an order by a secret field tells the order of its values: no query read from data asks it
        let field = match key {
            Order::Field { name, .. } => Some(name),
            Order::Distance { field, .. } => Some(field),
            Order::Member { .. } => None,
        };
        if let Some(name) = field
            && self.field(name)?.secret
            && !self.secrets
        {
            return Err(QueryError::Secret {
                model: self.label.to_owned(),
                field: name.clone(),
            });
        }
        match key {
            Order::Field { name, .. } => {
                let meta = self.field(name)?;
                use FieldKind as K;
                if matches!(
                    meta.kind,
                    K::Ip | K::Json | K::Geometry { .. } | K::Bytes | K::Other
                ) {
                    return Err(QueryError::NotOrderable {
                        model: self.label.to_owned(),
                        name: name.clone(),
                        kind: meta.kind,
                    });
                }
                Ok(())
            }
            Order::Member { name, .. } => {
                if self.member(name)?.secret && !self.secrets {
                    return Err(QueryError::Secret {
                        model: self.label.to_owned(),
                        field: name.clone(),
                    });
                }
                Ok(())
            }
            Order::Distance { field, point, .. } => {
                let meta = self.field(field)?;
                geographic(self.label, field, meta.kind, Op::DistanceLte)?;
                if !is_wgs84_point(point) {
                    return Err(QueryError::BadValue {
                        model: self.label.to_owned(),
                        name: field.clone(),
                        op: Op::DistanceLte,
                        value: point.to_wkt(),
                        expected: "a point in SRID 4326".to_owned(),
                    });
                }
                Ok(())
            }
        }
    }
}

/// Whether metres are defined on a field of this kind: a geography, or a geometry in SRID 4326.
fn geographic(model: &str, name: &str, kind: FieldKind, op: Op) -> Result<(), QueryError> {
    match kind {
        FieldKind::Geometry { geography, srid } if geography || srid == 4326 => Ok(()),
        FieldKind::Geometry { srid, .. } => Err(QueryError::Projected {
            model: model.to_owned(),
            name: name.to_owned(),
            srid,
        }),
        kind => Err(QueryError::OpNotForKind {
            model: model.to_owned(),
            name: name.to_owned(),
            op,
            kind,
        }),
    }
}

fn is_wgs84_point(point: &Geometry) -> bool {
    point.srid() == 4326
        && point.x().is_some_and(f64::is_finite)
        && point.y().is_some_and(f64::is_finite)
}

/// The value of a lookup checked against the field's kind, in canonical form.
fn check_lookup(
    model: &str,
    name: &str,
    kind: FieldKind,
    op: Op,
    value: Value,
) -> Result<Value, QueryError> {
    if !op.applies_to(kind) {
        return Err(QueryError::OpNotForKind {
            model: model.to_owned(),
            name: name.to_owned(),
            op,
            kind,
        });
    }
    let bad = |value: &Value, expected: &str| QueryError::BadValue {
        model: model.to_owned(),
        name: name.to_owned(),
        op,
        value: value.to_string(),
        expected: expected.to_owned(),
    };
    let one = |v: &Value| -> Result<Value, QueryError> {
        if v.is_null() {
            if kind == FieldKind::Float {
                return Err(bad(v, "a finite number"));
            }
            return Err(QueryError::NullValue {
                model: model.to_owned(),
                name: name.to_owned(),
                op,
            });
        }
        canonical_value(kind, v).ok_or_else(|| bad(v, &format!("a value of kind {kind}")))
    };
    match op {
        Op::Isnull => match value {
            Value::Bool(_) => Ok(value),
            other => Err(bad(&other, "true or false")),
        },
        // a None in an `in` list is refused: Django drops it from a filter, and under negation
        // drops it or matches NULL by its version (see the module documentation), so the
        // condition says which it means
        Op::In => match &value {
            Value::Array(items) => items
                .iter()
                .map(one)
                .collect::<Result<_, _>>()
                .map(Value::Array),
            other => Err(bad(other, "a list")),
        },
        Op::Range => match &value {
            Value::Array(pair) if pair.len() == 2 => pair
                .iter()
                .map(one)
                .collect::<Result<_, _>>()
                .map(Value::Array),
            other => Err(bad(other, "a list of two values")),
        },
        Op::Dwithin | Op::DistanceLte => {
            geographic(model, name, kind, op)?;
            let within = value.as_object().filter(|o| o.len() == 2).and_then(|o| {
                let point = serde_json::from_value::<Geometry>(o.get("point")?.clone()).ok()?;
                let metres = o.get("metres")?.as_f64()?;
                (is_wgs84_point(&point) && metres.is_finite() && metres >= 0.0)
                    .then(|| within_value(&point, metres))
            });
            within.ok_or_else(|| {
                bad(
                    &value,
                    "{\"point\": <a point in SRID 4326>, \"metres\": <a finite distance of 0 or more>}",
                )
            })
        }
        _ => one(&value),
    }
}

fn within_value(point: &Geometry, metres: f64) -> Value {
    let mut value = serde_json::Map::new();
    value.insert("metres".to_owned(), json(&metres));
    value.insert("point".to_owned(), json(point));
    Value::Object(value)
}

fn int_range(bits: u8) -> (i64, i64) {
    match bits {
        16 => (i16::MIN.into(), i16::MAX.into()),
        32 => (i32::MIN.into(), i32::MAX.into()),
        _ => (i64::MIN, i64::MAX),
    }
}

/// A JSON value of this kind in its canonical text; None when it is not of the kind.
fn canonical_value(kind: FieldKind, value: &Value) -> Option<Value> {
    use FieldKind as K;
    let text = value.as_str();
    Some(match kind {
        K::Int { bits } => {
            let n = value.as_i64()?;
            let (low, high) = int_range(bits);
            if n < low || n > high {
                return None;
            }
            Value::from(n)
        }
        K::Float => Value::from(value.as_f64().filter(|f| f.is_finite())?),
        K::Bool => Value::Bool(value.as_bool()?),
        // PostgreSQL cannot store a NUL character in text
        K::Text | K::File => Value::String(text.filter(|t| !t.contains('\0'))?.to_owned()),
        // never rounded: a value with more places than the field's scale keeps them (Django
        // compares the value as given)
        K::Decimal { scale } => {
            let number = text?.parse::<Decimal>().ok()?;
            Value::String(crate::serde_decimal::decimal_text(
                &number,
                scale.max(number.normalize().scale()),
            ))
        }
        K::DateTime => {
            let DateTimeText(moment) = serde_json::from_value(value.clone()).ok()?;
            let utc = moment.with_timezone(&chrono::FixedOffset::east_opt(0).expect("UTC"));
            Value::String(crate::serde_temporal::datetime_text(&utc))
        }
        K::Date => json(&serde_json::from_value::<Date>(value.clone()).ok()?),
        K::Time => {
            let TimeText(time) = serde_json::from_value(value.clone()).ok()?;
            time.to_value(kind)
        }
        K::Uuid => Value::String(text?.parse::<Uuid>().ok()?.to_string()),
        K::Json | K::Other if has_nul(value) => return None,
        K::Json | K::Other => value.clone(),
        K::Bytes => {
            let bytes = value.as_array()?;
            if !bytes.iter().all(|b| b.as_u64().is_some_and(|b| b <= 255)) {
                return None;
            }
            value.clone()
        }
        K::Geometry { .. } => json(&serde_json::from_value::<Geometry>(value.clone()).ok()?),
        K::Ip => Value::String(text?.parse::<std::net::IpAddr>().ok()?.to_string()),
    })
}

/// Whether `value` is a value of a field of `kind` in the JSON form of the models (a row's value,
/// not a lookup's: an address may carry a prefix).
pub(crate) fn value_fits(kind: FieldKind, value: &Value) -> bool {
    canonical_value(kind, value).is_some()
        || (kind == FieldKind::Ip
            && value
                .as_str()
                .is_some_and(|t| t.parse::<IpNetwork>().is_ok()))
}

/// Whether a JSON value holds a NUL character in a string (or a key), which PostgreSQL refuses.
fn has_nul(value: &Value) -> bool {
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        match v {
            Value::String(t) if t.contains('\0') => return true,
            Value::Array(items) => stack.extend(items),
            Value::Object(map) => {
                if map.keys().any(|k| k.contains('\0')) {
                    return true;
                }
                stack.extend(map.values());
            }
            _ => {}
        }
    }
    false
}

/// A datetime, date or time value read as the model's fields read them.
pub(crate) fn datetime_of(value: &Value) -> Option<DateTime> {
    serde_json::from_value::<DateTimeText>(value.clone())
        .ok()
        .map(|d| d.0)
}

pub(crate) fn time_of(value: &Value) -> Option<Time> {
    serde_json::from_value::<TimeText>(value.clone())
        .ok()
        .map(|t| t.0)
}

pub(crate) fn date_of(value: &Value) -> Option<Date> {
    serde_json::from_value::<Date>(value.clone()).ok()
}

// Reading a datetime or a time as the model's fields read them.
#[derive(Deserialize)]
#[serde(transparent)]
struct DateTimeText(#[serde(with = "crate::serde_temporal::serde_datetime")] DateTime);

#[derive(Deserialize)]
#[serde(transparent)]
struct TimeText(#[serde(with = "crate::serde_temporal::serde_time")] Time);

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

    /// The query as data, without the model type.
    pub fn raw(&self) -> &RawQuery {
        &self.raw
    }

    /// The query as data, without the model type, by value.
    pub fn into_raw(self) -> RawQuery {
        self.raw
    }

    /// A typed query of raw data that is known to fit `M` (the crate's own steps on a typed query).
    pub(crate) fn from_raw(raw: RawQuery) -> Query<M> {
        Query::with(raw)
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

    /// `select_for_update()`: the rows a `list` reads are locked until the end of the transaction
    /// (`SeaOrmStore`: `FOR UPDATE`), as Django's; useful inside [`crate::Store::atomic`]. A count
    /// locks nothing.
    pub fn select_for_update(mut self) -> Query<M> {
        self.raw.for_update = true;
        self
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

impl<M: BridgeModel> Query<M> {
    /// Checks the query against `M` as [`RawQuery::validate`] does. A typed query is built from
    /// handles and fits `M`, but a value can still be out of reach (a non-finite float, a point in
    /// another SRID, a distance on a projected field): every store calls this before it runs a
    /// query.
    pub fn check(&self) -> Result<(), QueryError> {
        self.raw.clone().validate_with::<M>(true).map(|_| ())
    }

    /// The canonical form (see the module documentation), values included: what a cache key is
    /// made from. A query on a secret field has none ([`QueryError::Secret`]): it is no cache key.
    pub fn canonical(self) -> Result<Query<M>, QueryError> {
        self.raw.validate::<M>()
    }

    /// The canonical form a store in this process runs, conditions on secret fields included
    /// (as [`Query::check`] accepts them): never a JSON form nor a cache key.
    #[cfg(feature = "seaorm")]
    pub(crate) fn local_canonical(self) -> Result<Query<M>, QueryError> {
        self.raw.validate_with::<M>(true)
    }

    /// The model's `Meta.ordering` as ordering keys; an error when the generator could not carry it.
    pub fn default_order() -> Result<Vec<Order>, QueryError> {
        match M::ORDERING {
            DefaultOrdering::NotCarried(reason) => Err(QueryError::OrderingNotCarried {
                model: M::LABEL.to_owned(),
                reason: reason.to_owned(),
            }),
            DefaultOrdering::Keys(keys) => Ok(keys
                .iter()
                .map(|k| Order::Field {
                    name: k.field.to_owned(),
                    desc: k.desc,
                })
                .collect()),
        }
    }

    /// The keys the rows come in, `Meta.ordering` included ([`RawQuery::effective_order`]); an
    /// error only when the query relies on a `Meta.ordering` that is not carried.
    pub fn effective_order(&self) -> Result<Vec<Order>, QueryError> {
        let default = if self.raw.uses_default_ordering() {
            Self::default_order()?
        } else {
            Vec::new()
        };
        Ok(self.raw.effective_order(&default))
    }

    /// Django's `QuerySet.ordered`.
    pub fn is_ordered(&self) -> bool {
        match M::ORDERING {
            DefaultOrdering::Keys(keys) => {
                let default: Vec<Order> = keys
                    .iter()
                    .map(|k| Order::Field {
                        name: k.field.to_owned(),
                        desc: k.desc,
                    })
                    .collect();
                self.raw.is_ordered(&default)
            }
            DefaultOrdering::NotCarried(_) => self.raw.is_ordered(&[Order::Field {
                name: M::PK.to_owned(),
                desc: false,
            }]),
        }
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
    /// The kind of the joined condition: `Joined` when either side crosses a relation.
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

impl<M> Q<M, Local> {
    /// Every row: the condition that holds for all (`Cond::All`), e.g. a policy's narrowing that
    /// lets a caller read every row.
    pub fn all() -> Q<M> {
        Q::new(Cond::All)
    }
}

impl<M, D> Q<M, D> {
    fn new(cond: Cond) -> Q<M, D> {
        Q {
            cond,
            marker: PhantomData,
        }
    }

    /// The condition.
    pub fn cond(&self) -> &Cond {
        &self.cond
    }

    /// The condition, by value.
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

    /// The ordering key.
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
    /// Nearest first.
    pub fn asc(self) -> OrderBy<M> {
        OrderBy::new(Order::Distance {
            field: self.field.to_owned(),
            point: self.point,
            desc: false,
        })
    }

    /// Farthest first.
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
    /// The type the lookups of the field take.
    type Value: LookupValue;
}

/// A value a lookup compares with, written in the JSON form of the field's kind, as the model's
/// serde writes it.
pub trait LookupValue {
    /// The value in the JSON form of `kind`.
    fn to_value(&self, kind: FieldKind) -> Value;
}

/// Values the text lookups (`contains`, `iexact`...) apply to.
pub trait TextValue: LookupValue {}
/// Values with an order (`gt`, `lte`, `range`...).
pub trait OrderedValue: LookupValue {}
/// Values compared by equality (`exact`, `is_in`).
pub trait ExactValue: LookupValue {
    /// Whether this is a JSON `null`, which `exact` asks with `isnull`.
    fn is_null_value(&self) -> bool {
        false
    }
}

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
    Json: [];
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

impl ExactValue for Json {
    fn is_null_value(&self) -> bool {
        self.is_null()
    }
}

impl LookupValue for Decimal {
    /// At the field's scale, as the model writes it.
    fn to_value(&self, kind: FieldKind) -> Value {
        match kind {
            FieldKind::Decimal { scale } => Value::String(crate::serde_decimal::decimal_text(
                self,
                scale.max(self.normalize().scale()),
            )),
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

/// A value a builder takes for a field whose lookup value is `V`: `V` itself, and `&str` for text.
/// Nothing else converts, so `STOCK.exact(true)` does not compile, and an integer literal takes the
/// field's own width.
pub trait IntoValue<V> {
    /// The value the builder writes.
    fn into_value(self) -> V;
}

impl<V: LookupValue> IntoValue<V> for V {
    fn into_value(self) -> V {
        self
    }
}

impl IntoValue<String> for &str {
    fn into_value(self) -> String {
        self.to_owned()
    }
}

/// What the builders need of a handle: the kind of its values, and how a lookup and an ordering
/// key name it.
trait Handle {
    fn kind(&self) -> FieldKind;
    fn cond(&self, op: Op, value: Value) -> Cond;
    fn key(&self, desc: bool) -> Order;
}

impl<M: BridgeModel, T> Handle for Field<M, T> {
    fn kind(&self) -> FieldKind {
        self.meta().kind
    }

    fn cond(&self, op: Op, value: Value) -> Cond {
        let lookup = Cond::Lookup {
            field: self.name.to_owned(),
            op,
            value,
        };
        if self.meta().secret {
            Cond::Secret(Box::new(lookup))
        } else {
            lookup
        }
    }

    fn key(&self, desc: bool) -> Order {
        Order::Field {
            name: self.name.to_owned(),
            desc,
        }
    }
}

impl<M: BridgeModel, T> Handle for Expression<M, T> {
    fn kind(&self) -> FieldKind {
        self.meta().kind
    }

    fn cond(&self, op: Op, value: Value) -> Cond {
        Cond::Member {
            name: self.name.to_owned(),
            op,
            value,
        }
    }

    fn key(&self, desc: bool) -> Order {
        Order::Member {
            name: self.name.to_owned(),
            desc,
        }
    }
}

macro_rules! lookups {
    ($handle:ident, $what:literal) => {
        impl<M: BridgeModel, T: FieldType> $handle<M, T> {
            fn value(&self, value: impl IntoValue<T::Value>) -> Value {
                value.into_value().to_value(self.kind())
            }

            fn lookup(&self, op: Op, value: Value) -> Q<M> {
                Q::new(self.cond(op, value))
            }

            #[doc = concat!("`", $what, "=value`. None is asked with `isnull(true)` (a JSON `null` too).")]
            pub fn exact(&self, value: impl IntoValue<T::Value>) -> Q<M>
            where
                T::Value: ExactValue,
            {
                let value = value.into_value();
                if value.is_null_value() {
                    return self.isnull(true);
                }
                self.lookup(Op::Exact, value.to_value(self.kind()))
            }

            #[doc = concat!("`", $what, "__in=[...]`; a JSON `null` among a JSON field's values is asked with `isnull`.")]
            pub fn is_in<V: IntoValue<T::Value>>(&self, values: impl IntoIterator<Item = V>) -> Q<M>
            where
                T::Value: ExactValue,
            {
                let (nulls, values): (Vec<T::Value>, Vec<T::Value>) =
                    values.into_iter().map(IntoValue::into_value).partition(ExactValue::is_null_value);
                let kind = self.kind();
                let found = self.lookup(Op::In, Value::Array(values.iter().map(|v| v.to_value(kind)).collect()));
                if nulls.is_empty() {
                    found
                } else if values.is_empty() {
                    self.isnull(true)
                } else {
                    found | self.isnull(true)
                }
            }

            #[doc = concat!("`", $what, "__isnull=...`.")]
            pub fn isnull(&self, yes: bool) -> Q<M> {
                self.lookup(Op::Isnull, Value::Bool(yes))
            }

            #[doc = concat!("`", $what, "__range=(low, high)`, both ends included.")]
            pub fn range(&self, low: impl IntoValue<T::Value>, high: impl IntoValue<T::Value>) -> Q<M>
            where
                T::Value: OrderedValue,
            {
                self.lookup(Op::Range, Value::Array(vec![self.value(low), self.value(high)]))
            }

            /// Ascending.
            pub fn asc(&self) -> OrderBy<M> {
                OrderBy::new(self.key(false))
            }

            /// Descending.
            pub fn desc(&self) -> OrderBy<M> {
                OrderBy::new(self.key(true))
            }
        }

        impl<M: BridgeModel, T: FieldType> $handle<M, T>
        where
            T::Value: TextValue,
        {
            /// `__iexact`: equal, ignoring case (Unicode lower-casing).
            pub fn iexact(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Iexact, self.value(value))
            }

            /// `__contains`, literally (`%` and `_` are no wildcards).
            pub fn contains(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Contains, self.value(value))
            }

            /// `__icontains`.
            pub fn icontains(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Icontains, self.value(value))
            }

            /// `__startswith`.
            pub fn startswith(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Startswith, self.value(value))
            }

            /// `__istartswith`.
            pub fn istartswith(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Istartswith, self.value(value))
            }

            /// `__endswith`.
            pub fn endswith(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Endswith, self.value(value))
            }

            /// `__iendswith`.
            pub fn iendswith(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Iendswith, self.value(value))
            }
        }

        impl<M: BridgeModel, T: FieldType> $handle<M, T>
        where
            T::Value: OrderedValue,
        {
            /// `__gt`.
            pub fn gt(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Gt, self.value(value))
            }

            /// `__gte`.
            pub fn gte(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Gte, self.value(value))
            }

            /// `__lt`.
            pub fn lt(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Lt, self.value(value))
            }

            /// `__lte`.
            pub fn lte(&self, value: impl IntoValue<T::Value>) -> Q<M> {
                self.lookup(Op::Lte, self.value(value))
            }
        }
    };
}

lookups!(Field, "field");
lookups!(Expression, "member");

impl<M: BridgeModel, T: FieldType<Value = Geometry>> Field<M, T> {
    /// `field__dwithin=(point, D(m=metres))`: within `metres` of the point (geodesic, WGS84).
    pub fn dwithin(&self, point: Geometry, metres: f64) -> Q<M> {
        self.lookup(Op::Dwithin, within_value(&point, metres))
    }

    /// `field__distance_lte=(point, D(m=metres))`.
    pub fn distance_lte(&self, point: Geometry, metres: f64) -> Q<M> {
        self.lookup(Op::DistanceLte, within_value(&point, metres))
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

    /// The row has a related row: `via(rel, All)` (Django's `rel__isnull=False`, distinct).
    pub fn exists(&self) -> Q<M, Joined> {
        Q::new(Cond::Via {
            relation: self.name.to_owned(),
            cond: Box::new(Cond::All),
        })
    }

    /// The row has no related row: `Not(via(rel, All))` (Django's `rel__isnull=True`).
    pub fn is_empty(&self) -> Q<M, Joined> {
        Q::new(Cond::Not(Box::new(Cond::Via {
            relation: self.name.to_owned(),
            cond: Box::new(Cond::All),
        })))
    }
}
