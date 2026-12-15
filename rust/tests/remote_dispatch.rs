//! The server's side of an operation (feature `remote`): `dispatch_model` turns an `Op` on a model
//! into the typed `Store` call and its `Answer`, the same as the typed call; what does not read as
//! the model is refused naming only the request; secret fields neither leave nor enter.

#![cfg(feature = "remote")]

mod library;

use std::sync::atomic::{AtomicUsize, Ordering};

use django_orm_bridge::remote::protocol::{Answer, Op};
use django_orm_bridge::remote::{Dispatch, dispatch_model, not_dispatched};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Deleted, ExpressionMeta, FieldKind, FieldMeta, MemoryStore,
    ModelMeta, Query, QueryError, RawQuery, RelationKind, RelationMeta, Store, StoreError, Value,
};
use library::{Author, Book, book, row};
use serde_json::json;

fn raw(value: Value) -> RawQuery {
    serde_json::from_value(value).unwrap()
}

fn model() -> String {
    "library.Book".to_owned()
}

/// The typed answer as the wire carries it.
fn rows<M: serde::Serialize>(rows: &[M]) -> Answer {
    Answer::Rows(
        rows.iter()
            .map(|r| serde_json::to_value(r).unwrap())
            .collect(),
    )
}

fn one<M: serde::Serialize>(row: &M) -> Answer {
    Answer::Row(Some(serde_json::to_value(row).unwrap()))
}

#[tokio::test]
async fn each_op_answers_as_the_typed_call() {
    let (wire, typed) = (library::store(), library::store());
    let d = |op| dispatch_model::<Book, _>(&wire, op);

    // reads
    assert_eq!(
        d(Op::Get {
            model: model(),
            pk: json!(3)
        })
        .await
        .unwrap(),
        one(&typed.get::<Book>(3).await.unwrap().unwrap())
    );
    assert_eq!(
        d(Op::Get {
            model: model(),
            pk: json!(99)
        })
        .await
        .unwrap(),
        Answer::Row(None)
    );
    let query = Query::<Book>::all()
        .filter(book::TITLE.icontains("tea"))
        .unwrap()
        .order_by([book::PAGES.desc()])
        .unwrap();
    let json = serde_json::to_value(&query).unwrap();
    assert_eq!(
        d(Op::List {
            model: model(),
            query: raw(json.clone())
        })
        .await
        .unwrap(),
        rows(&typed.list(query.clone()).await.unwrap())
    );
    assert_eq!(
        d(Op::Count {
            model: model(),
            query: raw(json.clone())
        })
        .await
        .unwrap(),
        Answer::Count(typed.count(query.clone()).await.unwrap())
    );

    // writes, on both stores alike
    let new = json!({"author_id": 3, "title": "New", "pages": 10, "price": null});
    assert_eq!(
        d(Op::Insert {
            model: model(),
            new: new.clone()
        })
        .await
        .unwrap(),
        one(&typed.insert::<Book>(row(new)).await.unwrap())
    );
    let changes = json!({"title": "Changed"});
    assert_eq!(
        d(Op::Update {
            model: model(),
            pk: json!(1),
            changes: changes.clone()
        })
        .await
        .unwrap(),
        one(&typed.update::<Book>(1, row(changes.clone())).await.unwrap())
    );
    let saved = json!({"id": 2, "author_id": 2, "title": "Saved", "pages": 1, "price": "1.00"});
    assert_eq!(
        d(Op::Save {
            model: model(),
            row: saved.clone()
        })
        .await
        .unwrap(),
        one(&typed
            .save::<Book>(serde_json::from_value(saved).unwrap())
            .await
            .unwrap())
    );
    assert_eq!(
        d(Op::UpdateWhere {
            model: model(),
            query: raw(json.clone()),
            changes: json!({"pages": 7})
        })
        .await
        .unwrap(),
        Answer::Count(
            typed
                .update_where(query.clone(), row(json!({"pages": 7})))
                .await
                .unwrap()
        )
    );
    assert_eq!(
        d(Op::Delete {
            model: model(),
            pk: json!(2)
        })
        .await
        .unwrap(),
        Answer::Deleted(typed.delete::<Book>(2).await.unwrap())
    );
    let deleted = d(Op::DeleteWhere {
        model: model(),
        query: raw(json),
    })
    .await
    .unwrap();
    assert_eq!(
        deleted,
        Answer::Deleted(typed.delete_where(query).await.unwrap())
    );
    assert_ne!(deleted, Answer::Deleted(Deleted::default()));
    // the two stores hold the same rows after all of it
    assert_eq!(
        wire.rows_json("library.Book").unwrap(),
        typed.rows_json("library.Book").unwrap()
    );

    // an @expression member's values
    for s in [&wire, &typed] {
        s.load_expression_values::<Author>("book_count", [(1, json!(1)), (2, json!(2))])
            .unwrap();
    }
    assert_eq!(
        dispatch_model::<Author, _>(
            &wire,
            Op::ExpressionValues {
                model: "library.Author".into(),
                name: "book_count".into(),
                pks: vec![json!(2), json!(1)]
            }
        )
        .await
        .unwrap(),
        Answer::Values(
            typed
                .expression_values::<Author>("book_count", vec![2, 1])
                .await
                .unwrap()
                .into_iter()
                .map(|(pk, v)| (json!(pk), v))
                .collect()
        )
    );
}

// --- a model with a typed `New`, and one with a secret field --------------------------------------

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Shelf {
    id: i64,
    name: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NewShelf {
    name: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ShelfChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl BridgeModel for Shelf {
    type Pk = i64;
    type New = NewShelf;
    type Changes = ShelfChanges;
    const LABEL: &'static str = "rooms.Shelf";
    const TABLE: &'static str = "rooms_shelf";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("name", "name", FieldKind::Text, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[ExpressionMeta::new(
        "load",
        FieldKind::Int { bits: 64 },
        false,
    )];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

    fn pk(&self) -> i64 {
        self.id
    }
}

const TOKEN_FIELDS: &[FieldMeta] = &[
    FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
    FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
    FieldMeta::new("hash", "hash", FieldKind::Text, false).secret(),
];

/// As the generator writes a model with a secret field.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Token {
    id: i64,
    owner_id: i64,
    #[serde(
        skip_serializing_if = "django_orm_bridge::__private::secret_hidden",
        default
    )]
    hash: Option<String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct NewToken {
    owner_id: i64,
    #[serde(skip_serializing_if = "django_orm_bridge::__private::secret_hidden")]
    hash: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct TokenChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_id: Option<i64>,
    #[serde(
        default,
        skip_serializing_if = "django_orm_bridge::__private::secret_absent"
    )]
    hash: Option<String>,
}

impl BridgeModel for Token {
    type Pk = i64;
    type New = NewToken;
    type Changes = TokenChanges;
    const LABEL: &'static str = "keys.Token";
    const TABLE: &'static str = "keys_token";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = TOKEN_FIELDS;
    const RELATIONS: &'static [RelationMeta] = &[];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

    fn pk(&self) -> i64 {
        self.id
    }
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Owner {
    id: i64,
}

impl BridgeModel for Owner {
    type Pk = i64;
    type New = serde_json::Map<String, Value>;
    type Changes = serde_json::Map<String, Value>;
    const LABEL: &'static str = "keys.Owner";
    const TABLE: &'static str = "keys_owner";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[FieldMeta::new(
        "id",
        "id",
        FieldKind::Int { bits: 64 },
        false,
    )];
    const RELATIONS: &'static [RelationMeta] =
        &[
            RelationMeta::new("tokens", RelationKind::Reverse, "keys.Token", TOKEN_FIELDS)
                .on("id", "id", "owner_id", "owner_id")
                .target_table("keys_token"),
        ];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

    fn pk(&self) -> i64 {
        self.id
    }
}

static REGISTRY: &[ModelMeta] = &[
    <Shelf as BridgeModel>::META,
    <Token as BridgeModel>::META,
    <Owner as BridgeModel>::META,
];

const HASH: &str = "S3CR3THASH";

/// A store that counts its calls: a refusal must come before any.
struct Counting {
    inner: MemoryStore,
    calls: AtomicUsize,
}

impl Counting {
    fn new() -> Counting {
        let inner = MemoryStore::new(REGISTRY);
        inner
            .load_json("rooms.Shelf", [json!({"id": 1, "name": "top"})])
            .unwrap();
        inner.load_json("keys.Owner", [json!({"id": 1})]).unwrap();
        inner
            .load_json(
                "keys.Token",
                [json!({"id": 1, "owner_id": 1, "hash": HASH})],
            )
            .unwrap();
        inner.mark_all_complete().unwrap();
        Counting {
            inner,
            calls: AtomicUsize::new(0),
        }
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn call(&self) {
        self.calls.fetch_add(1, Ordering::SeqCst);
    }
}

impl Store for Counting {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.call();
        self.inner.get(pk).await
    }
    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.call();
        self.inner.list(query).await
    }
    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.call();
        self.inner.count(query).await
    }
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.call();
        self.inner.insert(new).await
    }
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        self.call();
        self.inner.update(pk, changes).await
    }
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.call();
        self.inner.save(row).await
    }
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.call();
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.call();
        self.inner.expression_values::<M>(name, pks).await
    }
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.call();
        self.inner.update_where(query, changes).await
    }
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.call();
        self.inner.delete_where(query).await
    }
}

/// The message of a refusal or query error, checked to quote no stored value.
fn text(error: &StoreError) -> String {
    let text = error.to_string();
    assert!(!text.contains(HASH) && !text.contains("top"), "{text}");
    text
}

#[tokio::test]
async fn what_does_not_read_as_the_model_is_refused_naming_only_the_request() {
    let store = Counting::new();
    let shelf = |op| dispatch_model::<Shelf, _>(&store, op);
    let label = || "rooms.Shelf".to_owned();

    // an insert whose JSON lacks a required field: a query error naming the field
    let err = shelf(Op::Insert {
        model: label(),
        new: json!({}),
    })
    .await
    .unwrap_err();
    assert!(
        matches!(&err, StoreError::Query(QueryError::BadJson { model, .. }) if model == "rooms.Shelf"),
        "{err:?}"
    );
    assert!(text(&err).contains("missing field `name`"), "{err}");
    // a field the model does not have
    let err = shelf(Op::Insert {
        model: label(),
        new: json!({"name": "a", "colour": "red"}),
    })
    .await
    .unwrap_err();
    assert!(text(&err).contains("colour"), "{err}");
    let err = shelf(Op::Update {
        model: label(),
        pk: json!(1),
        changes: json!({"name": 5}),
    })
    .await
    .unwrap_err();
    assert!(
        matches!(err, StoreError::Query(QueryError::BadJson { .. })),
        "{err:?}"
    );
    let err = shelf(Op::Save {
        model: label(),
        row: json!({"id": 1}),
    })
    .await
    .unwrap_err();
    assert!(text(&err).contains("missing field `name`"), "{err}");

    // a key of the wrong type: the kind of value, never the value
    let err = shelf(Op::Get {
        model: label(),
        pk: json!("s3cr3t-key"),
    })
    .await
    .unwrap_err();
    assert!(
        matches!(err, StoreError::Query(QueryError::BadJson { .. })),
        "{err:?}"
    );
    assert!(!text(&err).contains("s3cr3t-key"), "{err}");
    let err = shelf(Op::ExpressionValues {
        model: label(),
        name: "load".into(),
        pks: vec![json!(1.5)],
    })
    .await
    .unwrap_err();
    assert!(
        matches!(err, StoreError::Query(QueryError::BadJson { .. })),
        "{err:?}"
    );

    // an expression member the model does not have
    let err = shelf(Op::ExpressionValues {
        model: label(),
        name: "weight".into(),
        pks: vec![json!(1)],
    })
    .await
    .unwrap_err();
    assert_eq!(
        err,
        StoreError::Query(QueryError::UnknownMember {
            model: label(),
            name: "weight".into()
        })
    );
    // a query that does not fit the model
    let err = shelf(Op::List {
        model: label(),
        query: raw(json!({"filter": {"lookup": {"field": "isbn", "op": "exact", "value": 1}}})),
    })
    .await
    .unwrap_err();
    assert_eq!(
        err,
        StoreError::Query(QueryError::UnknownField {
            model: label(),
            name: "isbn".into()
        })
    );
    // an operation on another model than the dispatched one
    let err = shelf(Op::Get {
        model: "keys.Token".into(),
        pk: json!(1),
    })
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::Refused(_)), "{err:?}");
    assert_eq!(store.calls(), 0);

    // an unknown model, a reserved operation
    let nope = Op::Get {
        model: "shop.Nope".into(),
        pk: json!(1),
    };
    assert_eq!(
        not_dispatched(&nope),
        StoreError::Refused("unknown model shop.Nope".into())
    );
    for (op, name) in [
        (
            Op::Subscribe {
                model: "shop.Nope".into(),
                query: RawQuery::default(),
            },
            "subscribe",
        ),
        (Op::Unsubscribe { subscription: 1 }, "unsubscribe"),
    ] {
        assert_eq!(
            not_dispatched(&op),
            StoreError::Refused(format!("{name} is not in protocol 1"))
        );
    }
    let err = shelf(Op::Subscribe {
        model: label(),
        query: RawQuery::default(),
    })
    .await
    .unwrap_err();
    assert_eq!(
        err,
        StoreError::Refused("subscribe is not in protocol 1".into())
    );
    assert_eq!(store.calls(), 0);
}

#[tokio::test]
async fn a_secret_neither_leaves_nor_enters() {
    let store = Counting::new();
    let token = |op| dispatch_model::<Token, _>(&store, op);
    let owner = |op| dispatch_model::<Owner, _>(&store, op);
    let label = || "keys.Token".to_owned();
    let secret = |e: &StoreError| matches!(e, StoreError::Query(QueryError::Secret { model, field }) if model == "keys.Token" && field == "hash");

    // a query naming it: in a condition, an ordering, across a relation; before the store is called
    let on_hash = json!({"lookup": {"field": "hash", "op": "exact", "value": HASH}});
    for query in [
        json!({"filter": on_hash}),
        json!({"filter": {"not": on_hash}}),
        json!({"filter": {"or": [{"lookup": {"field": "id", "op": "gt", "value": 0}}, on_hash]}}),
        json!({"order": [{"field": {"name": "hash", "desc": false}}]}),
    ] {
        for op in [
            Op::List {
                model: label(),
                query: raw(query.clone()),
            },
            Op::Count {
                model: label(),
                query: raw(query.clone()),
            },
            Op::DeleteWhere {
                model: label(),
                query: raw(query.clone()),
            },
            Op::UpdateWhere {
                model: label(),
                query: raw(query.clone()),
                changes: json!({"owner_id": 1}),
            },
        ] {
            let err = token(op).await.unwrap_err();
            assert!(secret(&err), "{err:?}");
            text(&err);
        }
    }
    let across = raw(json!({"filter": {"via": {"relation": "tokens", "cond": on_hash}}}));
    for op in [
        Op::List {
            model: "keys.Owner".into(),
            query: across.clone(),
        },
        Op::Count {
            model: "keys.Owner".into(),
            query: across.clone(),
        },
    ] {
        let err = owner(op).await.unwrap_err();
        assert!(secret(&err), "{err:?}");
    }

    // a write carrying it, even as null
    for op in [
        Op::Insert {
            model: label(),
            new: json!({"owner_id": 1, "hash": HASH}),
        },
        Op::Update {
            model: label(),
            pk: json!(1),
            changes: json!({"hash": HASH}),
        },
        Op::Update {
            model: label(),
            pk: json!(1),
            changes: json!({"hash": null}),
        },
        Op::Save {
            model: label(),
            row: json!({"id": 1, "owner_id": 1, "hash": HASH}),
        },
        Op::UpdateWhere {
            model: label(),
            query: RawQuery::default(),
            changes: json!({"hash": HASH}),
        },
    ] {
        let err = token(op).await.unwrap_err();
        assert!(matches!(err, StoreError::Refused(_)), "{err:?}");
        assert!(text(&err).contains("keys.Token.hash"), "{err}");
    }
    assert_eq!(store.calls(), 0);

    // the rows answered have none
    let got = token(Op::Get {
        model: label(),
        pk: json!(1),
    })
    .await
    .unwrap();
    assert_eq!(got, Answer::Row(Some(json!({"id": 1, "owner_id": 1}))));
    let listed = token(Op::List {
        model: label(),
        query: RawQuery::default(),
    })
    .await
    .unwrap();
    assert_eq!(listed, Answer::Rows(vec![json!({"id": 1, "owner_id": 1})]));
    // a save without it keeps the stored one
    let saved = token(Op::Save {
        model: label(),
        row: json!({"id": 1, "owner_id": 1}),
    })
    .await
    .unwrap();
    assert_eq!(saved, Answer::Row(Some(json!({"id": 1, "owner_id": 1}))));
    let stored = store.inner.get::<Token>(1).await.unwrap().unwrap();
    assert_eq!(stored.hash.as_deref(), Some(HASH));
    assert!(!serde_json::to_string(&saved).unwrap().contains(HASH));
}

/// What the generator writes for a crate: a unit struct whose `dispatch` matches the label.
struct Models;

static MODELS: &[&ModelMeta] = &[&<Shelf as BridgeModel>::META, &<Token as BridgeModel>::META];

impl Dispatch for Models {
    async fn dispatch<S: Store>(&self, store: &S, op: Op) -> Result<Answer, StoreError> {
        let model = op.model().map(str::to_owned);
        match model.as_deref() {
            Some("rooms.Shelf") => dispatch_model::<Shelf, S>(store, op).await,
            Some("keys.Token") => dispatch_model::<Token, S>(store, op).await,
            _ => Err(not_dispatched(&op)),
        }
    }

    fn schema(&self) -> &'static str {
        "0123abcd"
    }

    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        MODELS.iter().copied().find(|m| m.label == label)
    }
}

/// A server generic over the dispatcher, its future spawned on a multi-threaded runtime.
async fn serve_one<D: Dispatch + 'static, S: Store + 'static>(
    dispatch: std::sync::Arc<D>,
    store: std::sync::Arc<S>,
    op: Op,
) -> Result<Answer, StoreError> {
    tokio::spawn(async move { dispatch.dispatch(&*store, op).await })
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dispatcher_serves_without_knowing_the_crate() {
    let models = std::sync::Arc::new(Models);
    let store = std::sync::Arc::new(Counting::new());
    assert_eq!(models.schema(), "0123abcd");
    assert_eq!(models.model("keys.Token").map(|m| m.pk), Some("id"));
    assert_eq!(models.model("keys.Nope"), None);
    let got = serve_one(
        models.clone(),
        store.clone(),
        Op::Get {
            model: "rooms.Shelf".into(),
            pk: json!(1),
        },
    )
    .await
    .unwrap();
    assert_eq!(got, Answer::Row(Some(json!({"id": 1, "name": "top"}))));
    let err = serve_one(
        models,
        store,
        Op::Get {
            model: "shop.Nope".into(),
            pk: json!(1),
        },
    )
    .await
    .unwrap_err();
    assert_eq!(err, StoreError::Refused("unknown model shop.Nope".into()));
}

/// serde reads a struct from a JSON array too, by position: a `New`, `Changes` or row must be an
/// object, or a secret could enter at its position without its key.
#[tokio::test]
async fn a_write_must_be_an_object() {
    let store = Counting::new();
    let token = |op| dispatch_model::<Token, _>(&store, op);
    let label = || "keys.Token".to_owned();
    for op in [
        Op::Insert {
            model: label(),
            new: json!([1, HASH]),
        },
        Op::Update {
            model: label(),
            pk: json!(1),
            changes: json!([null, HASH]),
        },
        Op::Save {
            model: label(),
            row: json!([1, 1, HASH]),
        },
        Op::UpdateWhere {
            model: label(),
            query: RawQuery::default(),
            changes: json!([1, HASH]),
        },
        Op::Insert {
            model: label(),
            new: json!(HASH),
        },
        Op::Update {
            model: label(),
            pk: json!(1),
            changes: json!(null),
        },
    ] {
        let err = token(op).await.unwrap_err();
        assert!(matches!(err, StoreError::Refused(_)), "{err:?}");
        assert!(text(&err).contains("a JSON object"), "{err}");
    }
    // a model without secrets too: one rule for every write
    let err = dispatch_model::<Shelf, _>(
        &store,
        Op::Insert {
            model: "rooms.Shelf".into(),
            new: json!(["a"]),
        },
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StoreError::Refused(_)), "{err:?}");
    assert_eq!(store.calls(), 0);
    let stored = store.inner.get::<Token>(1).await.unwrap().unwrap();
    assert_eq!(stored.hash.as_deref(), Some(HASH));
}
