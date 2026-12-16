//! The messages of the data API, protocol [`PROTOCOL`], as JSON text.
//!
//! A connection starts with the client's [`Hello`] and the server's [`Welcome`]; then the client
//! sends [`Request`]s and the server answers each with a [`Response`] carrying the same `id`, in
//! any order (many requests may be in flight on one connection). Every message is one JSON object
//! with one fixed form: keys in a fixed order, and an unknown operation, an unknown key or a
//! missing one is an error, never ignored.
//!
//! | Message | JSON |
//! |---|---|
//! | [`Hello`] | `{"hello":{"protocol":1,"schema":"<hash>"}}` |
//! | [`Welcome::Accepted`] | `{"welcome":{"protocol":1,"schema":"<hash>"}}` |
//! | [`Welcome::Refused`] | `{"refused":{"protocol":1,"schema":"<hash>","reason":"<text>"}}` |
//! | [`Request`] | `{"id":1,"op":"<op>",<the operation's keys>}` |
//! | [`Response`], an answer | `{"id":1,"ok":<answer>}` |
//! | [`Response`], an error | `{"id":1,"error":<error>}` |
//! | [`Closing`] | `{"closing":"<reason>"}`: the server's last message before it closes |
//!
//! [`request_id`] reads the id of a frame as `serve` does, for an application that answers one
//! itself.
//!
//! The operations ([`Op`]) are the methods of [`crate::Store`], the model named by its label;
//! rows, keys, `New` and `Changes` are in the model's JSON form (a secret field never in it), a
//! query in its JSON form ([`RawQuery`]):
//!
//! | `op` | Keys | Answer |
//! |---|---|---|
//! | `get` | `model`, `pk` | `{"row":<row or null>}` |
//! | `list` | `model`, `query` | `{"rows":[<row>...]}` |
//! | `count` | `model`, `query` | `{"count":<n>}` |
//! | `insert` | `model`, `new` | `{"row":<row as stored>}`, or `{"row":null}`: written, not readable |
//! | `update` | `model`, `pk`, `changes` | `{"row":<row as stored>}`, or `{"row":null}` |
//! | `save` | `model`, `row` | `{"row":<row as stored>}`, or `{"row":null}` |
//! | `delete` | `model`, `pk` | `{"deleted":{"total":<n>,"by_model":[["<label>",<n>]...]}}` |
//! | `update_where` | `model`, `query`, `changes` | `{"count":<rows matched>}` |
//! | `delete_where` | `model`, `query` | `{"deleted":...}` |
//! | `expression_values` | `model`, `name`, `pks` | `{"values":[[<pk>,<value>]...]}` |
//! | `subscribe` | `model`, `query` | reserved: refused in protocol 1 |
//! | `unsubscribe` | `subscription` | reserved: refused in protocol 1 |
//!
//! A write's answer shows the row only when the caller may read it: `{"row":null}` to a write
//! is "written, but not a row this caller may read" (`RemoteStore` reports it as
//! `StoreError::NotShown`); `update_where` counts and `delete`'s `Deleted` count only the rows the
//! caller may read.
//!
//! An error ([`WireError`]) is `{"kind":"<kind>",<its keys>}`: `does_not_exist` (`model`),
//! `multiple_objects_returned` (`model`, `at_least`), `backend`, `conflict`, `foreign_key`
//! (`request`), `refused`, `unavailable` (`message`), `not_cached` (`model`, `what`), `stale`
//! (`model`, `pk`) and `query` (`error`: a [`QueryError`] as `{"kind":"<kind>",...}` with its
//! fields by name, a field's kind as its text, `"int32"`, `"geography(4326)"`).
//! The text of [`StoreError::Backend`], [`StoreError::Conflict`] and [`StoreError::ForeignKey`]
//! never crosses: it may hold a statement, a row's value or a secret, so only the kind and the
//! request's id go, and the client reads them as `Backend("request <id> failed on the server")`
//! and fixed texts naming the request.

use std::fmt;

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::model::FieldKind;
use crate::query::{Op as Lookup, QueryError, RawQuery, Value};
use crate::store::{Deleted, StoreError};

/// The protocol's number. A breaking change of the messages changes it, and the handshake refuses
/// a peer that speaks another.
pub const PROTOCOL: u32 = 1;

/// The client's first message: the protocol it speaks and the schema hash of the models it was
/// generated from. `{"hello":{"protocol":1,"schema":"<hash>"}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "HelloWire", from = "HelloWire")]
pub struct Hello {
    /// The protocol the client speaks ([`PROTOCOL`]).
    pub protocol: u32,
    /// The schema hash of the client's generated crate.
    pub schema: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum HelloWire {
    Hello { protocol: u32, schema: String },
}

impl From<Hello> for HelloWire {
    fn from(h: Hello) -> HelloWire {
        HelloWire::Hello {
            protocol: h.protocol,
            schema: h.schema,
        }
    }
}

impl From<HelloWire> for Hello {
    fn from(h: HelloWire) -> Hello {
        let HelloWire::Hello { protocol, schema } = h;
        Hello { protocol, schema }
    }
}

/// The server's answer to [`Hello`]: the protocol it speaks and its schema hash, accepted or
/// refused with a reason. Either way both sides learn the other's protocol and schema, so a
/// refusal can name both.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Welcome {
    /// `{"welcome":{"protocol":1,"schema":"<hash>"}}`: requests may follow.
    #[serde(rename = "welcome")]
    Accepted {
        /// The protocol the server speaks.
        protocol: u32,
        /// The schema hash of the server's generated crate.
        schema: String,
    },
    /// `{"refused":{"protocol":1,"schema":"<hash>","reason":"<text>"}}`: the server closes the
    /// connection.
    Refused {
        /// The protocol the server speaks.
        protocol: u32,
        /// The schema hash of the server's generated crate.
        schema: String,
        /// Why.
        reason: String,
    },
}

/// The server's last message before it closes the connection (a message over its limit, one it
/// cannot read): why. `{"closing":"<reason>"}`. The reason quotes nothing of the request but its
/// size or what is wrong with its form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Closing {
    /// Why the server closes the connection.
    pub closing: String,
}

/// One operation of [`crate::Store`], on the model named by its label (`"shop.Product"`). Values
/// are in the model's JSON form. In a [`Request`] the operation's name is the key `op`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Op {
    /// [`crate::Store::get`]: `{"op":"get","model":..,"pk":..}`.
    Get {
        /// The model's label.
        model: String,
        /// The key.
        pk: Value,
    },
    /// [`crate::Store::list`]: `{"op":"list","model":..,"query":{..}}`.
    List {
        /// The model's label.
        model: String,
        /// The query's JSON form.
        query: RawQuery,
    },
    /// [`crate::Store::count`]: `{"op":"count","model":..,"query":{..}}`.
    Count {
        /// The model's label.
        model: String,
        /// The query's JSON form.
        query: RawQuery,
    },
    /// [`crate::Store::insert`]: `{"op":"insert","model":..,"new":{..}}`.
    Insert {
        /// The model's label.
        model: String,
        /// The model's `New`.
        new: Value,
    },
    /// [`crate::Store::update`]: `{"op":"update","model":..,"pk":..,"changes":{..}}`.
    Update {
        /// The model's label.
        model: String,
        /// The key.
        pk: Value,
        /// The model's `Changes`.
        changes: Value,
    },
    /// [`crate::Store::save`]: `{"op":"save","model":..,"row":{..}}`.
    Save {
        /// The model's label.
        model: String,
        /// The whole row.
        row: Value,
    },
    /// [`crate::Store::delete`]: `{"op":"delete","model":..,"pk":..}`.
    Delete {
        /// The model's label.
        model: String,
        /// The key.
        pk: Value,
    },
    /// [`crate::Store::update_where`]: `{"op":"update_where","model":..,"query":{..},"changes":{..}}`.
    UpdateWhere {
        /// The model's label.
        model: String,
        /// The query's JSON form.
        query: RawQuery,
        /// The model's `Changes`.
        changes: Value,
    },
    /// [`crate::Store::delete_where`]: `{"op":"delete_where","model":..,"query":{..}}`.
    DeleteWhere {
        /// The model's label.
        model: String,
        /// The query's JSON form.
        query: RawQuery,
    },
    /// [`crate::Store::expression_values`]:
    /// `{"op":"expression_values","model":..,"name":..,"pks":[..]}`.
    ExpressionValues {
        /// The model's label.
        model: String,
        /// The `@expression` member.
        name: String,
        /// The keys.
        pks: Vec<Value>,
    },
    /// Reserved for a later protocol: it reads, and a server of protocol 1 refuses it
    /// ([`Op::supported`]).
    Subscribe {
        /// The model's label.
        model: String,
        /// The query's JSON form.
        query: RawQuery,
    },
    /// Reserved for a later protocol, as [`Op::Subscribe`].
    Unsubscribe {
        /// The subscription.
        subscription: u64,
    },
}

impl Op {
    /// The operation's name, as the key `op` writes it: `"get"`, `"update_where"`.
    pub fn name(&self) -> &'static str {
        match self {
            Op::Get { .. } => "get",
            Op::List { .. } => "list",
            Op::Count { .. } => "count",
            Op::Insert { .. } => "insert",
            Op::Update { .. } => "update",
            Op::Save { .. } => "save",
            Op::Delete { .. } => "delete",
            Op::UpdateWhere { .. } => "update_where",
            Op::DeleteWhere { .. } => "delete_where",
            Op::ExpressionValues { .. } => "expression_values",
            Op::Subscribe { .. } => "subscribe",
            Op::Unsubscribe { .. } => "unsubscribe",
        }
    }

    /// The label of the model the operation is on; None for `unsubscribe`.
    pub fn model(&self) -> Option<&str> {
        match self {
            Op::Get { model, .. }
            | Op::List { model, .. }
            | Op::Count { model, .. }
            | Op::Insert { model, .. }
            | Op::Update { model, .. }
            | Op::Save { model, .. }
            | Op::Delete { model, .. }
            | Op::UpdateWhere { model, .. }
            | Op::DeleteWhere { model, .. }
            | Op::ExpressionValues { model, .. }
            | Op::Subscribe { model, .. } => Some(model),
            Op::Unsubscribe { .. } => None,
        }
    }

    /// Whether this protocol carries the operation out: the reserved ones (`subscribe`,
    /// `unsubscribe`) are refused, `"<op> is not in protocol 1"`.
    pub fn supported(&self) -> Result<(), WireError> {
        match self {
            Op::Subscribe { .. } | Op::Unsubscribe { .. } => Err(WireError::Refused {
                message: format!("{} is not in protocol {PROTOCOL}", self.name()),
            }),
            _ => Ok(()),
        }
    }
}

/// A request: its id (unique among the requests in flight on the connection; the response carries
/// it back) and the operation. `{"id":1,"op":"list","model":"shop.Product","query":{"limit":10}}`.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// The request's id.
    pub id: u64,
    /// The operation.
    pub op: Op,
}

#[derive(Serialize)]
struct RequestOut<'a> {
    id: u64,
    #[serde(flatten)]
    op: &'a Op,
}

#[derive(Deserialize)]
struct RequestIn {
    id: u64,
    // every key but `id` is the operation's, and `Op` refuses one it does not have
    #[serde(flatten)]
    op: Op,
}

impl Serialize for Request {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        RequestOut {
            id: self.id,
            op: &self.op,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Request {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Request, D::Error> {
        let RequestIn { id, op } = RequestIn::deserialize(deserializer)?;
        Ok(Request { id, op })
    }
}

/// The id of a frame, exactly as [`serve`](super::serve) reads it: the `id` of a JSON object when
/// it is an unsigned integer (a `u64`), whatever else the frame holds; `None` for anything else
/// (no JSON, no object, no `id`, an id that is a string, negative or a fraction).
///
/// For an application that must answer a frame itself, before or in place of `serve` (a rate
/// limit, say): a frame with an id is answered under that id, with a [`Response`] (`serve` answers
/// one that is no request of protocol 1 with an error, and the connection stays); a frame without
/// one cannot be answered, and `serve` closes the connection with the reason.
///
/// ```
/// use django_orm_bridge::remote::protocol::request_id;
///
/// assert_eq!(request_id(r#"{"id":7,"op":"count","model":"shop.Product","query":{}}"#), Some(7));
/// assert_eq!(request_id(r#"{"op":"count"}"#), None);
/// ```
pub fn request_id(frame: &str) -> Option<u64> {
    serde_json::from_str::<Value>(frame)
        .ok()?
        .get("id")?
        .as_u64()
}

/// What a request gives, by operation (the table in the module documentation).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum Answer {
    /// `{"row":<row or null>}`: `get`, and the row as stored for `insert`, `update`, `save`.
    Row(Option<Value>),
    /// `{"rows":[..]}`: `list`.
    Rows(Vec<Value>),
    /// `{"count":<n>}`: `count`, and the rows `update_where` matched.
    Count(u64),
    /// `{"deleted":{"total":<n>,"by_model":[["<label>",<n>]..]}}`: `delete`, `delete_where`.
    Deleted(#[serde(with = "deleted_wire")] Deleted),
    /// `{"values":[[<pk>,<value>]..]}`: `expression_values`.
    Values(Vec<(Value, Value)>),
}

impl Answer {
    /// The answer's key: `"row"`, `"rows"`, `"count"`, `"deleted"`, `"values"`.
    pub fn kind(&self) -> &'static str {
        match self {
            Answer::Row(_) => "row",
            Answer::Rows(_) => "rows",
            Answer::Count(_) => "count",
            Answer::Deleted(_) => "deleted",
            Answer::Values(_) => "values",
        }
    }
}

mod deleted_wire {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Wire {
        total: u64,
        by_model: Vec<(String, u64)>,
    }

    pub(super) fn serialize<S: Serializer>(d: &Deleted, serializer: S) -> Result<S::Ok, S::Error> {
        Wire {
            total: d.total,
            by_model: d.by_model.clone(),
        }
        .serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Deleted, D::Error> {
        let Wire { total, by_model } = Wire::deserialize(deserializer)?;
        Ok(Deleted { total, by_model })
    }
}

/// The answer to one request: `{"id":1,"ok":<answer>}` or `{"id":1,"error":<error>}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(into = "ResponseWire", try_from = "ResponseWire")]
pub struct Response {
    /// The id of the request answered.
    pub id: u64,
    /// The answer, or why there is none.
    pub result: Result<Answer, WireError>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResponseWire {
    id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ok: Option<Answer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<WireError>,
}

impl From<Response> for ResponseWire {
    fn from(r: Response) -> ResponseWire {
        let (ok, error) = match r.result {
            Ok(answer) => (Some(answer), None),
            Err(error) => (None, Some(error)),
        };
        ResponseWire {
            id: r.id,
            ok,
            error,
        }
    }
}

impl TryFrom<ResponseWire> for Response {
    type Error = String;

    fn try_from(w: ResponseWire) -> Result<Response, String> {
        let result = match (w.ok, w.error) {
            (Some(answer), None) => Ok(answer),
            (None, Some(error)) => Err(error),
            _ => return Err("a response has exactly one of `ok` and `error`".to_owned()),
        };
        Ok(Response { id: w.id, result })
    }
}

/// A [`StoreError`] on the wire: every variant, with the data a caller branches on
/// (`{"kind":"does_not_exist","model":"shop.Product"}`).
///
/// Three variants keep only their kind and the request's id, never their text
/// ([`WireError::from_store`]): [`StoreError::Backend`] (a statement, a value, a secret),
/// [`StoreError::Conflict`] and [`StoreError::ForeignKey`] (a database driver's message may quote
/// the row, `Key (email)=(ada@example.com) already exists`, and the text is free: the constraint's
/// name is not a separate, value-free part of it). The client reads them as fixed texts naming the
/// request.
///
/// **The rule for a server** (and every text that crosses): the texts of
/// [`WireError::Refused`], [`WireError::Unavailable`], [`WireError::NotCached`] (`what`),
/// [`WireError::Stale`] (`pk`) and [`WireError::Query`] may quote only the caller's own request
/// (a label, a field, a lookup, a value the caller sent), never a stored value, a value the
/// server set (a default, a policy's narrowing) or a row the caller may not read. A refusal never
/// says whether a row exists. The stores of this crate keep that rule today, since the values
/// their messages quote come from the request; a server that adds its own refusals keeps it too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum WireError {
    /// [`StoreError::DoesNotExist`].
    DoesNotExist {
        /// The model's label.
        model: String,
    },
    /// [`StoreError::MultipleObjectsReturned`].
    MultipleObjectsReturned {
        /// The model's label.
        model: String,
        /// How many rows were found, at least.
        at_least: u64,
    },
    /// [`StoreError::Backend`], without its text: read as `"request <id> failed on the server"`.
    Backend {
        /// The id of the request that failed. The text stays on the server: `serve` drops it
        /// and logs nothing, so a service that wants it logs its store's errors itself.
        request: u64,
    },
    /// [`StoreError::Conflict`], without its text: read as
    /// `"request <id>: the database refused the write as a conflict, a unique constraint or a deadlock to retry (the server's message is left out)"`.
    Conflict {
        /// The id of the request that was refused.
        request: u64,
    },
    /// [`StoreError::ForeignKey`], without its text: read as
    /// `"request <id>: a foreign key refused the write (the server's message is left out)"`.
    ForeignKey {
        /// The id of the request that was refused.
        request: u64,
    },
    /// [`StoreError::Refused`].
    Refused {
        /// The message.
        message: String,
    },
    /// [`StoreError::NotCached`].
    NotCached {
        /// The model's label.
        model: String,
        /// What is not cached.
        what: String,
    },
    /// [`StoreError::Unavailable`].
    Unavailable {
        /// The message.
        message: String,
    },
    /// [`StoreError::Stale`].
    Stale {
        /// The model's label.
        model: String,
        /// The row's key, as text.
        pk: String,
    },
    /// [`StoreError::Query`].
    Query {
        /// The query's error.
        #[serde(with = "query_error_wire")]
        error: QueryError,
    },
}

impl WireError {
    /// The wire form of a store's error in answer to the request `request`. The text of
    /// [`StoreError::Backend`], [`StoreError::Conflict`] and [`StoreError::ForeignKey`] is dropped:
    /// it may hold a statement, a row's value or a secret.
    pub fn from_store(error: StoreError, request: u64) -> WireError {
        match error {
            StoreError::DoesNotExist { model } => WireError::DoesNotExist { model },
            StoreError::MultipleObjectsReturned { model, at_least } => {
                WireError::MultipleObjectsReturned { model, at_least }
            }
            StoreError::Backend(_) => WireError::Backend { request },
            StoreError::Conflict(_) => WireError::Conflict { request },
            StoreError::ForeignKey(_) => WireError::ForeignKey { request },
            StoreError::Refused(message) => WireError::Refused { message },
            StoreError::NotCached { model, what } => WireError::NotCached { model, what },
            StoreError::Unavailable(message) => WireError::Unavailable { message },
            StoreError::Stale { model, pk } => WireError::Stale { model, pk },
            StoreError::Query(error) => WireError::Query { error },
            // a store that is itself remote: the server's own answer is a row or none, never this
            StoreError::NotShown { .. } => WireError::Backend { request },
        }
    }
}

impl From<WireError> for StoreError {
    fn from(error: WireError) -> StoreError {
        match error {
            WireError::DoesNotExist { model } => StoreError::DoesNotExist { model },
            WireError::MultipleObjectsReturned { model, at_least } => {
                StoreError::MultipleObjectsReturned { model, at_least }
            }
            WireError::Backend { request } => {
                StoreError::Backend(format!("request {request} failed on the server"))
            }
            WireError::Conflict { request } => StoreError::Conflict(format!(
                "request {request}: the database refused the write as a conflict, a unique constraint or a deadlock to retry (the server's message is left out)"
            )),
            WireError::ForeignKey { request } => StoreError::ForeignKey(format!(
                "request {request}: a foreign key refused the write (the server's message is left out)"
            )),
            WireError::Refused { message } => StoreError::Refused(message),
            WireError::NotCached { model, what } => StoreError::NotCached { model, what },
            WireError::Unavailable { message } => StoreError::Unavailable(message),
            WireError::Stale { model, pk } => StoreError::Stale { model, pk },
            WireError::Query { error } => StoreError::Query(error),
        }
    }
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        StoreError::from(self.clone()).fmt(f)
    }
}

/// [`QueryError`] by its fields; a field's kind as its text, Django's messages of a sliced query
/// and the groups by their text (only those this crate gives read back).
mod query_error_wire {
    use super::*;

    /// Every message [`QueryError::Sliced`] carries.
    const SLICED: [&str; 6] = [
        crate::query::FILTER_SLICED,
        crate::query::REORDER_SLICED,
        crate::query::REVERSE_SLICED,
        crate::query::DISTINCT_SLICED,
        crate::store::UPDATE_SLICED,
        crate::store::DELETE_SLICED,
    ];
    const GROUPS: [&str; 2] = ["and", "or"];

    #[derive(Serialize, Deserialize)]
    #[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
    enum Wire {
        Secret {
            model: String,
            field: String,
        },
        Sliced {
            message: String,
        },
        UnknownField {
            model: String,
            name: String,
        },
        UnknownRelation {
            model: String,
            name: String,
        },
        UnknownMember {
            model: String,
            name: String,
        },
        OpNotForKind {
            model: String,
            name: String,
            op: Lookup,
            field_kind: String,
        },
        BadValue {
            model: String,
            name: String,
            op: Lookup,
            value: String,
            expected: String,
        },
        NullValue {
            model: String,
            name: String,
            op: Lookup,
        },
        Projected {
            model: String,
            name: String,
            srid: i32,
        },
        NestedVia {
            model: String,
            relation: String,
            inner: String,
        },
        MemberAcrossRelation {
            model: String,
            relation: String,
        },
        EmptyGroup {
            group: String,
        },
        OrderingNotCarried {
            model: String,
            reason: String,
        },
        TooLarge {
            message: String,
        },
        NotOrderable {
            model: String,
            name: String,
            field_kind: String,
        },
        BadJson {
            model: String,
            what: String,
        },
    }

    fn known(text: &str, among: &[&'static str], what: &str) -> Result<&'static str, String> {
        among
            .iter()
            .find(|k| **k == text)
            .copied()
            .ok_or_else(|| format!("{what} {text:?} is not one of protocol {PROTOCOL}"))
    }

    /// The kind its text names (`FieldKind`'s `Display`).
    fn kind(text: &str) -> Result<FieldKind, String> {
        fn number<T: std::str::FromStr>(inner: &str) -> Option<T> {
            inner.strip_suffix(')').and_then(|n| n.parse().ok())
        }
        let found = match text {
            "int16" => Some(FieldKind::Int { bits: 16 }),
            "int32" => Some(FieldKind::Int { bits: 32 }),
            "int64" => Some(FieldKind::Int { bits: 64 }),
            "float" => Some(FieldKind::Float),
            "bool" => Some(FieldKind::Bool),
            "text" => Some(FieldKind::Text),
            "datetime" => Some(FieldKind::DateTime),
            "date" => Some(FieldKind::Date),
            "time" => Some(FieldKind::Time),
            "uuid" => Some(FieldKind::Uuid),
            "json" => Some(FieldKind::Json),
            "bytes" => Some(FieldKind::Bytes),
            "ip" => Some(FieldKind::Ip),
            "file" => Some(FieldKind::File),
            "other" => Some(FieldKind::Other),
            _ => {
                if let Some(rest) = text.strip_prefix("decimal(") {
                    number(rest).map(|scale| FieldKind::Decimal { scale })
                } else if let Some(rest) = text.strip_prefix("geography(") {
                    number(rest).map(|srid| FieldKind::Geometry {
                        geography: true,
                        srid,
                    })
                } else if let Some(rest) = text.strip_prefix("geometry(") {
                    number(rest).map(|srid| FieldKind::Geometry {
                        geography: false,
                        srid,
                    })
                } else {
                    None
                }
            }
        };
        found.ok_or_else(|| format!("the field kind {text:?} is not one of protocol {PROTOCOL}"))
    }

    pub(super) fn serialize<S: Serializer>(
        e: &QueryError,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        let e = e.clone();
        let wire = match e {
            QueryError::Secret { model, field } => Wire::Secret { model, field },
            QueryError::Sliced(message) => Wire::Sliced {
                message: message.to_owned(),
            },
            QueryError::UnknownField { model, name } => Wire::UnknownField { model, name },
            QueryError::UnknownRelation { model, name } => Wire::UnknownRelation { model, name },
            QueryError::UnknownMember { model, name } => Wire::UnknownMember { model, name },
            QueryError::OpNotForKind {
                model,
                name,
                op,
                kind,
            } => Wire::OpNotForKind {
                model,
                name,
                op,
                field_kind: kind.to_string(),
            },
            QueryError::BadValue {
                model,
                name,
                op,
                value,
                expected,
            } => Wire::BadValue {
                model,
                name,
                op,
                value,
                expected,
            },
            QueryError::NullValue { model, name, op } => Wire::NullValue { model, name, op },
            QueryError::Projected { model, name, srid } => Wire::Projected { model, name, srid },
            QueryError::NestedVia {
                model,
                relation,
                inner,
            } => Wire::NestedVia {
                model,
                relation,
                inner,
            },
            QueryError::MemberAcrossRelation { model, relation } => {
                Wire::MemberAcrossRelation { model, relation }
            }
            QueryError::EmptyGroup(group) => Wire::EmptyGroup {
                group: group.to_owned(),
            },
            QueryError::OrderingNotCarried { model, reason } => {
                Wire::OrderingNotCarried { model, reason }
            }
            QueryError::TooLarge(message) => Wire::TooLarge { message },
            QueryError::NotOrderable { model, name, kind } => Wire::NotOrderable {
                model,
                name,
                field_kind: kind.to_string(),
            },
            QueryError::BadJson { model, what } => Wire::BadJson { model, what },
        };
        wire.serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<QueryError, D::Error> {
        let read = |r: Result<QueryError, String>| r.map_err(D::Error::custom);
        read(match Wire::deserialize(deserializer)? {
            Wire::Secret { model, field } => Ok(QueryError::Secret { model, field }),
            Wire::Sliced { message } => {
                known(&message, &SLICED, "the message").map(QueryError::Sliced)
            }
            Wire::UnknownField { model, name } => Ok(QueryError::UnknownField { model, name }),
            Wire::UnknownRelation { model, name } => {
                Ok(QueryError::UnknownRelation { model, name })
            }
            Wire::UnknownMember { model, name } => Ok(QueryError::UnknownMember { model, name }),
            Wire::OpNotForKind {
                model,
                name,
                op,
                field_kind,
            } => kind(&field_kind).map(|kind| QueryError::OpNotForKind {
                model,
                name,
                op,
                kind,
            }),
            Wire::BadValue {
                model,
                name,
                op,
                value,
                expected,
            } => Ok(QueryError::BadValue {
                model,
                name,
                op,
                value,
                expected,
            }),
            Wire::NullValue { model, name, op } => Ok(QueryError::NullValue { model, name, op }),
            Wire::Projected { model, name, srid } => {
                Ok(QueryError::Projected { model, name, srid })
            }
            Wire::NestedVia {
                model,
                relation,
                inner,
            } => Ok(QueryError::NestedVia {
                model,
                relation,
                inner,
            }),
            Wire::MemberAcrossRelation { model, relation } => {
                Ok(QueryError::MemberAcrossRelation { model, relation })
            }
            Wire::EmptyGroup { group } => {
                known(&group, &GROUPS, "the group").map(QueryError::EmptyGroup)
            }
            Wire::OrderingNotCarried { model, reason } => {
                Ok(QueryError::OrderingNotCarried { model, reason })
            }
            Wire::TooLarge { message } => Ok(QueryError::TooLarge(message)),
            Wire::NotOrderable {
                model,
                name,
                field_kind,
            } => kind(&field_kind).map(|kind| QueryError::NotOrderable { model, name, kind }),
            Wire::BadJson { model, what } => Ok(QueryError::BadJson { model, what }),
        })
    }
}
