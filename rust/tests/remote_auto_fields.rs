//! 0.5.1 (J): a `save` of a row read before another update, on a model whose `auto_now` /
//! `auto_now_add` fields the policy makes read-only. The row carries the value of `updated` it
//! was read with, which is no longer the stored one: 0.5.0 refused the save,
//! `"todos.Todo.updated: not allowed"`. A read-only field the store sets itself
//! ([`FieldMeta::auto_now`], [`FieldMeta::auto_now_add`]) is now ignored on a `save` onto a stored
//! row: whatever the row says, the stored value is what the store is given (and an `auto_now` one
//! the store then sets, where it has a clock).
//!
//! The protection 0.5.0 gave stays: accept or refuse must not tell a caller the stored value of a
//! read-only field. For a field the store sets, the answer no longer depends on the value at all
//! (every value is accepted and none is written), so there is nothing to tell; for every other
//! read-only field nothing changed (compared with the stored value on a row the caller may read,
//! refused whatever the value on one it may not). The last test holds both.

#![cfg(feature = "remote")]

use std::sync::Arc;

use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Field, FieldKind, FieldMeta, MemoryStore, ModelMeta, Q,
    RelationMeta, Store, StoreError,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Todo {
    id: i64,
    owner_id: i64,
    title: String,
    /// `auto_now_add`
    created: String,
    /// `auto_now`
    updated: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct NewTodo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    owner_id: i64,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TodoChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    updated: Option<String>,
}

impl BridgeModel for Todo {
    type Pk = i64;
    type New = NewTodo;
    type Changes = TodoChanges;
    const LABEL: &'static str = "todos.Todo";
    const TABLE: &'static str = "todos_todo";
    const PK: &'static str = "id";
    // as the generator writes the metadata of `DateTimeField(auto_now_add=True)` and
    // `DateTimeField(auto_now=True)` (text here: the in-memory store has no clock)
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("title", "title", FieldKind::Text, false),
        FieldMeta::new("created", "created", FieldKind::Text, false).auto_now_add(),
        FieldMeta::new("updated", "updated", FieldKind::Text, false).auto_now(),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
    fn pk(&self) -> i64 {
        self.id
    }
}

const OWNER_ID: Field<Todo, i64> = Field::new("owner_id");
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

struct User {
    id: i64,
}

fn refused(what: &str) -> StoreError {
    StoreError::Refused(format!("{what}: not allowed"))
}

fn store() -> Arc<MemoryStore> {
    let store = MemoryStore::new(REGISTRY);
    store
        .load_json(
            "todos.Todo",
            [serde_json::json!({
                "id": 1, "owner_id": 7, "title": "milk", "created": "day 1", "updated": "day 1"
            })],
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    Arc::new(store)
}

async fn client(store: Arc<MemoryStore>, policy: Policy<User>, user: i64) -> RemoteStore {
    let (near, far) = loopback();
    tokio::spawn(async move {
        serve(
            far,
            &*store,
            &Todos,
            &policy,
            User { id: user },
            Limits::default(),
        )
        .await
    });
    let (remote, driver) = RemoteStore::connect(near, "todos").await.unwrap();
    tokio::spawn(driver);
    remote
}

/// A user's own todos; the owner and the two timestamps are the server's.
fn own() -> Policy<User> {
    Policy::deny_all()
        .read::<Todo, _>(|u: &User| Some(OWNER_ID.exact(u.id)))
        .insert::<Todo, _>(|u: &User| Some(OWNER_ID.exact(u.id)))
        .update::<Todo, _>(|u: &User| Some(OWNER_ID.exact(u.id)))
        .set_on_insert(OWNER_ID, |u: &User| u.id)
        .readonly_fields::<Todo>(["created", "updated"])
}

#[test]
fn the_metadata_says_which_fields_the_store_sets() {
    let field = |name| Todo::field_meta(name).unwrap();
    assert!(field("updated").auto_now && !field("updated").auto_now_add);
    assert!(field("created").auto_now_add && !field("created").auto_now);
    assert!(!field("title").auto_now && !field("title").auto_now_add);
    // a field written as 0.5.0 generated it says neither
    let plain = FieldMeta::new("updated", "updated", FieldKind::DateTime, false);
    assert!(!plain.auto_now && !plain.auto_now_add);
}

#[tokio::test]
async fn a_stale_row_is_saved_and_its_auto_fields_are_the_stores() {
    let store = store();
    let remote = client(store.clone(), own(), 7).await;
    // read, then another writer changes the row: the stored `updated` moves on
    let mut mine: Todo = remote.get::<Todo>(1).await.unwrap().unwrap();
    assert_eq!(mine.updated, "day 1");
    let theirs = TodoChanges {
        title: Some("oat milk".into()),
        updated: Some("day 2".into()),
        ..TodoChanges::default()
    };
    store.update::<Todo>(1, theirs).await.unwrap();
    // the first copy saved: its `updated` is the one read, no longer the stored one
    mine.title = "two litres of milk".into();
    let saved = remote.save(mine.clone()).await;
    let expected = Todo {
        title: "two litres of milk".into(),
        // not the stale value: the store's (the in-memory store has no clock and keeps it)
        updated: "day 2".into(),
        ..mine.clone()
    };
    assert_eq!(saved, Ok(expected.clone()));
    assert_eq!(store.get::<Todo>(1).await.unwrap(), Some(expected.clone()));
    // a value of the caller's own for either field is ignored as well: never written
    let forged = Todo {
        created: "day 0".into(),
        updated: "day 99".into(),
        ..mine.clone()
    };
    assert_eq!(remote.save(forged).await, Ok(expected.clone()));
    assert_eq!(store.get::<Todo>(1).await.unwrap(), Some(expected.clone()));
    // another fixed field is still compared with the stored value
    let moved = Todo {
        owner_id: 8,
        ..mine.clone()
    };
    assert_eq!(
        remote.save(moved).await,
        Err(refused("todos.Todo.owner_id"))
    );
    // and naming an auto field in `Changes` is a deliberate write of it: refused as before
    let named = TodoChanges {
        updated: Some("day 99".into()),
        ..TodoChanges::default()
    };
    assert_eq!(
        remote.update::<Todo>(1, named).await,
        Err(refused("todos.Todo.updated"))
    );
    assert_eq!(store.get::<Todo>(1).await.unwrap(), Some(expected));
}

/// The fields as 0.5.0 generated their metadata (no `auto_now`): nothing changes for such a crate.
mod as_generated_by_0_5_0 {
    use super::*;

    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Old(pub Todo);

    impl BridgeModel for Old {
        type Pk = i64;
        type New = NewTodo;
        type Changes = TodoChanges;
        const LABEL: &'static str = "todos.Todo";
        const TABLE: &'static str = "todos_todo";
        const PK: &'static str = "id";
        const FIELDS: &'static [FieldMeta] = &[
            FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
            FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
            FieldMeta::new("title", "title", FieldKind::Text, false),
            FieldMeta::new("created", "created", FieldKind::Text, false),
            FieldMeta::new("updated", "updated", FieldKind::Text, false),
        ];
        const RELATIONS: &'static [RelationMeta] = &[];
        const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
        fn pk(&self) -> i64 {
            self.0.id
        }
    }

    pub static REGISTRY: &[ModelMeta] = &[Old::META];
    pub static MODELS: &[&ModelMeta] = &[&Old::META];

    pub struct Olds;

    impl Dispatch for Olds {
        fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
            match label {
                "todos.Todo" => Ok(visitor.visit::<Old>()),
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
}

#[tokio::test]
async fn a_crate_generated_by_0_5_0_behaves_as_before() {
    use as_generated_by_0_5_0::{Old, Olds, REGISTRY};

    let store = MemoryStore::new(REGISTRY);
    store
        .load_json(
            "todos.Todo",
            [serde_json::json!({
                "id": 1, "owner_id": 7, "title": "milk", "created": "day 1", "updated": "day 2"
            })],
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    let store = Arc::new(store);
    let (near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        let policy = Policy::<()>::deny_all()
            .read::<Old, _>(|_| Some(Q::all()))
            .update::<Old, _>(|_| Some(Q::all()))
            .readonly_fields::<Old>(["created", "updated"]);
        serve(far, &*served, &Olds, &policy, (), Limits::default()).await
    });
    let (remote, driver) = RemoteStore::connect(near, "todos").await.unwrap();
    tokio::spawn(driver);
    let mut row: Old = remote.get::<Old>(1).await.unwrap().unwrap();
    row.0.updated = "day 1".into();
    assert_eq!(remote.save(row).await, Err(refused("todos.Todo.updated")));
}

/// The oracle 0.5.0 closed stays closed. A caller who may update every todo but read none:
/// - a field the store sets: every value is answered alike (written, not shown) and none is
///   written, so the answer says nothing of the stored value;
/// - any other read-only field: refused whatever the value, as in 0.5.0.
#[tokio::test]
async fn accept_or_refuse_tells_nothing_of_a_stored_value() {
    let store = store();
    let blind = |fixed: &'static [&'static str]| {
        Policy::deny_all()
            .update::<Todo, _>(|_: &User| Some(Q::all()))
            .readonly_fields::<Todo>(fixed.iter().copied())
    };
    let remote = client(store.clone(), blind(&["created", "updated"]), 8).await;
    let stored = store.get::<Todo>(1).await.unwrap().unwrap();
    let row = |created: &str, updated: &str, owner_id: i64| Todo {
        id: 1,
        owner_id,
        title: "milk".into(),
        created: created.into(),
        updated: updated.into(),
    };
    // the stored values and wrong ones: the same answer, and the stored row as it was
    let mut answers = Vec::new();
    for (created, updated) in [
        ("day 1", "day 1"),
        ("day 1", "wrong"),
        ("wrong", "day 1"),
        ("wrong", "wrong"),
    ] {
        answers.push(remote.save(row(created, updated, 7)).await);
        assert_eq!(store.get::<Todo>(1).await.unwrap(), Some(stored.clone()));
    }
    assert!(answers.windows(2).all(|w| w[0] == w[1]), "{answers:?}");
    assert_eq!(
        answers[0],
        Err(StoreError::NotShown {
            model: "todos.Todo".into()
        })
    );
    // a read-only field the store does not set: refused, its stored value (7) and another alike
    let remote = client(store.clone(), blind(&["owner_id", "created", "updated"]), 8).await;
    let mut answers = Vec::new();
    for owner in [7, 9] {
        answers.push(remote.save(row("day 1", "day 1", owner)).await);
    }
    assert_eq!(
        answers,
        [
            Err(refused("todos.Todo.owner_id")),
            Err(refused("todos.Todo.owner_id"))
        ]
    );
    assert_eq!(store.get::<Todo>(1).await.unwrap(), Some(stored.clone()));

    // a caller who may read the row learns nothing either: it reads the value anyway, and a
    // wrong value of a field the store sets is answered as the right one
    let reader = client(store.clone(), own(), 7).await;
    let right = reader.save(row("day 1", "day 1", 7)).await;
    let wrong = reader.save(row("wrong", "wrong", 7)).await;
    assert_eq!(right, Ok(stored.clone()));
    assert_eq!(wrong, right);
}
