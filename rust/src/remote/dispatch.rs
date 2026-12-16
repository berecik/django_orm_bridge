//! The server's side of an operation: [`dispatch_model`] turns an [`Op`] on one model into the
//! typed [`Store`] call and its [`Answer`]; a generated crate's `remote::dispatch` picks the model
//! by its label, and its unit struct `Models` implements [`Dispatch`], so a server is generic over
//! the dispatcher and needs no code per model.

use std::future::Future;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::protocol::{Answer, Op};
use crate::model::{BridgeModel, ModelMeta};
use crate::query::{Query, QueryError, RawQuery, Value};
use crate::store::{MaybeSend, MaybeSync, Store, StoreError, json_text};

/// The models of a generated crate, as a server needs them: the operation dispatched to the typed
/// call by the model's label, the schema hash the handshake compares, the metadata by label.
/// The generated crate's unit struct `Models` implements it (feature `remote` of that crate).
///
/// A generated `Models` implements [`Dispatch::visit`] (a `match` on the label, the visitor called
/// with that model's type); `dispatch` comes from it. Generic methods: the trait is used through a
/// type parameter (`D: Dispatch`), not as `dyn Dispatch`.
///
/// **It authorises nothing**: every operation a peer sends is carried out (a `save` of a user with
/// `is_superuser` set included). Permission checks are the server's: `serve` with a
/// [`super::Policy`].
pub trait Dispatch: MaybeSend + MaybeSync {
    /// The visitor called with the type of the model labelled `label`; given back when the crate
    /// has no such model.
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V>;

    /// The operation on the model it names, through `store`: [`dispatch_model`] for that model, or
    /// [`not_dispatched`] for an unknown label or a reserved operation.
    fn dispatch<'a, S: Store>(
        &'a self,
        store: &'a S,
        op: Op,
    ) -> impl Future<Output = Result<Answer, StoreError>> + MaybeSend + 'a {
        let label = op.model().unwrap_or_default().to_owned();
        let found = self.visit(&label, DispatchOp { store, op });
        async move {
            match found {
                Ok(answer) => answer.await,
                Err(DispatchOp { op, .. }) => Err(not_dispatched(&op)),
            }
        }
    }

    /// The schema hash of the crate (`SCHEMA_VERSION.hash`), which the handshake compares.
    fn schema(&self) -> &'static str;

    /// The metadata of the model labelled `label`, if the crate has it.
    fn model(&self, label: &str) -> Option<&'static ModelMeta>;

    /// The metadata of every model (a generated crate's `remote::models()`): what a delete can
    /// cascade into is read from it.
    fn models(&self) -> &'static [&'static ModelMeta];
}

/// Code generic over a model, run for the model a label names ([`Dispatch::visit`]): how a server
/// that knows only labels reaches the typed calls of each model.
pub trait ModelVisitor {
    /// What the visit gives (the same type for every model: a boxed future, say).
    type Output;

    /// The visit, with the model's type.
    fn visit<M: BridgeModel>(self) -> Self::Output;
}

/// A boxed future, `Send` except on `wasm32`: what a [`ModelVisitor`] that runs store calls gives.
#[cfg(not(target_arch = "wasm32"))]
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A boxed future, `Send` except on `wasm32`: what a [`ModelVisitor`] that runs store calls gives.
#[cfg(target_arch = "wasm32")]
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn Future<Output = T> + 'a>>;

struct DispatchOp<'a, S> {
    store: &'a S,
    op: Op,
}

impl<'a, S: Store> ModelVisitor for DispatchOp<'a, S> {
    type Output = BoxFuture<'a, Result<Answer, StoreError>>;

    fn visit<M: BridgeModel>(self) -> Self::Output {
        Box::pin(dispatch_model::<M, S>(self.store, self.op))
    }
}

/// Why an operation is not dispatched to any model: a reserved one (`"subscribe is not in protocol
/// 1"`), or one on a label the crate does not have (`"unknown model shop.Nope"`). Both
/// [`StoreError::Refused`], quoting only the request.
pub fn not_dispatched(op: &Op) -> StoreError {
    if let Err(reserved) = op.supported() {
        return reserved.into();
    }
    StoreError::Refused(format!("unknown model {}", op.model().unwrap_or("")))
}

/// What a value of the request does not read as (a key, a `New`, `Changes`, a row), naming the
/// field or the kind of value found, never the value.
fn bad<M: BridgeModel>(part: &str, error: &serde_json::Error) -> StoreError {
    QueryError::BadJson {
        model: M::LABEL.to_owned(),
        what: format!("{part}: {}", json_text(error)),
    }
    .into()
}

pub(crate) fn read<M: BridgeModel, T: DeserializeOwned>(
    part: &str,
    value: Value,
) -> Result<T, StoreError> {
    serde_json::from_value(value).map_err(|e| bad::<M>(part, &e))
}

/// A value of the answer in its JSON form: a secret field is not serialised.
fn written<M: BridgeModel, T: Serialize>(value: &T) -> Result<Value, StoreError> {
    serde_json::to_value(value).map_err(|e| crate::store::json_error(M::LABEL, &e))
}

/// The query of the request, checked against the model: a field, relation or member it does not
/// have, a value not of its kind, and every secret field (in a condition, across a relation, in an
/// ordering) refused.
fn query<M: BridgeModel>(raw: RawQuery) -> Result<Query<M>, StoreError> {
    Ok(raw.validate::<M>()?)
}

/// A `New`, `Changes` or row of the request, read as `T` from a JSON object only, refused when it
/// names a secret field (even as null): a secret never enters through a request (a row without
/// it keeps the stored one). A `null` for a field that is not nullable is refused too
/// ([`QueryError::BadJson`], naming the field), except where `null` means something: a key the
/// database assigns ([`crate::FieldMeta::generated`]) is asked for, and the JSON value `null` is a
/// value of a JSON field.
///
/// Only an object: serde reads a struct from an array too, by position, which would set a secret
/// without naming its key. The keys checked are the ones serde accepts: a generated struct names
/// each field by its Django name (`FieldMeta::name`, a `rename` to it where the Rust name
/// differs), with no `alias` and no `flatten`.
pub(crate) fn write_part<M: BridgeModel, T: DeserializeOwned>(
    part: &str,
    value: Value,
) -> Result<T, StoreError> {
    let Value::Object(map) = value else {
        return Err(StoreError::Refused(format!(
            "{}: {part} must be a JSON object, with the fields by name",
            M::LABEL
        )));
    };
    // a key the model does not have: refused, not dropped (a generated `New` does not refuse it)
    if let Some(unknown) = map
        .keys()
        .find(|k| !M::FIELDS.iter().any(|f| f.name == k.as_str()))
    {
        return Err(QueryError::BadJson {
            model: M::LABEL.to_owned(),
            what: format!("{part}: unknown field `{unknown}`"),
        }
        .into());
    }
    let named: Vec<&str> = M::FIELDS
        .iter()
        .filter(|f| f.secret && map.contains_key(f.name))
        .map(|f| f.name)
        .collect();
    if !named.is_empty() {
        return Err(StoreError::Refused(format!(
            "{}.{}: a secret field is not written through a remote request; write it in the service",
            M::LABEL,
            named.join(", ")
        )));
    }
    // `null` for a field that is not nullable: refused, never read as "not given" (a generated
    // `Changes` holds each field as an `Option`, and so do the fields of a `New` with a default:
    // serde would read the null as `None`, and the request would be answered `ok` with nothing
    // written). A typed client leaves a field it does not give out of the JSON form.
    if let Some(field) = M::FIELDS
        .iter()
        .find(|f| null_is_absent(f) && map.get(f.name).is_some_and(Value::is_null))
    {
        return Err(QueryError::BadJson {
            model: M::LABEL.to_owned(),
            what: format!("{part}: null for `{}`, which is not nullable", field.name),
        }
        .into());
    }
    read::<M, T>(part, Value::Object(map))
}

/// Whether a `null` for `field` in a write can only mean "no value", so that it is refused: the
/// field is not nullable and `null` is no value of its kind.
///
/// By kind, for a column that is NOT NULL:
/// - [`FieldKind::Json`]: **the JSON value `null` is a value** of a `JSONField()` (a row holds
///   `serde_json::Value::Null`, a typed client sends `"meta":null`, the database stores it): never
///   refused.
/// - [`FieldKind::Other`]: a class the project maps to a Rust type of its own, whose JSON form
///   this crate does not know (it may be `null`): never refused.
/// - a key the database assigns ([`FieldMeta::generated`]): `null` asks for the next one.
/// - every other kind (integers, floats, booleans, text, decimals, dates and times, UUIDs, bytes,
///   geometries, addresses, files): its JSON form is a number, a boolean, a string or an object,
///   never `null`. (A float that is not finite has no JSON form and is written as `null` by
///   `serde_json`: no value of the column, refused like any other `null`.)
fn null_is_absent(field: &crate::model::FieldMeta) -> bool {
    use crate::model::FieldKind;

    !field.nullable && !field.generated && !matches!(field.kind, FieldKind::Json | FieldKind::Other)
}

/// The operation on the model `M` through `store`, as its typed call ([`RawQuery::validate`],
/// `serde_json::from_value::<M::New>` ...), its result in the answer's JSON form.
///
/// - What does not read as the model (a key of another type, a `New` without a required field, a
///   key the model has no field of, checked against `M::FIELDS` since a generated `New` does not
///   refuse one, a `null` for a field that is not nullable, which a generated `Changes` would
///   read as "unchanged") is [`QueryError::BadJson`], naming the field or the kind of
///   value found, never the value; a query that does not fit, or an `@expression` member the model
///   does not have, its [`QueryError`]. Nothing reaches the store before it reads.
/// - Secret fields: a query naming one, a `New`, `Changes` or row naming one (even as null) are
///   refused before the store is called; the rows answered have none (they are not serialised).
/// - A reserved operation, or one on another model than `M`, is refused.
pub async fn dispatch_model<M: BridgeModel, S: Store>(
    store: &S,
    op: Op,
) -> Result<Answer, StoreError> {
    op.supported().map_err(StoreError::from)?;
    if op.model() != Some(M::LABEL) {
        return Err(StoreError::Refused(format!(
            "{} on {} was dispatched to {}",
            op.name(),
            op.model().unwrap_or(""),
            M::LABEL
        )));
    }
    let row = |row: M| written::<M, _>(&row);
    match op {
        Op::Get { pk, .. } => {
            let pk = read::<M, M::Pk>("the key", pk)?;
            let found = store.get::<M>(pk).await?;
            Ok(Answer::Row(found.map(row).transpose()?))
        }
        Op::List { query: q, .. } => {
            let rows = store.list(query::<M>(q)?).await?;
            Ok(Answer::Rows(
                rows.into_iter().map(row).collect::<Result<_, _>>()?,
            ))
        }
        Op::Count { query: q, .. } => Ok(Answer::Count(store.count(query::<M>(q)?).await?)),
        Op::Insert { new, .. } => {
            let new = write_part::<M, M::New>("New", new)?;
            Ok(Answer::Row(Some(row(store.insert::<M>(new).await?)?)))
        }
        Op::Update { pk, changes, .. } => {
            let pk = read::<M, M::Pk>("the key", pk)?;
            let changes = write_part::<M, M::Changes>("Changes", changes)?;
            Ok(Answer::Row(Some(row(store
                .update::<M>(pk, changes)
                .await?)?)))
        }
        Op::Save { row: saved, .. } => {
            let saved = write_part::<M, M>("the row", saved)?;
            Ok(Answer::Row(Some(row(store.save(saved).await?)?)))
        }
        Op::Delete { pk, .. } => {
            let pk = read::<M, M::Pk>("the key", pk)?;
            Ok(Answer::Deleted(store.delete::<M>(pk).await?))
        }
        Op::UpdateWhere {
            query: q, changes, ..
        } => {
            let q = query::<M>(q)?;
            let changes = write_part::<M, M::Changes>("Changes", changes)?;
            Ok(Answer::Count(store.update_where(q, changes).await?))
        }
        Op::DeleteWhere { query: q, .. } => {
            Ok(Answer::Deleted(store.delete_where(query::<M>(q)?).await?))
        }
        Op::ExpressionValues { name, pks, .. } => {
            match M::EXPRESSIONS.iter().find(|e| e.name == name) {
                None => {
                    return Err(QueryError::UnknownMember {
                        model: M::LABEL.to_owned(),
                        name,
                    }
                    .into());
                }
                Some(meta) if meta.secret => {
                    return Err(QueryError::Secret {
                        model: M::LABEL.to_owned(),
                        field: name,
                    }
                    .into());
                }
                Some(_) => {}
            }
            if pks.len() > crate::query::MAX_IN {
                return Err(QueryError::TooLarge(format!(
                    "more than {} keys in expression_values",
                    crate::query::MAX_IN
                ))
                .into());
            }
            let pks = pks
                .into_iter()
                .map(|pk| read::<M, M::Pk>("a key", pk))
                .collect::<Result<Vec<_>, _>>()?;
            let values = store.expression_values::<M>(&name, pks).await?;
            Ok(Answer::Values(
                values
                    .into_iter()
                    .map(|(pk, value)| Ok((written::<M, _>(&pk)?, value)))
                    .collect::<Result<_, StoreError>>()?,
            ))
        }
        // `supported` refused them above
        Op::Subscribe { .. } | Op::Unsubscribe { .. } => Err(not_dispatched(&op)),
    }
}
