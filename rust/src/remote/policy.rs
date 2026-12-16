//! What a caller of the data API may do: a [`Policy`], which allows nothing by default.
//!
//! A policy is built once (a builder, immutable afterwards) from rules per model, each a closure of
//! the connection's context `C` (what the application knows about the caller: its user):
//!
//! ```
//! # use django_orm_bridge::{BridgeModel, Field, FieldKind, FieldMeta, RelationMeta, Q};
//! # #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
//! # struct Todo { id: i64, family_id: i64, created_by: i64, title: String }
//! # impl BridgeModel for Todo {
//! #     type Pk = i64;
//! #     type New = serde_json::Map<String, serde_json::Value>;
//! #     type Changes = serde_json::Map<String, serde_json::Value>;
//! #     const LABEL: &'static str = "todo.Todo";
//! #     const TABLE: &'static str = "todo_todo";
//! #     const PK: &'static str = "id";
//! #     const FIELDS: &'static [FieldMeta] = &[
//! #         FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
//! #         FieldMeta::new("family_id", "family_id", FieldKind::Int { bits: 64 }, false),
//! #         FieldMeta::new("created_by", "created_by", FieldKind::Int { bits: 64 }, false),
//! #         FieldMeta::new("title", "title", FieldKind::Text, false),
//! #     ];
//! #     const RELATIONS: &'static [RelationMeta] = &[];
//! #     fn pk(&self) -> i64 { self.id }
//! # }
//! # const FAMILY_ID: Field<Todo, i64> = Field::new("family_id");
//! # const CREATED_BY: Field<Todo, i64> = Field::new("created_by");
//! use django_orm_bridge::remote::Policy;
//!
//! struct User { id: i64, family: i64 }
//!
//! let policy = Policy::<User>::deny_all()
//!     // a member of a family reads and writes its family's todos, and nothing else
//!     .read::<Todo, _>(|user| Some(FAMILY_ID.exact(user.family)))
//!     .insert::<Todo, _>(|user| Some(FAMILY_ID.exact(user.family)))
//!     .update::<Todo, _>(|user| Some(FAMILY_ID.exact(user.family)))
//!     .delete::<Todo, _>(|user| Some(FAMILY_ID.exact(user.family) & CREATED_BY.exact(user.id)))
//!     // who created a todo is the server's to say
//!     .set_on_insert(CREATED_BY, |user| user.id)
//!     .max_rows(500);
//! ```
//!
//! [`Policy::apply`] turns a request into a [`Planned`] operation: the pure part, with no store.
//!
//! - **Reads** (`get`, `list`, `count`) are narrowed: the read rule's condition is ANDed with the
//!   caller's, never put in its place. A `get` is a read of the key within the narrowing, so a row
//!   outside it answers `None`, as a missing row. Inside every relation step (`via`) into a model
//!   `T`, `T`'s own read narrowing is ANDed too (a condition is an oracle: counting parents by
//!   their children tells about the children); a step into a model the caller may not read is
//!   refused. A narrowing of `T` that itself crosses a relation becomes a step inside the step,
//!   which the store evaluates in the same query (a nested `EXISTS`): no row is fetched to
//!   compose it. A request's own condition crosses one relation per step; the steps of one
//!   request, the policy's included, are bounded ([`super::Limits::relation_steps`]).
//! - **`@expression` members** are computed in the database over rows the caller may not see:
//!   a condition, an ordering or `expression_values` on one is refused unless the policy names
//!   it ([`Policy::expression`]); `expression_values` answers only the rows within the narrowing.
//! - **Writes**: the stored row must satisfy the write rule's condition: after an insert, before
//!   and after an update, before a delete. [`Planned`] carries the conditions; the server checks
//!   them on the stored rows in one atomic unit, rolled back on refusal. A row outside the update
//!   or delete narrowing is answered as a missing one. `update_where` and `delete_where` are
//!   narrowed by the write rule **and the read rule** (and the relation steps by the read rules):
//!   a bulk write acts only on rows the caller may read, so its condition cannot probe the
//!   others; the rows an `update_where` changes are checked after it as one update's.
//! - **Fields** the server owns, three rules (a typed client sends every field of `New` it holds
//!   plainly, and every field in a `save`):
//!   - [`Policy::set_on_insert`] **forces** the value on an insert (and a `save` that inserts):
//!     whatever the request says is replaced by the server's, never refused; the write rule is
//!     then checked on the stored row.
//!   - On an update (`Changes`, `update_where`, a `save` onto a stored row) a read-only field or a
//!     field set on insert may be named with its stored value (accepted) but not changed
//!     (refused, `"<label>.<field>: not allowed"`), checked on the stored row in the unit. Only
//!     on a row the caller may also read: on one it may update but not read, naming such a field
//!     is refused whatever the value (the same answer, after the same store calls), so the stored
//!     value cannot be guessed.
//!   - On an insert a read-only field without `set_on_insert` is the store's: a request may leave
//!     it out (or send null) and the store's default applies; naming a value is refused.
//! - **Refusals** quote only the request: `StoreError::Refused("shop.Product: not allowed")` for a
//!   model, an operation, a relation step, a member or a field without a rule, the same whether a
//!   row exists or not.
//!
//! Secret fields are refused before the policy sees a request ([`crate::RawQuery::validate`]);
//! a narrowing may name one (it is the server's own condition and never leaves the process).

use std::collections::HashMap;

use serde::Serialize;

use super::protocol::Op;
use crate::model::{BridgeModel, Field, ModelMeta};
use crate::query::{Cond, Order, Q, QueryError, RawQuery, Value};
use crate::store::{MaybeSend, MaybeSync, StoreError};

#[cfg(not(target_arch = "wasm32"))]
type Rule<C> = Box<dyn Fn(&C) -> Option<Cond> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Rule<C> = Box<dyn Fn(&C) -> Option<Cond>>;
#[cfg(not(target_arch = "wasm32"))]
type Setter<C> = Box<dyn Fn(&C) -> Result<Value, serde_json::Error> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
type Setter<C> = Box<dyn Fn(&C) -> Result<Value, serde_json::Error>>;

/// The default of [`Policy::max_rows`].
pub const MAX_ROWS: u64 = 1_000;

/// What a caller may do, per model; nothing by default. See the module documentation.
pub struct Policy<C> {
    models: HashMap<&'static str, Rules<C>>,
    max_rows: u64,
}

struct Rules<C> {
    meta: ModelMeta,
    /// `RawQuery::validate::<M>`: a query of the request checked against the model.
    validate: fn(RawQuery) -> Result<RawQuery, QueryError>,
    read: Option<Rule<C>>,
    insert: Option<Rule<C>>,
    update: Option<Rule<C>>,
    delete: Option<Rule<C>>,
    expressions: Vec<&'static str>,
    readonly: Vec<&'static str>,
    on_insert: Vec<(&'static str, Setter<C>)>,
    /// Whether a request may choose the key of a row it inserts, where the database assigns it.
    client_keys: bool,
}

fn validate<M: BridgeModel>(raw: RawQuery) -> Result<RawQuery, QueryError> {
    Ok(raw.validate::<M>()?.into_raw())
}

/// The refusal of what the policy does not allow: the same text whether a row exists or not.
pub(crate) fn not_allowed(what: &str) -> StoreError {
    StoreError::Refused(format!("{what}: not allowed"))
}

/// The refusal of a key the caller chose where the database assigns it.
pub(crate) fn key_assigned(what: &str) -> StoreError {
    StoreError::Refused(format!("{what}: the key is assigned by the service"))
}

/// A request as the server carries it out: queries narrowed, the conditions the stored rows must
/// satisfy. Conditions are the server's (`Cond`, a narrowing may name a secret field): a
/// `Planned` never goes back on the wire.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum Planned {
    /// A read: `get` (the key a condition of `query`; [`ReadAnswer::Row`]), `list`
    /// ([`ReadAnswer::Rows`], `query` sliced to one row more than the cap, so a larger answer is
    /// seen and refused, never cut), `count`.
    Read {
        /// The model's label.
        model: &'static str,
        /// The query, narrowed.
        query: RawQuery,
        /// What the answer is.
        answer: ReadAnswer,
    },
    /// An insert; the stored row must satisfy `after`.
    Insert {
        /// The model's label.
        model: &'static str,
        /// The `New`, with the server's values of the fields set on insert.
        new: Value,
        /// The insert rule's condition.
        after: Cond,
        /// The read rule's condition: the row written is answered only within it.
        read: Option<Cond>,
    },
    /// An update of the row `pk`; it must satisfy `rule` before (else it is answered as missing)
    /// and after.
    Update {
        /// The model's label.
        model: &'static str,
        /// The key.
        pk: Value,
        /// The `Changes`.
        changes: Value,
        /// The update rule's condition.
        rule: Cond,
        /// The read rule's condition: the row written is answered only within it.
        read: Option<Cond>,
        /// The fields the changes may name only with their stored value.
        fixed: Vec<&'static str>,
    },
    /// A save: an update of a row within `update` (its read-only fields unchanged), else an insert
    /// (if allowed) satisfying `insert`.
    Save {
        /// The model's label.
        model: &'static str,
        /// The row.
        row: Value,
        /// The update rule's condition, if the caller may update.
        update: Option<Cond>,
        /// The insert rule's condition, if the caller may insert.
        insert: Option<Cond>,
        /// The fields a save may not change: read-only and set on insert.
        readonly: Vec<&'static str>,
        /// The server's values of the fields set on insert (for the insert).
        on_insert: Vec<(&'static str, Value)>,
        /// The read rule's condition: the row written is answered only within it.
        read: Option<Cond>,
        /// Whether the save may insert a row with the caller's key (else it only updates).
        client_key: bool,
    },
    /// A delete of the row `pk`, if it satisfies `rule` (else answered as missing: nothing deleted),
    /// and what it cascades into within `cascade`.
    Delete {
        /// The model's label.
        model: &'static str,
        /// The key.
        pk: Value,
        /// The delete rule's condition.
        rule: Cond,
        /// The caller's rules on the models a delete can reach.
        cascade: Cascade,
    },
    /// `update_where` on `query` (narrowed by the update and read rules); every row changed must satisfy
    /// `rule` after. At most `max` rows (more is refused, nothing changed).
    UpdateWhere {
        /// The model's label.
        model: &'static str,
        /// The query, narrowed.
        query: RawQuery,
        /// The `Changes`.
        changes: Value,
        /// The update rule's condition.
        rule: Cond,
        /// [`Policy::max_rows`].
        max: u64,
        /// The read rule's condition: the rows counted in the answer.
        read: Option<Cond>,
        /// The fields the changes may name only with their stored value.
        fixed: Vec<&'static str>,
    },
    /// `delete_where` on `query`, narrowed by the delete and read rules, and what it cascades into within
    /// `cascade`.
    DeleteWhere {
        /// The model's label.
        model: &'static str,
        /// The query, narrowed.
        query: RawQuery,
        /// The caller's rules on the models a delete can reach.
        cascade: Cascade,
    },
    /// The values of a named `@expression` member, for the rows of `pks` within `read`.
    ExpressionValues {
        /// The model's label.
        model: &'static str,
        /// The member.
        name: String,
        /// The keys asked for.
        pks: Vec<Value>,
        /// The read rule's condition.
        read: Cond,
    },
}

/// The caller's rules on every model a delete can reach through `on_delete`: a row deleted by
/// CASCADE must be within its model's delete rule, a row whose key is set to NULL or its default
/// within its model's update rule (that field not fixed); the answer counts only the models the
/// caller may read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cascade {
    models: HashMap<&'static str, CascadeRules>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct CascadeRules {
    delete: Option<Cond>,
    update: Option<Cond>,
    fixed: Vec<&'static str>,
    read: Option<Cond>,
}

impl Cascade {
    /// The caller's delete rule on `label`.
    pub fn delete(&self, label: &str) -> Option<&Cond> {
        self.models.get(label).and_then(|r| r.delete.as_ref())
    }

    /// The caller's update rule on `label`.
    pub fn update(&self, label: &str) -> Option<&Cond> {
        self.models.get(label).and_then(|r| r.update.as_ref())
    }

    /// Whether the field of `label` is one a request may not set (read-only, set on insert).
    pub fn fixed(&self, label: &str, field: &str) -> bool {
        self.models
            .get(label)
            .is_some_and(|r| r.fixed.contains(&field))
    }

    /// Whether the policy has any rule on `label` (then its link rows need its delete rule too).
    pub fn named(&self, label: &str) -> bool {
        self.models.contains_key(label)
    }

    /// Whether the caller may read `label`.
    pub fn readable(&self, label: &str) -> bool {
        self.read(label).is_some()
    }

    /// The caller's read rule on `label`: a delete's answer counts only the rows within it.
    pub fn read(&self, label: &str) -> Option<&Cond> {
        self.models.get(label).and_then(|r| r.read.as_ref())
    }
}

/// What a [`Planned::Read`] answers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReadAnswer {
    /// `get`: the one row, or none.
    Row,
    /// `list`: the rows, at most `max` (more is refused).
    Rows {
        /// [`Policy::max_rows`].
        max: u64,
    },
    /// `count`.
    Count,
}

impl Planned {
    /// The label of the model.
    pub fn model(&self) -> &'static str {
        match self {
            Planned::Read { model, .. }
            | Planned::Insert { model, .. }
            | Planned::Update { model, .. }
            | Planned::Save { model, .. }
            | Planned::Delete { model, .. }
            | Planned::UpdateWhere { model, .. }
            | Planned::DeleteWhere { model, .. }
            | Planned::ExpressionValues { model, .. } => model,
        }
    }
}

impl<C> Policy<C> {
    /// A policy that allows nothing: every model, every operation refused.
    pub fn deny_all() -> Policy<C> {
        Policy {
            models: HashMap::new(),
            max_rows: MAX_ROWS,
        }
    }

    fn rules<M: BridgeModel>(&mut self) -> &mut Rules<C> {
        self.models.entry(M::LABEL).or_insert_with(|| Rules {
            meta: M::META,
            validate: validate::<M>,
            read: None,
            insert: None,
            update: None,
            delete: None,
            expressions: Vec::new(),
            readonly: Vec::new(),
            on_insert: Vec::new(),
            client_keys: false,
        })
    }

    /// Reads of `M`: `None` refuses them to this caller; `Some(q)` narrows every read by `q`
    /// ([`Q::all`] for every row), and every relation step of a request into `M`. A narrowing that
    /// crosses a relation (`LIST.via(...)`) goes inside such a step as a step of its own, which the
    /// store evaluates in the same query. Bulk writes (`update_where`, `delete_where`) act only on
    /// rows within it.
    pub fn read<M: BridgeModel, D>(
        mut self,
        rule: impl Fn(&C) -> Option<Q<M, D>> + MaybeSend + MaybeSync + 'static,
    ) -> Policy<C> {
        self.rules::<M>().read = Some(Box::new(move |c| rule(c).map(Q::into_cond)));
        self
    }

    /// Inserts of `M`: the stored row must satisfy the condition. The answer shows the row only
    /// within the read rule (otherwise: written, no row; `RemoteStore` gives `StoreError::NotShown`).
    pub fn insert<M: BridgeModel, D>(
        mut self,
        rule: impl Fn(&C) -> Option<Q<M, D>> + MaybeSend + MaybeSync + 'static,
    ) -> Policy<C> {
        self.rules::<M>().insert = Some(Box::new(move |c| rule(c).map(Q::into_cond)));
        self
    }

    /// Updates of `M` (`update`, `save` of a stored row, `update_where`): the row must satisfy the
    /// condition before and after. A rule wider than the read rule lets `update` and `save` write
    /// rows the caller may not read, by key: the answer then shows no row. `update_where` acts only
    /// on rows within both rules, so its condition cannot read a row the caller may not.
    pub fn update<M: BridgeModel, D>(
        mut self,
        rule: impl Fn(&C) -> Option<Q<M, D>> + MaybeSend + MaybeSync + 'static,
    ) -> Policy<C> {
        self.rules::<M>().update = Some(Box::new(move |c| rule(c).map(Q::into_cond)));
        self
    }

    /// Deletes of `M` (`delete`, `delete_where`): the row must satisfy the condition before.
    /// `delete_where` acts only on rows within the read rule too.
    pub fn delete<M: BridgeModel, D>(
        mut self,
        rule: impl Fn(&C) -> Option<Q<M, D>> + MaybeSend + MaybeSync + 'static,
    ) -> Policy<C> {
        self.rules::<M>().delete = Some(Box::new(move |c| rule(c).map(Q::into_cond)));
        self
    }

    /// The `@expression` member `name` of `M` may be used: in a condition, an ordering and
    /// `expression_values` (for the rows the caller may read). Panics when `M` has no such member
    /// (a mistake in the policy, found when it is built).
    pub fn expression<M: BridgeModel>(mut self, name: &'static str) -> Policy<C> {
        let meta = M::EXPRESSIONS.iter().find(|e| e.name == name);
        assert!(
            meta.is_some(),
            "{} has no @expression member {name}",
            M::LABEL
        );
        assert!(
            !meta.is_some_and(|m| m.secret),
            "{}.{name} reads a secret field: it cannot be allowed",
            M::LABEL
        );
        self.rules::<M>().expressions.push(name);
        self
    }

    /// Fields of `M` a request may not set: on an insert they are the store's (left out or null;
    /// a value is refused), on an update they may be sent unchanged but not changed (the module
    /// documentation's three rules). Panics on a name `M` does not have.
    pub fn readonly_fields<M: BridgeModel>(
        mut self,
        fields: impl IntoIterator<Item = &'static str>,
    ) -> Policy<C> {
        for name in fields {
            assert!(
                M::FIELDS.iter().any(|f| f.name == name),
                "{} has no field {name}",
                M::LABEL
            );
            self.rules::<M>().readonly.push(name);
        }
        self
    }

    /// A request may choose the key of a row of `M` it inserts, where the database assigns it
    /// (an `AutoField`): by default it may not (`"<label>: the key is assigned by the service"`),
    /// as a key chosen ahead of the sequence would make other callers' inserts fail. A key the
    /// database does not assign (a UUID primary key) is the client's anyway. Allow it for keys
    /// made offline.
    pub fn client_keys<M: BridgeModel>(mut self) -> Policy<C> {
        self.rules::<M>().client_keys = true;
        self
    }

    /// Whether a request may choose the key of `rules`' rows.
    fn key_chosen(&self, rules: &Rules<C>) -> bool {
        rules.client_keys || !rules.meta.field(rules.meta.pk).is_some_and(|f| f.generated)
    }

    /// The server's value of a field on insert (`created_by` from the caller): an insert (and a
    /// `save` that inserts) gets this value whatever the request says, before its row is checked;
    /// an update may not change the field (it may send it unchanged).
    pub fn set_on_insert<M: BridgeModel, T: Serialize + 'static>(
        mut self,
        field: Field<M, T>,
        value: impl Fn(&C) -> T + MaybeSend + MaybeSync + 'static,
    ) -> Policy<C> {
        let setter: Setter<C> = Box::new(move |c| serde_json::to_value(value(c)));
        self.rules::<M>().on_insert.push((field.name, setter));
        self
    }

    /// Every operation on every model of `models` (a generated crate's `remote::models()`), every
    /// row, every `@expression` member that reads no secret field: **for tests, and for a caller
    /// the service trusts as itself** (another of its own processes). Secret fields stay where
    /// they are: no policy lets them out.
    pub fn allow_all<D: super::Dispatch>(models: &D, metas: &[&'static ModelMeta]) -> Policy<C>
    where
        C: 'static,
    {
        struct Allow<C>(Policy<C>);
        impl<C: 'static> super::ModelVisitor for Allow<C> {
            type Output = Policy<C>;
            fn visit<M: BridgeModel>(self) -> Policy<C> {
                let mut policy = self
                    .0
                    .read::<M, _>(|_| Some(Q::all()))
                    .insert::<M, _>(|_| Some(Q::all()))
                    .update::<M, _>(|_| Some(Q::all()))
                    .delete::<M, _>(|_| Some(Q::all()));
                for member in M::EXPRESSIONS.iter().filter(|m| !m.secret) {
                    policy = policy.expression::<M>(member.name);
                }
                policy
            }
        }
        let mut policy = Policy::deny_all();
        for meta in metas {
            policy = match models.visit(meta.label, Allow(policy)) {
                Ok(policy) => policy,
                Err(Allow(policy)) => policy,
            };
        }
        policy
    }

    /// The most rows a `list` answers (default [`MAX_ROWS`]): a query with more is refused,
    /// `"more than <n> rows: slice the query"`, never cut. It caps one answer, not what a caller
    /// may read: the next slices answer the next rows.
    pub fn max_rows(mut self, n: u64) -> Policy<C> {
        self.max_rows = n;
        self
    }

    /// The most rows a `list` answers.
    pub fn row_limit(&self) -> u64 {
        self.max_rows
    }

    /// The caller's rules on every model the policy names, for what a delete cascades into.
    fn cascade(&self, ctx: &C) -> Cascade {
        let models = self
            .models
            .iter()
            .map(|(label, rules)| {
                let rule = |r: &Option<Rule<C>>| r.as_ref().and_then(|r| r(ctx));
                let fixed = rules
                    .readonly
                    .iter()
                    .copied()
                    .chain(rules.on_insert.iter().map(|(name, _)| *name))
                    .collect();
                let found = CascadeRules {
                    delete: rule(&rules.delete),
                    update: rule(&rules.update),
                    fixed,
                    read: rule(&rules.read),
                };
                (*label, found)
            })
            .collect();
        Cascade { models }
    }

    /// The read rule's condition for this caller, if any: what a write's answer may show.
    fn readable(&self, rules: &Rules<C>, ctx: &C) -> Option<Cond> {
        rules.read.as_ref().and_then(|r| r(ctx))
    }

    fn model(&self, label: &str) -> Result<&Rules<C>, StoreError> {
        self.models.get(label).ok_or_else(|| not_allowed(label))
    }

    /// The condition of a rule for this caller; refused when there is none.
    fn rule(&self, rules: &Rules<C>, rule: &Option<Rule<C>>, ctx: &C) -> Result<Cond, StoreError> {
        rule.as_ref()
            .and_then(|r| r(ctx))
            .ok_or_else(|| not_allowed(rules.meta.label))
    }

    /// The query of the request checked against the model and narrowed by `rule`: inside every
    /// relation step the target's read narrowing; members only when named.
    fn narrow(
        &self,
        rules: &Rules<C>,
        ctx: &C,
        raw: RawQuery,
        rule: Cond,
    ) -> Result<RawQuery, StoreError> {
        let mut raw = (rules.validate)(raw)?;
        for key in &raw.order {
            if let Order::Member { name, .. } = key {
                self.member(rules, name)?;
            }
        }
        // each model's read narrowing built once per request, however many steps reach it
        let mut narrowings = HashMap::new();
        let filter = match raw.filter.take() {
            None => None,
            Some(cond) => Some(self.steps(rules, ctx, cond, &mut narrowings)?),
        };
        raw.filter = Some(match filter {
            None => rule,
            Some(Cond::And(mut parts)) => {
                parts.insert(0, rule);
                Cond::And(parts)
            }
            Some(other) => Cond::And(vec![rule, other]),
        });
        Ok(raw)
    }

    fn member(&self, rules: &Rules<C>, name: &str) -> Result<(), StoreError> {
        if rules.expressions.contains(&name) {
            Ok(())
        } else {
            Err(not_allowed(&format!("{}.{name}", rules.meta.label)))
        }
    }

    /// The caller's condition with the target's read narrowing inside each relation step: a
    /// narrowing that crosses a relation itself is then a step inside the step, which the store
    /// evaluates in the same query (a nested `EXISTS`). `narrowings`: the narrowings built so far.
    fn steps(
        &self,
        rules: &Rules<C>,
        ctx: &C,
        cond: Cond,
        narrowings: &mut HashMap<&'static str, Cond>,
    ) -> Result<Cond, StoreError> {
        Ok(match cond {
            Cond::Via { relation, cond } => {
                let meta = rules
                    .meta
                    .relation(&relation)
                    .ok_or_else(|| not_allowed(rules.meta.label))?;
                let narrowing = match narrowings.get(meta.target) {
                    Some(narrowing) => narrowing.clone(),
                    None => {
                        let target = self.model(meta.target)?;
                        let narrowing = self.rule(target, &target.read, ctx)?;
                        narrowings.insert(meta.target, narrowing.clone());
                        narrowing
                    }
                };
                Cond::Via {
                    relation,
                    cond: Box::new(match *cond {
                        Cond::All => narrowing,
                        inner => Cond::And(vec![narrowing, inner]),
                    }),
                }
            }
            Cond::Member { name, op, value } => {
                self.member(rules, &name)?;
                Cond::Member { name, op, value }
            }
            Cond::And(parts) => Cond::And(
                parts
                    .into_iter()
                    .map(|c| self.steps(rules, ctx, c, narrowings))
                    .collect::<Result<_, _>>()?,
            ),
            Cond::Or(parts) => Cond::Or(
                parts
                    .into_iter()
                    .map(|c| self.steps(rules, ctx, c, narrowings))
                    .collect::<Result<_, _>>()?,
            ),
            Cond::Not(inner) => Cond::Not(Box::new(self.steps(rules, ctx, *inner, narrowings)?)),
            other => other,
        })
    }

    /// The fields of a write a request may not set, and the object of the write.
    fn writable(
        &self,
        rules: &Rules<C>,
        part: &str,
        value: Value,
    ) -> Result<serde_json::Map<String, Value>, StoreError> {
        let Value::Object(map) = value else {
            return Err(StoreError::Refused(format!(
                "{}: {part} must be a JSON object, with the fields by name",
                rules.meta.label
            )));
        };
        Ok(map)
    }

    /// The fields a request may not change: read-only and set on insert. An update may name one
    /// with its stored value (a typed `save` or `Changes` sends it), not with another.
    fn fixed(&self, rules: &Rules<C>) -> Vec<&'static str> {
        rules
            .readonly
            .iter()
            .copied()
            .chain(rules.on_insert.iter().map(|(name, _)| *name))
            .collect()
    }

    fn on_insert(
        &self,
        rules: &Rules<C>,
        ctx: &C,
    ) -> Result<Vec<(&'static str, Value)>, StoreError> {
        rules
            .on_insert
            .iter()
            .map(|(name, value)| {
                value(ctx).map(|v| (*name, v)).map_err(|e| {
                    StoreError::Backend(format!(
                        "{}.{name}: the value set on insert has no JSON form: {e}",
                        rules.meta.label
                    ))
                })
            })
            .collect()
    }

    /// The request as the server carries it out (the module documentation), for the caller `ctx`.
    /// Pure: no store is asked. A model, an operation, a relation step, a member or a field the
    /// policy does not allow is refused, `"<label>: not allowed"`.
    pub fn apply(&self, ctx: &C, op: Op) -> Result<Planned, StoreError> {
        op.supported().map_err(StoreError::from)?;
        let label = op.model().unwrap_or_default().to_owned();
        let rules = self.model(&label)?;
        let model = rules.meta.label;
        Ok(match op {
            Op::Get { pk, .. } => {
                let read = self.rule(rules, &rules.read, ctx)?;
                let key = Cond::Lookup {
                    field: rules.meta.pk.to_owned(),
                    op: crate::query::Op::Exact,
                    value: pk,
                };
                // a key is one row: no ordering (`Meta.ordering` that is not carried does not stop it)
                let query = RawQuery {
                    filter: Some(key),
                    default_ordering: false,
                    ..RawQuery::default()
                };
                Planned::Read {
                    model,
                    query: self.narrow(rules, ctx, query, read)?,
                    answer: ReadAnswer::Row,
                }
            }
            Op::List { query, .. } => {
                let read = self.rule(rules, &rules.read, ctx)?;
                let query = self.narrow(rules, ctx, query, read)?;
                let max = self.max_rows;
                Planned::Read {
                    model,
                    query: query.slice(0, Some(max.saturating_add(1))),
                    answer: ReadAnswer::Rows { max },
                }
            }
            Op::Count { query, .. } => {
                let read = self.rule(rules, &rules.read, ctx)?;
                Planned::Read {
                    model,
                    query: self.narrow(rules, ctx, query, read)?,
                    answer: ReadAnswer::Count,
                }
            }
            Op::Insert { new, .. } => {
                let after = self.rule(rules, &rules.insert, ctx)?;
                let mut new = self.writable(rules, "New", new)?;
                if !self.key_chosen(rules) && new.get(rules.meta.pk).is_some_and(|v| !v.is_null()) {
                    return Err(key_assigned(model));
                }
                // a read-only field (not set on insert) is the store's: left out, or null
                for name in &rules.readonly {
                    if rules.on_insert.iter().any(|(set, _)| set == name) {
                        continue;
                    }
                    match new.get(*name) {
                        Some(Value::Null) => {
                            new.remove(*name);
                        }
                        Some(_) => return Err(not_allowed(&format!("{model}.{name}"))),
                        None => {}
                    }
                }
                // a field set on insert takes the server's value, whatever the request said
                for (name, value) in self.on_insert(rules, ctx)? {
                    new.insert(name.to_owned(), value);
                }
                Planned::Insert {
                    model,
                    new: Value::Object(new),
                    after,
                    read: self.readable(rules, ctx),
                }
            }
            Op::Update { pk, changes, .. } => {
                let rule = self.rule(rules, &rules.update, ctx)?;
                let changes = self.writable(rules, "Changes", changes)?;
                Planned::Update {
                    model,
                    pk,
                    changes: Value::Object(changes),
                    rule,
                    read: self.readable(rules, ctx),
                    fixed: self.fixed(rules),
                }
            }
            Op::Save { row, .. } => {
                let update = rules.update.as_ref().and_then(|r| r(ctx));
                let insert = rules.insert.as_ref().and_then(|r| r(ctx));
                if update.is_none() && insert.is_none() {
                    return Err(not_allowed(model));
                }
                let Value::Object(_) = row else {
                    return Err(StoreError::Refused(format!(
                        "{model}: the row must be a JSON object, with the fields by name"
                    )));
                };
                let readonly = self.fixed(rules);
                Planned::Save {
                    model,
                    row,
                    update,
                    insert,
                    readonly,
                    on_insert: self.on_insert(rules, ctx)?,
                    read: self.readable(rules, ctx),
                    client_key: self.key_chosen(rules),
                }
            }
            Op::Delete { pk, .. } => Planned::Delete {
                model,
                pk,
                rule: self.rule(rules, &rules.delete, ctx)?,
                cascade: self.cascade(ctx),
            },
            Op::UpdateWhere { query, changes, .. } => {
                let rule = self.rule(rules, &rules.update, ctx)?;
                let changes = self.writable(rules, "Changes", changes)?;
                // only rows the caller may also read: the condition selects among those
                let read = self.rule(rules, &rules.read, ctx)?;
                Planned::UpdateWhere {
                    model,
                    query: self.narrow(rules, ctx, query, Cond::And(vec![rule.clone(), read]))?,
                    changes: Value::Object(changes),
                    rule,
                    max: self.max_rows,
                    read: self.readable(rules, ctx),
                    fixed: self.fixed(rules),
                }
            }
            Op::DeleteWhere { query, .. } => {
                let rule = self.rule(rules, &rules.delete, ctx)?;
                // only rows the caller may also read: the condition selects among those
                let read = self.rule(rules, &rules.read, ctx)?;
                Planned::DeleteWhere {
                    model,
                    query: self.narrow(rules, ctx, query, Cond::And(vec![rule, read]))?,
                    cascade: self.cascade(ctx),
                }
            }
            Op::ExpressionValues { name, pks, .. } => {
                self.member(rules, &name)?;
                if pks.len() > crate::query::MAX_IN {
                    return Err(QueryError::TooLarge(format!(
                        "more than {} keys in expression_values",
                        crate::query::MAX_IN
                    ))
                    .into());
                }
                Planned::ExpressionValues {
                    model,
                    name,
                    pks,
                    read: self.rule(rules, &rules.read, ctx)?,
                }
            }
            Op::Subscribe { .. } | Op::Unsubscribe { .. } => return Err(not_allowed(model)),
        })
    }
}
