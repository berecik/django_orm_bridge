//! The worked example of `docs/remote.md`: a family to-do app's policy, "a member reads and writes
//! the rows of their families", proven through a `RemoteStore`, `serve` and a `MemoryStore` over
//! the loopback. The page shows the policy from this file (`<!-- from: -->`, checked by
//! `python/tests/test_docs.py`); each claim the page makes about it is a test here.
//!
//! The models are written by hand as the generator writes them: `families.Family`,
//! `families.Membership`, `todos.TodoList` and `todos.Todo`, each list in one family, each todo
//! in one list.

#![cfg(feature = "remote")]

use std::sync::{Arc, LazyLock};

use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, ExpressionMeta, Field, FieldKind, FieldMeta, MemoryStore,
    ModelMeta, OnDelete, Query, Rel, RelationKind, RelationMeta, Store, StoreError,
};
use serde_json::{Map, Value, json};

type Row = Map<String, Value>;

const INT: FieldKind = FieldKind::Int { bits: 64 };

const fn field(name: &'static str, kind: FieldKind, nullable: bool) -> FieldMeta {
    FieldMeta::new(name, name, kind, nullable)
}

macro_rules! model {
    ($name:ident { $($f:ident: $t:ty),* }, $label:literal, $fields:expr, $relations:expr, $expressions:expr) => {
        #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
        pub struct $name {
            $(pub $f: $t),*
        }

        impl BridgeModel for $name {
            type Pk = i64;
            type New = Row;
            type Changes = Row;
            const LABEL: &'static str = $label;
            const TABLE: &'static str = $label;
            const PK: &'static str = "id";
            const FIELDS: &'static [FieldMeta] = $fields;
            const RELATIONS: &'static [RelationMeta] = $relations;
            const EXPRESSIONS: &'static [ExpressionMeta] = $expressions;
            const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);

            fn pk(&self) -> i64 {
                self.id
            }
        }
    };
}

const fn fk(
    name: &'static str,
    target: &'static str,
    fields: &'static [FieldMeta],
    column: &'static str,
) -> RelationMeta {
    RelationMeta::new(name, RelationKind::ForeignKey, target, fields)
        .on(column, column, "id", "id")
        .on_delete(OnDelete::Cascade)
}

const fn reverse(
    name: &'static str,
    from: &'static str,
    fields: &'static [FieldMeta],
    column: &'static str,
) -> RelationMeta {
    RelationMeta::new(name, RelationKind::Reverse, from, fields).on("id", "id", column, column)
}

model!(
    Family {
        id: i64,
        name: String
    },
    "families.Family",
    &[
        field("id", INT, false),
        field("name", FieldKind::Text, false)
    ],
    &[
        reverse("lists", "todos.TodoList", TodoList::FIELDS, "family_id")
            .target_relations(|| TodoList::RELATIONS),
        reverse(
            "memberships",
            "families.Membership",
            Membership::FIELDS,
            "family_id"
        )
        .target_relations(|| Membership::RELATIONS),
    ],
    &[]
);

model!(
    Membership {
        id: i64,
        family_id: i64,
        user_id: i64
    },
    "families.Membership",
    &[
        field("id", INT, false),
        field("family_id", INT, false),
        field("user_id", INT, false)
    ],
    &[fk("family", "families.Family", Family::FIELDS, "family_id")
        .target_relations(|| Family::RELATIONS)],
    &[]
);

model!(
    TodoList {
        id: i64,
        family_id: i64,
        title: String
    },
    "todos.TodoList",
    &[
        field("id", INT, false),
        field("family_id", INT, false),
        field("title", FieldKind::Text, false)
    ],
    &[
        fk("family", "families.Family", Family::FIELDS, "family_id")
            .target_relations(|| Family::RELATIONS),
        reverse("todos", "todos.Todo", Todo::FIELDS, "list_id")
            .target_relations(|| Todo::RELATIONS),
    ],
    &[ExpressionMeta::new("open_count", INT, false)]
);

model!(
    Todo { id: i64, list_id: i64, title: String, done: bool, created_by_id: Option<i64> },
    "todos.Todo",
    &[
        field("id", INT, false),
        field("list_id", INT, false),
        field("title", FieldKind::Text, false),
        field("done", FieldKind::Bool, false),
        field("created_by_id", INT, true)
    ],
    &[fk("list", "todos.TodoList", TodoList::FIELDS, "list_id").target_relations(|| TodoList::RELATIONS)],
    &[]
);

/// The field handles, as a generated crate's `<model>::fields`.
mod family {
    use super::*;
    pub const ID: Field<Family, i64> = Field::new("id");
}
mod membership {
    use super::*;
    pub const FAMILY_ID: Field<Membership, i64> = Field::new("family_id");
}
mod todo_list {
    use super::*;
    pub const FAMILY_ID: Field<TodoList, i64> = Field::new("family_id");
    pub const TITLE: Field<TodoList, String> = Field::new("title");
    pub const TODOS: Rel<TodoList, Todo> = Rel::new("todos");
}
mod todo {
    use super::*;
    pub const DONE: Field<Todo, bool> = Field::new("done");
    pub const TITLE: Field<Todo, String> = Field::new("title");
    pub const LIST: Rel<Todo, TodoList> = Rel::new("list");
    pub const CREATED_BY_ID: Field<Todo, Option<i64>> = Field::new("created_by_id");
}

static REGISTRY: &[ModelMeta] = &[Family::META, Membership::META, TodoList::META, Todo::META];
static METAS: LazyLock<Vec<&'static ModelMeta>> = LazyLock::new(|| REGISTRY.iter().collect());

/// The models, as a generated crate's `remote::Models`.
struct Models;

impl Dispatch for Models {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        Ok(match label {
            "families.Family" => visitor.visit::<Family>(),
            "families.Membership" => visitor.visit::<Membership>(),
            "todos.TodoList" => visitor.visit::<TodoList>(),
            "todos.Todo" => visitor.visit::<Todo>(),
            _ => return Err(visitor),
        })
    }
    fn schema(&self) -> &'static str {
        "family-todo"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        &METAS
    }
}

// --- the policy, as docs/remote.md shows it ------------------------------------------------------

/// The caller of a connection: the user the session belongs to, and the families they are a
/// member of (read from `Membership` when the connection is opened).
struct Member {
    user: i64,
    families: Vec<i64>,
}

/// A member reads and writes the rows of their families, and nothing else.
fn policy() -> Policy<Member> {
    let families = |m: &Member| m.families.clone();
    Policy::deny_all()
        // the families themselves, and who is in them: read only
        .read::<Family, _>(move |m| Some(family::ID.is_in(families(m))))
        .read::<Membership, _>(move |m| Some(membership::FAMILY_ID.is_in(families(m))))
        // the lists of their families: read, write, delete (with their todos)
        .read::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .insert::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .update::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .delete::<TodoList, _>(move |m| Some(todo_list::FAMILY_ID.is_in(families(m))))
        .expression::<TodoList>("open_count")
        // the todos of those lists: one relation away
        .read::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        .insert::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        .update::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        .delete::<Todo, _>(move |m| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(families(m)))))
        // who created a todo is the server's to say
        .set_on_insert(todo::CREATED_BY_ID, |m| Some(m.user))
}

// --- the claims ----------------------------------------------------------------------------------

/// Two families: Ada (user 1) is in family 1, Bob (user 2) in family 2.
fn store() -> MemoryStore {
    let s = MemoryStore::new(REGISTRY);
    let load = |label, rows: Value| {
        s.load_json(label, rows.as_array().unwrap().clone())
            .unwrap()
    };
    load(
        "families.Family",
        json!([{"id": 1, "name": "Ada's"}, {"id": 2, "name": "Bob's"}]),
    );
    load(
        "families.Membership",
        json!([{"id": 1, "family_id": 1, "user_id": 1}, {"id": 2, "family_id": 2, "user_id": 2}]),
    );
    load(
        "todos.TodoList",
        json!([{"id": 1, "family_id": 1, "title": "Shopping"}, {"id": 2, "family_id": 2, "title": "Chores"}]),
    );
    load(
        "todos.Todo",
        json!([
            {"id": 1, "list_id": 1, "title": "Milk", "done": false, "created_by_id": 1},
            {"id": 2, "list_id": 1, "title": "Bread", "done": true, "created_by_id": 1},
            {"id": 3, "list_id": 2, "title": "Dishes", "done": false, "created_by_id": 2},
        ]),
    );
    s.mark_all_complete().unwrap();
    s
}

/// Ada's `RemoteStore`, on a server of `store`.
async fn ada(store: Arc<MemoryStore>) -> RemoteStore {
    let (near, far) = loopback();
    let me = Member {
        user: 1,
        families: vec![1],
    };
    tokio::spawn(
        async move { serve(far, &*store, &Models, &policy(), me, Limits::default()).await },
    );
    let (remote, driver) = RemoteStore::connect(near, "family-todo").await.unwrap();
    tokio::spawn(driver);
    remote
}

fn not_allowed(label: &str) -> StoreError {
    StoreError::Refused(format!("{label}: not allowed"))
}

fn new(value: Value) -> Row {
    value.as_object().unwrap().clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_member_reads_the_rows_of_their_families_only() {
    let remote = ada(Arc::new(store())).await;
    let ids = |rows: Vec<Todo>| rows.iter().map(|t| t.id).collect::<Vec<_>>();
    assert_eq!(
        ids(remote.list(Query::<Todo>::all()).await.unwrap()),
        [1, 2]
    );
    assert_eq!(remote.count(Query::<TodoList>::all()).await.unwrap(), 1);
    assert_eq!(remote.count(Query::<Family>::all()).await.unwrap(), 1);
    // another family's todo is answered as a missing one
    assert_eq!(remote.get::<Todo>(3).await.unwrap(), None);
    // the narrowing is ANDed with the caller's condition, never put in its place
    let open = Query::<Todo>::all()
        .filter(todo::DONE.exact(false))
        .unwrap();
    assert_eq!(ids(remote.list(open).await.unwrap()), [1]);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_sets_who_created_a_todo() {
    let store = Arc::new(store());
    let remote = ada(store.clone()).await;
    let made: Todo = remote
        .insert::<Todo>(new(json!({"list_id": 1, "title": "Eggs", "done": false})))
        .await
        .unwrap();
    assert_eq!(made.created_by_id, Some(1));
    // whatever a request says, the server's value is stored (a typed `New` always holds the field)
    let claimed = json!({"list_id": 1, "title": "Eggs", "done": false, "created_by_id": 2});
    let forced: Todo = remote.insert::<Todo>(new(claimed)).await.unwrap();
    assert_eq!(forced.created_by_id, Some(1));
    let by = Query::<Todo>::all()
        .filter(todo::CREATED_BY_ID.exact(2))
        .unwrap();
    assert_eq!(store.count(by).await.unwrap(), 1);
    // and an update may not change it (the stored value, sent unchanged, is accepted)
    let mine = remote
        .update::<Todo>(forced.id, new(json!({"created_by_id": 1})))
        .await
        .unwrap();
    assert_eq!(mine.created_by_id, Some(1));
    let changed = remote
        .update::<Todo>(forced.id, new(json!({"created_by_id": 2})))
        .await
        .unwrap_err();
    assert_eq!(changed, not_allowed("todos.Todo.created_by_id"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_todo_cannot_be_written_into_another_family() {
    let store = Arc::new(store());
    let remote = ada(store.clone()).await;
    // an insert into Bob's list: checked on the stored row, undone
    let theirs = new(json!({"list_id": 2, "title": "Sneaky", "done": false}));
    assert_eq!(
        remote.insert::<Todo>(theirs).await.unwrap_err(),
        not_allowed("todos.Todo")
    );
    // a move of Ada's todo to Bob's list: undone
    let moved = remote.update::<Todo>(1, new(json!({"list_id": 2}))).await;
    assert_eq!(moved.unwrap_err(), not_allowed("todos.Todo"));
    // a change of Bob's todo: as a missing row
    let changed = remote.update::<Todo>(3, new(json!({"done": true}))).await;
    assert!(matches!(changed, Err(StoreError::DoesNotExist { .. })));
    let todos: Vec<Todo> = store.list(Query::all()).await.unwrap();
    let rows: Vec<(i64, i64, bool)> = todos.iter().map(|t| (t.id, t.list_id, t.done)).collect();
    assert_eq!(rows, [(1, 1, false), (2, 1, true), (3, 2, false)]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_list_is_deleted_with_its_todos_another_familys_not_at_all() {
    let store = Arc::new(store());
    let remote = ada(store.clone()).await;
    let gone = remote.delete::<TodoList>(1).await.unwrap();
    assert_eq!(gone.total, 3); // the list and its two todos, within the todos' delete rule
    // Bob's list: as a missing row, nothing deleted
    assert_eq!(remote.delete::<TodoList>(2).await.unwrap().total, 0);
    assert_eq!(store.count(Query::<Todo>::all()).await.unwrap(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_else_is_allowed() {
    let remote = ada(Arc::new(store())).await;
    // the families are read only
    let renamed = remote
        .update::<Family>(1, new(json!({"name": "Ours"})))
        .await;
    assert_eq!(renamed.unwrap_err(), not_allowed("families.Family"));
    let joined = new(json!({"family_id": 2, "user_id": 1}));
    assert_eq!(
        remote.insert::<Membership>(joined).await.unwrap_err(),
        not_allowed("families.Membership")
    );
    // a model the policy does not name at all is refused alike, whatever the row
    let gone = remote.delete::<Membership>(1).await;
    assert_eq!(gone.unwrap_err(), not_allowed("families.Membership"));
}

// --- narrowing through relations composes (a todo's rule crosses into its list) -----------------

/// Lists filtered and counted by their todos: inside the step into `Todo`, Todo's own read rule
/// applies, though it crosses a relation itself (todo → list → family): two hops.
#[tokio::test(flavor = "multi_thread")]
async fn lists_by_their_todos_and_todos_by_their_lists() {
    let store = Arc::new(store());
    let remote = ada(store.clone()).await;
    let lists = |cond| Query::<TodoList>::all().filter(cond).unwrap();
    let open = lists(todo_list::TODOS.via(todo::DONE.exact(false)));
    assert_eq!(ids(remote.list(open.clone()).await.unwrap()), [1]);
    assert_eq!(remote.count(open).await.unwrap(), 1);
    // Bob's todo "Dishes" is on Bob's list: no list of Ada's has it
    let dishes = lists(todo_list::TODOS.via(todo::TITLE.exact("Dishes")));
    assert_eq!(remote.count(dishes).await.unwrap(), 0);
    // lists with no todo of hers at all (exclude across the step)
    let empty = Query::<TodoList>::all()
        .exclude(todo_list::TODOS.exists())
        .unwrap();
    assert_eq!(remote.count(empty).await.unwrap(), 0);
    // todos by their list's fields (one hop, into a list whose rule does not cross)
    let shopping = Query::<Todo>::all()
        .filter(todo::LIST.via(todo_list::TITLE.exact("Shopping")))
        .unwrap();
    assert_eq!(ids(remote.list(shopping).await.unwrap()), [1, 2]);
    let chores = Query::<Todo>::all()
        .filter(todo::LIST.via(todo_list::TITLE.exact("Chores")))
        .unwrap();
    assert_eq!(remote.count(chores).await.unwrap(), 0);
}

/// The oracle again on this shape: a todo rule narrower than the list's (only the todos one
/// created), so a list of Ada's holds a todo she may not read. Counting her lists by a condition
/// on their todos tells nothing about that todo, whatever its data.
#[tokio::test(flavor = "multi_thread")]
async fn a_condition_into_todos_is_no_oracle() {
    let store = Arc::new(store());
    // a todo on Ada's list, created by someone else
    store
        .load_json(
            "todos.Todo",
            [json!({"id": 9, "list_id": 1, "title": "Secret", "done": false, "created_by_id": 3})],
        )
        .unwrap();
    let mine_only = |m: &Member| {
        Some(
            todo::LIST.via(todo_list::FAMILY_ID.is_in(m.families.clone()))
                & todo::CREATED_BY_ID.exact(m.user),
        )
    };
    let policy = Policy::deny_all()
        .read::<TodoList, _>(|m: &Member| Some(todo_list::FAMILY_ID.is_in(m.families.clone())))
        .read::<Todo, _>(mine_only);
    let (near, far) = loopback();
    let served = store.clone();
    tokio::spawn(async move {
        serve(
            far,
            &*served,
            &Models,
            &policy,
            Member {
                user: 1,
                families: vec![1],
            },
            Limits::default(),
        )
        .await
    });
    let (remote, driver) = RemoteStore::connect(near, "family-todo").await.unwrap();
    tokio::spawn(driver);
    let by = |title: &'static str| {
        Query::<TodoList>::all()
            .filter(todo_list::TODOS.via(todo::TITLE.exact(title)))
            .unwrap()
    };
    assert_eq!(remote.count(by("Secret")).await.unwrap(), 0);
    store
        .update::<Todo>(9, new(json!({"title": "Milk2"})))
        .await
        .unwrap();
    assert_eq!(remote.count(by("Milk2")).await.unwrap(), 0);
    // her own todo is found
    assert_eq!(remote.count(by("Milk")).await.unwrap(), 1);
    // without the narrowing the same count tells (what the policy prevents)
    assert_eq!(store.count(by("Milk2")).await.unwrap(), 1);
}

fn ids<M: BridgeModel<Pk = i64>>(rows: Vec<M>) -> Vec<i64> {
    let mut keys: Vec<i64> = rows.iter().map(BridgeModel::pk).collect();
    keys.sort();
    keys
}
