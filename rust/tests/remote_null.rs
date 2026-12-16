//! 0.5.1 (B): `null` for a field that is not nullable, in the changes of an `update` or an
//! `update_where`, in the values of an `insert` or in the row of a `save`, is refused
//! ([`QueryError::BadJson`], naming the model and the field), by the dispatcher and by `serve`
//! under a policy, and nothing is written. Before, a generated `Changes` (and the optional fields
//! of a `New`) read `null` as "not given": the request was answered `ok`, the row unchanged.
//!
//! A typed client never sends one (a field not given is left out of the JSON form), so nothing a
//! 0.5.0 `RemoteStore` sends is refused: the last test holds its requests.

#![cfg(feature = "remote")]

use std::sync::Arc;

use django_orm_bridge::remote::protocol::{Answer, Hello, Op, Request, Response, WireError};
use django_orm_bridge::remote::transport::{Loopback, Transport, loopback};
use django_orm_bridge::remote::{
    Dispatch, Limits, ModelVisitor, Policy, RemoteStore, dispatch_model, serve,
};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Field, FieldKind, FieldMeta, MemoryStore, ModelMeta, Q, Query,
    QueryError, RelationMeta, Store, StoreError,
};
use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Todo {
    id: i64,
    list_id: i64,
    title: String,
    done: bool,
    note: Option<String>,
    /// A `JSONField()`: not nullable, and the JSON value `null` is one of its values.
    meta: serde_json::Value,
}

/// As the generator writes it: a field with a default is optional, and left out when not given.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct NewTodo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    list_id: i64,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    meta: Option<serde_json::Value>,
}

/// As the generator writes it: every field optional, a nullable one `Option<Option<T>>`.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    list_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    done: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        serialize_with = "note_ser",
        deserialize_with = "note_de"
    )]
    note: Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    meta: Option<serde_json::Value>,
}

fn note_ser<S: serde::Serializer>(value: &Option<Option<String>>, s: S) -> Result<S::Ok, S::Error> {
    match value {
        Some(inner) => serde::Serialize::serialize(inner, s),
        None => s.serialize_none(),
    }
}

fn note_de<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    serde::Deserialize::deserialize(d).map(Some)
}

impl BridgeModel for Todo {
    type Pk = i64;
    type New = NewTodo;
    type Changes = TodoChanges;
    const LABEL: &'static str = "todos.Todo";
    const TABLE: &'static str = "todos_todo";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false).generated(),
        FieldMeta::new("list_id", "list_id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("title", "title", FieldKind::Text, false),
        FieldMeta::new("done", "done", FieldKind::Bool, false),
        FieldMeta::new("note", "note", FieldKind::Text, true),
        FieldMeta::new("meta", "meta", FieldKind::Json, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
    fn pk(&self) -> i64 {
        self.id
    }
}

const TITLE: Field<Todo, String> = Field::new("title");
static REGISTRY: &[ModelMeta] = &[Todo::META];
static MODELS: &[&ModelMeta] = &[&Todo::META];

struct Todos;

impl Dispatch for Todos {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        match label {
            "todos.Todo" => Ok(visitor.visit::<Todo>()),
            _ => Err(visitor),
        }
    }
    fn schema(&self) -> &'static str {
        "todos"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        MODELS
    }
}

fn stored() -> Value {
    json!({"id": 1, "list_id": 3, "title": "milk", "done": false, "note": "two litres",
           "meta": {"a": 1}})
}

fn store() -> Arc<MemoryStore> {
    let store = MemoryStore::new(REGISTRY);
    store.load_json("todos.Todo", [stored()]).unwrap();
    store.mark_all_complete().unwrap();
    Arc::new(store)
}

/// A raw peer of a server on `store`, greeted: what a client that is not this crate's can send.
async fn peer(store: Arc<MemoryStore>) -> Loopback {
    let (mut near, far) = loopback();
    tokio::spawn(async move {
        let policy = Policy::<()>::deny_all()
            .read::<Todo, _>(|_| Some(Q::all()))
            .insert::<Todo, _>(|_| Some(Q::all()))
            .update::<Todo, _>(|_| Some(Q::all()));
        serve(far, &*store, &Todos, &policy, (), Limits::default()).await
    });
    let hello = Hello {
        protocol: 1,
        schema: "todos".into(),
    };
    near.send(serde_json::to_string(&hello).unwrap())
        .await
        .unwrap();
    near.recv().await.unwrap().expect("the welcome");
    near
}

async fn ask(peer: &mut Loopback, frame: Value) -> Result<Answer, WireError> {
    peer.send(frame.to_string()).await.unwrap();
    let answer = peer.recv().await.unwrap().expect("an answer");
    serde_json::from_str::<Response>(&answer).unwrap().result
}

/// The refusal of a `null` for `field` in `part`, as it crosses the wire and as a store error.
fn null_for(part: &str, field: &str) -> QueryError {
    QueryError::BadJson {
        model: "todos.Todo".to_owned(),
        what: format!("{part}: null for `{field}`, which is not nullable"),
    }
}

fn op(frame: &Value) -> Op {
    serde_json::from_value::<Request>(frame.clone()).unwrap().op
}

/// The requests that carry a `null` for a field that is not nullable: the part, the field, the
/// frame.
fn refused_frames() -> Vec<(&'static str, &'static str, Value)> {
    let mut frames = Vec::new();
    for field in ["title", "list_id", "done"] {
        frames.push((
            "Changes",
            field,
            json!({"id": 1, "op": "update", "model": "todos.Todo", "pk": 1, "changes": {field: null}}),
        ));
        frames.push((
            "Changes",
            field,
            json!({"id": 1, "op": "update_where", "model": "todos.Todo", "query": {},
                   "changes": {"note": "x", field: null}}),
        ));
    }
    // an insert: a required field, a field with a default, the key
    frames.push((
        "New",
        "title",
        json!({"id": 1, "op": "insert", "model": "todos.Todo", "new": {"list_id": 3, "title": null}}),
    ));
    frames.push((
        "New",
        "done",
        json!({"id": 1, "op": "insert", "model": "todos.Todo",
               "new": {"list_id": 3, "title": "eggs", "done": null}}),
    ));
    // a save: the row
    frames.push((
        "the row",
        "done",
        json!({"id": 1, "op": "save", "model": "todos.Todo",
               "row": {"id": 1, "list_id": 3, "title": "milk", "done": null, "note": null,
                       "meta": {}}}),
    ));
    frames
}

async fn rows(store: &MemoryStore) -> Vec<Value> {
    let rows: Vec<Todo> = store.list(Query::<Todo>::all()).await.unwrap();
    rows.iter()
        .map(|r| serde_json::to_value(r).unwrap())
        .collect()
}

#[tokio::test]
async fn serve_refuses_a_null_for_a_field_that_is_not_nullable() {
    let store = store();
    let mut peer = peer(store.clone()).await;
    for (part, field, frame) in refused_frames() {
        let answer = ask(&mut peer, frame.clone()).await;
        assert_eq!(
            answer,
            Err(WireError::Query {
                error: null_for(part, field)
            }),
            "{frame}"
        );
        assert_eq!(rows(&store).await, [stored()], "nothing written: {frame}");
    }
    // the text names the model and the field, never a value
    assert_eq!(
        StoreError::from(null_for("Changes", "title")).to_string(),
        "todos.Todo: Changes: null for `title`, which is not nullable"
    );
    // a nullable field is set NULL by a null, as before
    let answer = ask(
        &mut peer,
        json!({"id": 2, "op": "update", "model": "todos.Todo", "pk": 1, "changes": {"note": null}}),
    )
    .await
    .unwrap();
    let mut cleared = stored();
    cleared["note"] = Value::Null;
    assert_eq!(answer, Answer::Row(Some(cleared.clone())));
    let answer = ask(
        &mut peer,
        json!({"id": 3, "op": "update_where", "model": "todos.Todo", "query": {},
               "changes": {"note": null, "done": true}}),
    )
    .await
    .unwrap();
    assert_eq!(answer, Answer::Count(1));
    cleared["done"] = json!(true);
    assert_eq!(rows(&store).await, [cleared.clone()]);
    // null for a key the database assigns asks for the next one, as before
    let answer = ask(
        &mut peer,
        json!({"id": 4, "op": "insert", "model": "todos.Todo",
               "new": {"id": null, "list_id": 3, "title": "eggs", "done": false, "meta": []}}),
    )
    .await
    .unwrap();
    let made = json!({"id": 2, "list_id": 3, "title": "eggs", "done": false, "note": null,
                      "meta": []});
    assert_eq!(answer, Answer::Row(Some(made.clone())));
    assert_eq!(rows(&store).await, [cleared, made]);
}

/// A read-only field is the store's on an insert: the policy takes a null for it as "left out"
/// (0.5.0's rule, kept), in an `insert` and in a `save` that inserts; so the request reaches the
/// store without the field, whose answer it is (the in-memory store applies no default).
#[tokio::test]
async fn a_null_for_a_read_only_field_on_an_insert_is_still_left_out() {
    let store = store();
    let (mut near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        let policy = Policy::<()>::deny_all()
            .read::<Todo, _>(|_| Some(Q::all()))
            .insert::<Todo, _>(|_| Some(Q::all()))
            .update::<Todo, _>(|_| Some(Q::all()))
            .client_keys::<Todo>()
            .readonly_fields::<Todo>(["done"]);
        serve(far, &*served, &Todos, &policy, (), Limits::default()).await
    });
    let hello = Hello {
        protocol: 1,
        schema: "todos".into(),
    };
    near.send(serde_json::to_string(&hello).unwrap())
        .await
        .unwrap();
    near.recv().await.unwrap().expect("the welcome");
    let the_stores = Err(WireError::Refused {
        message: "todos.Todo.done: no value given, and the in-memory store applies no default"
            .to_owned(),
    });
    let answer = ask(
        &mut near,
        json!({"id": 1, "op": "insert", "model": "todos.Todo",
               "new": {"list_id": 3, "title": "eggs", "done": null}}),
    )
    .await;
    assert_eq!(answer, the_stores);
    let answer = ask(
        &mut near,
        json!({"id": 2, "op": "save", "model": "todos.Todo",
               "row": {"id": 9, "list_id": 3, "title": "eggs", "done": null, "note": null,
                       "meta": {}}}),
    )
    .await;
    // the row of a save must read as the model, on 0.5.0 as now: not nullable, so not a row
    assert!(
        matches!(
            &answer,
            Err(WireError::Query {
                error: QueryError::BadJson { .. }
            })
        ),
        "{answer:?}"
    );
}

#[tokio::test]
async fn the_dispatcher_refuses_it_too() {
    let store = store();
    for (part, field, frame) in refused_frames() {
        let answer = dispatch_model::<Todo, _>(&*store, op(&frame)).await;
        assert_eq!(answer, Err(null_for(part, field).into()), "{frame}");
        let answer = Todos.dispatch(&*store, op(&frame)).await;
        assert_eq!(answer, Err(null_for(part, field).into()), "{frame}");
        assert_eq!(rows(&store).await, [stored()], "nothing written: {frame}");
    }
}

/// A typed client leaves a field not given out of the JSON form: nothing it sends holds such a
/// `null`, so nothing a 0.5.0 client sends is refused by a 0.5.1 service.
#[tokio::test]
async fn a_typed_client_never_sends_one() {
    let store = store();
    let (near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        let policy = Policy::<()>::allow_all(&Todos, MODELS);
        serve(far, &*served, &Todos, &policy, (), Limits::default()).await
    });
    let (remote, driver) = RemoteStore::connect(near, "todos").await.unwrap();
    tokio::spawn(driver);
    // the key and the nullable field not given: neither is in the request (the in-memory store
    // applies no default, so `done` is given)
    let new = NewTodo {
        id: None,
        list_id: 3,
        title: "eggs".into(),
        done: Some(false),
        note: None,
        meta: Some(json!({})),
    };
    assert!(
        !serde_json::to_string(&new).unwrap().contains("null"),
        "a field not given is left out"
    );
    let made = remote.insert::<Todo>(new).await.unwrap();
    assert_eq!((made.title.as_str(), made.done), ("eggs", false));
    // changes: one field; then a nullable one set NULL
    let changes = TodoChanges {
        title: Some("six eggs".into()),
        ..TodoChanges::default()
    };
    assert_eq!(
        serde_json::to_string(&changes).unwrap(),
        r#"{"title":"six eggs"}"#
    );
    let changed = remote.update::<Todo>(made.id, changes).await.unwrap();
    assert_eq!(changed.title, "six eggs");
    let clear = TodoChanges {
        note: Some(None),
        ..TodoChanges::default()
    };
    let n = remote
        .update_where(
            Query::<Todo>::all().filter(TITLE.exact("milk")).unwrap(),
            clear,
        )
        .await
        .unwrap();
    assert_eq!(n, 1);
    // a save: the whole row, its nullable field null
    let mut row: Todo = remote.get::<Todo>(1).await.unwrap().unwrap();
    assert_eq!(row.note, None);
    row.done = true;
    assert!(remote.save(row).await.unwrap().done);
}

/// The frame a typed 0.5.0 `RemoteStore` sends for `save` of the row 1 read from the service when
/// its JSON field holds the JSON value `null` (the published crate's text: a row's keys in
/// alphabetical order, the request's `id` first). 0.5.0 answered it `ok`.
const SAVE_OF_A_ROW_WHOSE_JSON_IS_NULL: &str = r#"{"id":2,"op":"save","model":"todos.Todo","row":{"done":false,"id":1,"list_id":3,"meta":null,"note":"two litres","title":"milk"}}"#;

/// The JSON value `null` of a `JSONField()` that is not nullable is a value, not an absent one:
/// a typed client sends it (`"meta":null`), 0.5.0 accepted it, and so does 0.5.1. (The first
/// 0.5.1 refused it with every other null: a row read from the service could not be saved back.)
#[tokio::test]
async fn the_json_value_null_of_a_json_field_is_a_value() {
    let store = MemoryStore::new(REGISTRY);
    let mut held = stored();
    held["meta"] = Value::Null;
    store.load_json("todos.Todo", [held.clone()]).unwrap();
    store.mark_all_complete().unwrap();
    let store = Arc::new(store);

    // what a 0.5.0 client sends, to the letter
    let mut raw = peer(store.clone()).await;
    let fixture: Value = serde_json::from_str(SAVE_OF_A_ROW_WHOSE_JSON_IS_NULL).unwrap();
    raw.send(SAVE_OF_A_ROW_WHOSE_JSON_IS_NULL.to_owned())
        .await
        .unwrap();
    let answer = raw.recv().await.unwrap().expect("an answer");
    assert_eq!(
        serde_json::from_str::<Response>(&answer).unwrap(),
        Response {
            id: 2,
            result: Ok(Answer::Row(Some(held.clone())))
        }
    );

    // and through the typed client: the row read, saved back unchanged, reads back the same
    let (near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        let policy = Policy::<()>::allow_all(&Todos, MODELS);
        serve(far, &*served, &Todos, &policy, (), Limits::default()).await
    });
    let (remote, driver) = RemoteStore::connect(near, "todos").await.unwrap();
    tokio::spawn(driver);
    let row: Todo = remote.get::<Todo>(1).await.unwrap().unwrap();
    assert_eq!(row.meta, Value::Null);
    // the request it makes is the fixture's
    let sent = Request {
        id: 2,
        op: Op::Save {
            model: "todos.Todo".to_owned(),
            row: serde_json::to_value(&row).unwrap(),
        },
    };
    assert_eq!(serde_json::to_value(&sent).unwrap(), fixture);
    assert_eq!(remote.save(row.clone()).await, Ok(row.clone()));
    assert_eq!(remote.get::<Todo>(1).await.unwrap(), Some(row.clone()));
    assert_eq!(rows(&store).await, [held.clone()]);

    // a row whose JSON was something else, saved with the JSON null: stored
    let other = Todo {
        id: 5,
        meta: json!({"a": 1}),
        ..row.clone()
    };
    store
        .load_json("todos.Todo", [serde_json::to_value(&other).unwrap()])
        .unwrap();
    let nulled = Todo {
        meta: Value::Null,
        ..other.clone()
    };
    assert_eq!(remote.save(nulled.clone()).await, Ok(nulled.clone()));
    assert_eq!(store.get::<Todo>(5).await.unwrap(), Some(nulled.clone()));

    // in `Changes` and in `New` the generated types read a null as "not given", as in 0.5.0: the
    // request is not refused; the update changes nothing, and the insert is the store's to answer
    let changes = TodoChanges {
        meta: Some(Value::Null),
        ..TodoChanges::default()
    };
    assert_eq!(serde_json::to_string(&changes).unwrap(), r#"{"meta":null}"#);
    assert_eq!(remote.update::<Todo>(1, changes.clone()).await, Ok(row));
    let all = Query::<Todo>::all();
    assert_eq!(remote.update_where(all, changes).await, Ok(0));
    let new = NewTodo {
        id: None,
        list_id: 3,
        title: "eggs".into(),
        done: Some(false),
        note: None,
        meta: Some(Value::Null),
    };
    assert_eq!(
        remote.insert::<Todo>(new).await,
        Err(StoreError::Refused(
            "todos.Todo.meta: no value given, and the in-memory store applies no default".into()
        ))
    );
}
