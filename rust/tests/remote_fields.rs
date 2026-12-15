//! Fields the server owns, through a typed `RemoteStore` (feature `remote`), on a model whose `New`
//! holds them plainly (a required `owner_id`, as a generated `New` holds a NOT NULL field without a
//! default): `set_on_insert` forces the value on an insert (never refused); a read-only field (and
//! a field set on insert) may be sent unchanged on an update but not changed; on an insert a
//! read-only field without `set_on_insert` may be left out (the store's default) but not named.

#![cfg(feature = "remote")]

use std::sync::Arc;

use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Field, FieldKind, FieldMeta, MemoryStore, ModelMeta, Query,
    RelationMeta, Store, StoreError,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Todo {
    id: i64,
    owner_id: i64,
    title: String,
    stamp: Option<String>,
}

/// As the generator writes it: the required field plain, the others optional.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
struct NewTodo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<i64>,
    owner_id: i64,
    title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stamp: Option<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct TodoChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stamp: Option<Option<String>>,
}

impl BridgeModel for Todo {
    type Pk = i64;
    type New = NewTodo;
    type Changes = TodoChanges;
    const LABEL: &'static str = "todo.Todo";
    const TABLE: &'static str = "todo_todo";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("owner_id", "owner_id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("title", "title", FieldKind::Text, false),
        FieldMeta::new("stamp", "stamp", FieldKind::Text, true),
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
            "todo.Todo" => Ok(visitor.visit::<Todo>()),
            _ => Err(visitor),
        }
    }
    fn schema(&self) -> &'static str {
        "todo"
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

/// A user's own todos: the owner is the server's (set on insert), the stamp read-only.
fn policy() -> Policy<User> {
    Policy::deny_all()
        .read::<Todo, _>(|u: &User| Some(OWNER_ID.exact(u.id)))
        .insert::<Todo, _>(|u: &User| Some(OWNER_ID.exact(u.id)))
        .update::<Todo, _>(|u: &User| Some(OWNER_ID.exact(u.id)))
        .set_on_insert(OWNER_ID, |u: &User| u.id)
        .readonly_fields::<Todo>(["stamp"])
}

async fn client() -> (RemoteStore, Arc<MemoryStore>) {
    let store = Arc::new(MemoryStore::new(REGISTRY));
    store
        .load_json(
            "todo.Todo",
            [serde_json::json!({"id": 1, "owner_id": 7, "title": "mine", "stamp": "s1"})],
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    let (near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        serve(
            far,
            &*served,
            &Todos,
            &policy(),
            User { id: 7 },
            Limits::default(),
        )
        .await
    });
    let (remote, driver) = RemoteStore::connect(near, "todo").await.unwrap();
    tokio::spawn(driver);
    (remote, store)
}

fn refused(what: &str) -> StoreError {
    StoreError::Refused(format!("{what}: not allowed"))
}

#[tokio::test]
async fn set_on_insert_forces_the_value_of_a_required_field() {
    let (remote, store) = client().await;
    // a typed New always holds the required owner: whatever it says, the server's value is stored
    let new = NewTodo {
        id: None,
        owner_id: 999,
        title: "new".into(),
        stamp: None,
    };
    let written = remote.insert::<Todo>(new).await.unwrap();
    assert_eq!(written.owner_id, 7);
    assert_eq!(
        store
            .get::<Todo>(written.id)
            .await
            .unwrap()
            .unwrap()
            .owner_id,
        7
    );
    // a save that inserts likewise
    let saved = remote
        .save(Todo {
            id: 50,
            owner_id: 999,
            title: "saved".into(),
            stamp: None,
        })
        .await
        .unwrap();
    assert_eq!(saved.owner_id, 7);
}

#[tokio::test]
async fn a_fixed_field_may_be_sent_unchanged_but_not_changed() {
    let (remote, _store) = client().await;
    let mine = remote.get::<Todo>(1).await.unwrap().unwrap();
    // a typed save sends every field: unchanged owner and stamp accepted
    let saved = remote
        .save(Todo {
            title: "retitled".into(),
            ..mine.clone()
        })
        .await
        .unwrap();
    assert_eq!(saved.title, "retitled");
    // changes naming them unchanged: accepted
    let same = TodoChanges {
        owner_id: Some(7),
        stamp: Some(Some("s1".into())),
        title: Some("again".into()),
    };
    assert_eq!(
        remote.update::<Todo>(1, same.clone()).await.unwrap().title,
        "again"
    );
    assert_eq!(
        remote
            .update_where(Query::<Todo>::all(), same)
            .await
            .unwrap(),
        1
    );
    // a change: refused, in an update, an update_where and a save
    let owner = TodoChanges {
        owner_id: Some(8),
        ..Default::default()
    };
    assert_eq!(
        remote.update::<Todo>(1, owner.clone()).await.unwrap_err(),
        refused("todo.Todo.owner_id")
    );
    assert_eq!(
        remote
            .update_where(Query::<Todo>::all(), owner)
            .await
            .unwrap_err(),
        refused("todo.Todo.owner_id")
    );
    let stamp = TodoChanges {
        stamp: Some(Some("forged".into())),
        ..Default::default()
    };
    assert_eq!(
        remote.update::<Todo>(1, stamp).await.unwrap_err(),
        refused("todo.Todo.stamp")
    );
    assert_eq!(
        remote
            .save(Todo {
                stamp: Some("forged".into()),
                ..mine
            })
            .await
            .unwrap_err(),
        refused("todo.Todo.stamp")
    );
}

#[tokio::test]
async fn on_insert_a_read_only_field_is_left_to_the_store() {
    let (remote, _store) = client().await;
    // left out: the store's default (here NULL)
    let new = NewTodo {
        id: None,
        owner_id: 7,
        title: "plain".into(),
        stamp: None,
    };
    assert_eq!(remote.insert::<Todo>(new).await.unwrap().stamp, None);
    // named: refused
    let named = NewTodo {
        id: None,
        owner_id: 7,
        title: "stamped".into(),
        stamp: Some("forged".into()),
    };
    assert_eq!(
        remote.insert::<Todo>(named).await.unwrap_err(),
        refused("todo.Todo.stamp")
    );
}

// --- no guessing a fixed field of a row the caller may not read ---------------------------------

/// A store that counts every call, its units' included.
struct Counting<'a, S> {
    inner: &'a S,
    calls: &'a std::sync::atomic::AtomicUsize,
}

struct CountingUnit<'a, U> {
    unit: U,
    calls: &'a std::sync::atomic::AtomicUsize,
}

impl<U: django_orm_bridge::AtomicUnit> django_orm_bridge::AtomicUnit for CountingUnit<'_, U> {
    type Output = U::Output;
    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.unit
            .run(&Counting {
                inner: store,
                calls: self.calls,
            })
            .await
    }
}

impl<S: Store> Counting<'_, S> {
    fn call(&self) {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl<S: Store> Store for Counting<'_, S> {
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
    async fn delete<M: BridgeModel>(
        &self,
        pk: M::Pk,
    ) -> Result<django_orm_bridge::Deleted, StoreError> {
        self.call();
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, serde_json::Value)>, StoreError> {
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
    async fn delete_where<M: BridgeModel>(
        &self,
        query: Query<M>,
    ) -> Result<django_orm_bridge::Deleted, StoreError> {
        self.call();
        self.inner.delete_where(query).await
    }
    async fn atomic<U: django_orm_bridge::AtomicUnit>(
        &self,
        unit: U,
    ) -> Result<U::Output, StoreError> {
        self.call();
        self.inner
            .atomic(CountingUnit {
                unit,
                calls: self.calls,
            })
            .await
    }
}

/// A caller who may update every todo but read none: naming a fixed field is refused whatever
/// its value, with the same answer after the same store calls (no guessing the stored value).
#[tokio::test]
async fn a_fixed_field_of_a_row_the_caller_may_not_read_cannot_be_guessed() {
    let store = Arc::new(MemoryStore::new(REGISTRY));
    store
        .load_json(
            "todo.Todo",
            [serde_json::json!({"id": 1, "owner_id": 7, "title": "theirs", "stamp": "s1"})],
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let policy = Policy::deny_all()
        .update::<Todo, _>(|_: &User| Some(django_orm_bridge::Q::all()))
        .readonly_fields::<Todo>(["stamp"])
        .set_on_insert(OWNER_ID, |u: &User| u.id);
    let (near, far) = loopback();
    let (served, counted) = (store.clone(), calls.clone());
    tokio::spawn(async move {
        let counting = Counting {
            inner: &*served,
            calls: &counted,
        };
        serve(
            far,
            &counting,
            &Todos,
            &policy,
            User { id: 8 },
            Limits::default(),
        )
        .await
    });
    let (remote, driver) = RemoteStore::connect(near, "todo").await.unwrap();
    tokio::spawn(driver);
    let mut seen = Vec::new();
    for (owner, stamp) in [(7, "s1"), (9, "s1"), (7, "wrong"), (9, "wrong")] {
        let before = calls.load(std::sync::atomic::Ordering::SeqCst);
        let changes = TodoChanges {
            owner_id: Some(owner),
            stamp: Some(Some(stamp.into())),
            title: Some("t".into()),
        };
        let answer = remote.update::<Todo>(1, changes).await;
        let bulk = remote
            .update_where(
                Query::<Todo>::all(),
                TodoChanges {
                    stamp: Some(Some(stamp.into())),
                    ..Default::default()
                },
            )
            .await;
        let row = Todo {
            id: 1,
            owner_id: owner,
            title: "t".into(),
            stamp: Some(stamp.into()),
        };
        let saved = remote.save(row).await;
        seen.push((
            answer,
            bulk,
            saved,
            calls.load(std::sync::atomic::Ordering::SeqCst) - before,
        ));
    }
    assert!(seen.windows(2).all(|w| w[0] == w[1]), "{seen:?}");
    let (answer, bulk, saved, _) = &seen[0];
    assert_eq!(answer, &Err(refused("todo.Todo.stamp")));
    // a bulk write acts on rows the caller may read: with no read rule it is refused outright
    assert_eq!(bulk, &Err(refused("todo.Todo")));
    assert_eq!(saved, &Err(refused("todo.Todo.stamp")));
    assert_eq!(store.get::<Todo>(1).await.unwrap().unwrap().title, "theirs");
}
