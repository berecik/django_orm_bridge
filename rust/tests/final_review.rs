//! The final review of 0.5 (`final-0.5-review.md`): its attacks on `serve`, made permanent. The
//! models are the to-do app's (`tests/remote_family.rs`), written by hand as the generator writes
//! them; each test is named after the reviewer's scenario (r1-r12). Among them: no answer depends
//! on a todo the caller may not read (r1); a narrowing that crosses a relation is evaluated by the
//! store in the same query, no row fetched to compose it (r2); a request of many relation steps is
//! refused before any store call (r3) and a family of 150 000 todos answers (r4); a bulk write
//! acts only on rows the caller may read (r9); the hook, the timeouts and `MemoryStore`'s units.

#![cfg(feature = "remote")]
#![allow(dead_code, unused_imports)]

use std::sync::{Arc, LazyLock};

use django_orm_bridge::remote::transport::Transport;
use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, serve};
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

// ================= final review (uncommitted): attacks on the newest code =======================

use django_orm_bridge::{AtomicUnit, Deleted};
use std::sync::Mutex;

struct Member {
    user: i64,
    families: Vec<i64>,
}

/// A store that logs every call; the calls inside a unit are logged with "unit:".
struct Log<'a, S> {
    inner: &'a S,
    log: &'a Mutex<Vec<String>>,
    prefix: &'static str,
}
struct LogUnit<'a, U> {
    unit: U,
    log: &'a Mutex<Vec<String>>,
}
impl<U: AtomicUnit> AtomicUnit for LogUnit<'_, U> {
    type Output = U::Output;
    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.unit
            .run(&Log {
                inner: store,
                log: self.log,
                prefix: "unit:",
            })
            .await
    }
}
impl<S: Store> Log<'_, S> {
    fn say(&self, what: String) {
        self.log
            .lock()
            .unwrap()
            .push(format!("{}{what}", self.prefix));
    }
}
impl<S: Store> Store for Log<'_, S> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.say(format!("get {}", M::LABEL));
        self.inner.get(pk).await
    }
    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        let rows = self.inner.list(query).await?;
        self.say(format!("list {} -> {} rows", M::LABEL, rows.len()));
        Ok(rows)
    }
    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.say(format!("count {}", M::LABEL));
        self.inner.count(query).await
    }
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.say(format!("insert {}", M::LABEL));
        self.inner.insert(new).await
    }
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        self.say(format!("update {}", M::LABEL));
        self.inner.update(pk, changes).await
    }
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.say(format!("save {}", M::LABEL));
        self.inner.save(row).await
    }
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.say(format!("delete {}", M::LABEL));
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.say(format!("expression_values {}", M::LABEL));
        self.inner.expression_values::<M>(name, pks).await
    }
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.say(format!("update_where {}", M::LABEL));
        self.inner.update_where(query, changes).await
    }
    async fn delete_where<M: BridgeModel>(&self, query: Query<M>) -> Result<Deleted, StoreError> {
        self.say(format!("delete_where {}", M::LABEL));
        self.inner.delete_where(query).await
    }
    async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
        self.say("atomic begins".to_owned());
        let done = self
            .inner
            .atomic(LogUnit {
                unit,
                log: self.log,
            })
            .await;
        self.say("atomic ends".to_owned());
        done
    }
}

fn fam(m: &Member) -> Vec<i64> {
    m.families.clone()
}

/// The todo-app shape with a todo rule narrower than the list rule (only the todos one created)
/// and every write rule: a list of Ada's can hold a todo she may not read.
fn narrow_policy() -> Policy<Member> {
    let todo_rule = |m: &Member| {
        Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(fam(m))) & todo::CREATED_BY_ID.exact(m.user))
    };
    Policy::deny_all()
        .read::<TodoList, _>(|m: &Member| Some(todo_list::FAMILY_ID.is_in(fam(m))))
        .insert::<TodoList, _>(|m: &Member| Some(todo_list::FAMILY_ID.is_in(fam(m))))
        .update::<TodoList, _>(|m: &Member| Some(todo_list::FAMILY_ID.is_in(fam(m))))
        .delete::<TodoList, _>(|m: &Member| Some(todo_list::FAMILY_ID.is_in(fam(m))))
        .expression::<TodoList>("open_count")
        .read::<Todo, _>(todo_rule)
        .insert::<Todo, _>(todo_rule)
        .update::<Todo, _>(todo_rule)
        .delete::<Todo, _>(todo_rule)
        .set_on_insert(todo::CREATED_BY_ID, |m| Some(m.user))
}

fn base(secret_title: &str, secret_done: bool) -> MemoryStore {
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
        json!([
        {"id": 1, "family_id": 1, "title": "Shopping"},
        {"id": 4, "family_id": 1, "title": "Empty"},
        {"id": 2, "family_id": 2, "title": "Chores"}]),
    );
    load(
        "todos.Todo",
        json!([
            {"id": 1, "list_id": 1, "title": "Milk", "done": false, "created_by_id": 1},
            {"id": 2, "list_id": 1, "title": "Bread", "done": true, "created_by_id": 1},
            {"id": 3, "list_id": 2, "title": "Dishes", "done": false, "created_by_id": 2},
            // on Ada's list 4, created by someone else: she may not read it
            {"id": 9, "list_id": 4, "title": secret_title, "done": secret_done, "created_by_id": 3},
        ]),
    );
    s.mark_all_complete().unwrap();
    s
}

/// A raw peer: the requests sent one by one, the answers' texts.
async fn raw<S: Store + Sync>(
    store: &S,
    policy: &Policy<Member>,
    limits: Limits,
    requests: &[Value],
) -> Vec<String> {
    let (mut near, far) = loopback();
    let me = Member {
        user: 1,
        families: vec![1],
    };
    let server = serve(far, store, &Models, policy, me, limits);
    let client = async {
        near.send(json!({"hello": {"protocol": 1, "schema": "family-todo"}}).to_string())
            .await
            .unwrap();
        near.recv().await.unwrap().unwrap();
        let mut answers = Vec::new();
        for (i, request) in requests.iter().enumerate() {
            let mut request = request.clone();
            request["id"] = json!(i + 1);
            near.send(request.to_string()).await.unwrap();
            answers.push(near.recv().await.unwrap().unwrap());
        }
        near.close().await;
        drop(near);
        answers
    };
    let (_, answers) = tokio::join!(server, client);
    answers
}

fn via_todos(cond: Value) -> Value {
    json!({"via": {"relation": "todos", "cond": cond}})
}
fn lookup(field: &str, op: &str, value: Value) -> Value {
    json!({"lookup": {"field": field, "op": op, "value": value}})
}

/// Every probe of the hidden todo 9 (on Ada's list 4), for both titles and both `done` values.
fn probes() -> Vec<Value> {
    let mut all = Vec::new();
    let mut conds = Vec::new();
    for title in ["Alpha", "Omega"] {
        conds.push(via_todos(lookup("title", "exact", json!(title))));
        conds.push(via_todos(lookup("title", "startswith", json!(&title[..1]))));
        conds.push(json!({"not": via_todos(lookup("title", "exact", json!(title)))}));
        conds.push(json!({"or": [via_todos(lookup("title", "exact", json!(title))), lookup("title", "exact", json!("nope"))]}));
        conds.push(json!({"and": [lookup("id", "exact", json!(4)), via_todos(lookup("title", "contains", json!(title)))]}));
        conds.push(json!({"not": {"not": via_todos(lookup("title", "exact", json!(title)))}}));
    }
    for done in [true, false] {
        conds.push(json!({"and": [lookup("id", "exact", json!(4)), via_todos(lookup("done", "exact", json!(done)))]}));
    }
    conds.push(json!({"and": [lookup("id", "exact", json!(4)), via_todos(json!("all"))]}));
    conds.push(json!({"and": [lookup("id", "exact", json!(4)), {"not": via_todos(json!("all"))}]}));
    conds.push(via_todos(lookup("id", "exact", json!(9))));
    conds.push(via_todos(lookup("created_by_id", "exact", json!(3))));
    conds.push(via_todos(lookup("id", "in", json!([3, 9]))));
    for cond in &conds {
        all.push(json!({"op": "count", "model": "todos.TodoList", "query": {"filter": cond}}));
        all.push(json!({"op": "list", "model": "todos.TodoList", "query": {"filter": cond}}));
        all.push(json!({"op": "list", "model": "todos.TodoList", "query": {"filter": cond, "order": [{"member": {"name": "open_count"}}]}}));
    }
    // the todo itself
    all.push(json!({"op": "get", "model": "todos.Todo", "pk": 9}));
    all.push(json!({"op": "count", "model": "todos.Todo", "query": {"filter": lookup("id", "exact", json!(9))}}));
    all.push(json!({"op": "count", "model": "todos.Todo", "query": {"filter": {"via": {"relation": "list", "cond": lookup("id", "exact", json!(4))}}}}));
    all.push(json!({"op": "update", "model": "todos.Todo", "pk": 9, "changes": {"done": true}}));
    all.push(
        json!({"op": "update", "model": "todos.Todo", "pk": 9, "changes": {"created_by_id": 3}}),
    );
    all.push(json!({"op": "save", "model": "todos.Todo", "row": {"id": 9, "list_id": 4, "title": "Alpha", "done": false, "created_by_id": 3}}));
    all.push(json!({"op": "save", "model": "todos.Todo", "row": {"id": 9, "list_id": 4, "title": "Omega", "done": true, "created_by_id": 1}}));
    all.push(json!({"op": "delete", "model": "todos.Todo", "pk": 9}));
    all.push(json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": lookup("title", "exact", json!("Alpha"))}, "changes": {"done": true}}));
    all.push(json!({"op": "delete_where", "model": "todos.Todo", "query": {"filter": lookup("title", "exact", json!("Alpha"))}}));
    // bulk writes on the lists, selected by the hidden todo (the write itself changes nothing visible:
    // the title set is the title held)
    for cond in &conds {
        all.push(json!({"op": "update_where", "model": "todos.TodoList", "query": {"filter": {"and": [lookup("id", "exact", json!(4)), cond]}}, "changes": {"title": "Empty"}}));
    }
    for title in ["Alpha", "Omega"] {
        all.push(json!({"op": "delete_where", "model": "todos.TodoList", "query": {"filter": {"and": [lookup("id", "exact", json!(4)), via_todos(lookup("title", "exact", json!(title)))]}}}));
    }
    // deleting the list that holds the hidden todo: refused whatever the todo says
    all.push(json!({"op": "delete", "model": "todos.TodoList", "pk": 4}));
    all.push(json!({"op": "expression_values", "model": "todos.TodoList", "name": "open_count", "pks": [1, 4]}));
    all
}

/// R1: the oracle property on the todo-app shape, every operation: the answers do not depend on
/// the data of a todo the caller may not read.
#[tokio::test(flavor = "multi_thread")]
async fn r1_no_answer_depends_on_the_hidden_todo() {
    let policy = narrow_policy();
    let mut seen: Vec<Vec<String>> = Vec::new();
    for (title, done) in [("Alpha", false), ("Omega", true), ("Alpha", true)] {
        let store = base(title, done);
        store
            .load_expression_json(
                "todos.TodoList",
                "open_count",
                vec![
                    (json!(1), json!(1)),
                    (json!(4), json!(0)),
                    (json!(2), json!(1)),
                ],
            )
            .unwrap();
        let answers = raw(&store, &policy, Limits::default(), &probes()).await;
        // the hidden todo is as it was
        let rows = store.rows_json("todos.Todo").unwrap();
        let hidden = rows
            .iter()
            .find(|r| r["id"] == json!(9))
            .expect("the hidden todo is still there");
        assert_eq!(hidden["title"], json!(title));
        assert_eq!(hidden["done"], json!(done));
        assert_eq!(hidden["created_by_id"], json!(3));
        seen.push(answers);
    }
    let probes = probes();
    for (i, probe) in probes.iter().enumerate() {
        assert_eq!(seen[0][i], seen[1][i], "ORACLE: {probe}");
        assert_eq!(seen[0][i], seen[2][i], "ORACLE: {probe}");
    }
    println!(
        "{} probes, the same answers on 3 states of the hidden todo",
        probes.len()
    );
    for (i, probe) in probes
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 9 == 0 || *i > probes.len() - 30)
    {
        println!("  {probe}\n    -> {}", seen[0][i]);
    }
}

/// R2: a narrowing that crosses a relation, inside a step of the request, is a step inside the
/// step, evaluated by the store in the same query: no row is fetched to compose it, inside the
/// unit or out.
#[tokio::test(flavor = "multi_thread")]
async fn r2_a_nested_step_fetches_no_rows() {
    let store = base("Alpha", false);
    let log = Mutex::new(Vec::new());
    let logged = Log {
        inner: &store,
        log: &log,
        prefix: "",
    };
    let answers = raw(&logged, &narrow_policy(), Limits::default(), &[
        json!({"op": "count", "model": "todos.TodoList", "query": {"filter": via_todos(lookup("done", "exact", json!(false)))}}),
        json!({"op": "update_where", "model": "todos.TodoList", "query": {"filter": via_todos(lookup("done", "exact", json!(false)))}, "changes": {"title": "Shopping"}}),
        json!({"op": "delete_where", "model": "todos.TodoList", "query": {"filter": via_todos(lookup("title", "exact", json!("nothing")))}}),
    ]).await;
    // list 1 holds Ada's open todo; list 4 only the hidden one
    assert_eq!(answers[0], r#"{"id":1,"ok":{"count":1}}"#);
    assert_eq!(answers[1], r#"{"id":2,"ok":{"count":1}}"#);
    assert_eq!(
        answers[2],
        r#"{"id":3,"ok":{"deleted":{"total":0,"by_model":[]}}}"#
    );
    let log = log.lock().unwrap();
    assert!(
        !log.iter()
            .any(|l| l.split_whitespace().any(|w| w == "todos.Todo")),
        "no todo fetched to compose: {log:#?}"
    );
}

/// Ada's family with `n` todos of hers on list 1.
fn big(n: usize) -> MemoryStore {
    let s = base("Alpha", false);
    let rows: Vec<Value> = (0..n).map(|i| json!({"id": 1000 + i, "list_id": 1, "title": format!("t{i}"), "done": i % 2 == 0, "created_by_id": 1})).collect();
    s.load_json("todos.Todo", rows).unwrap();
    s.mark_all_complete().unwrap();
    s
}

/// R3: one small request of many steps into `Todo` (whose read rule crosses a relation): refused
/// at the limit of relation steps before any store call, in milliseconds, however many todos.
#[tokio::test(flavor = "multi_thread")]
async fn r3_many_steps_are_refused_before_any_store_call() {
    let store = big(20_000);
    for k in [9usize, 300] {
        let log = Mutex::new(Vec::new());
        let logged = Log {
            inner: &store,
            log: &log,
            prefix: "",
        };
        let steps: Vec<Value> = (0..k)
            .map(|i| via_todos(lookup("title", "exact", json!(format!("x{i}")))))
            .collect();
        let started = std::time::Instant::now();
        let answers = raw(&logged, &narrow_policy(), Limits::default(), &[
            json!({"op": "count", "model": "todos.TodoList", "query": {"filter": {"or": steps.clone()}}}),
            json!({"op": "update_where", "model": "todos.TodoList", "query": {"filter": {"or": steps}}, "changes": {"title": "x"}}),
        ]).await;
        let took = started.elapsed();
        for answer in &answers {
            assert!(
                answer.contains("too_large") && answer.contains("more than 16 relation steps"),
                "{answer}"
            );
        }
        assert!(
            log.lock().unwrap().is_empty(),
            "no store call: {:?}",
            log.lock().unwrap()
        );
        assert!(
            took < std::time::Duration::from_secs(1),
            "{k} steps took {took:?}"
        );
    }
    // eight steps of the request, each with the narrowing's own: sixteen, answered
    let steps: Vec<Value> = (0..8)
        .map(|i| via_todos(lookup("title", "exact", json!(format!("t{i}")))))
        .collect();
    let answers = raw(
        &store,
        &narrow_policy(),
        Limits::default(),
        &[json!({"op": "count", "model": "todos.TodoList", "query": {"filter": {"or": steps}}})],
    )
    .await;
    assert_eq!(answers[0], r#"{"id":1,"ok":{"count":1}}"#);
    // the limit is the server's
    let one: Vec<Value> = vec![via_todos(lookup("title", "exact", json!("t1")))];
    let answers = raw(
        &store,
        &narrow_policy(),
        Limits::default().relation_steps(1),
        &[json!({"op": "count", "model": "todos.TodoList", "query": {"filter": {"or": one}}})],
    )
    .await;
    assert!(
        answers[0].contains("more than 1 relation steps"),
        "{}",
        answers[0]
    );
}

/// R4: no cap on the rows a narrowing reaches: a family with 150 000 todos answers every request
/// with a step into them, as a family with three does.
#[tokio::test(flavor = "multi_thread")]
async fn r4_a_family_with_150000_todos() {
    let store = big(150_000);
    let answers = raw(&store, &narrow_policy(), Limits::default(), &[
        json!({"op": "count", "model": "todos.TodoList", "query": {"filter": via_todos(lookup("title", "exact", json!("t5")))}}),
        json!({"op": "list", "model": "todos.TodoList", "query": {"filter": {"not": via_todos(json!("all"))}}}),
        json!({"op": "update_where", "model": "todos.TodoList", "query": {"filter": via_todos(json!("all"))}, "changes": {"title": "Shopping"}}),
        json!({"op": "count", "model": "todos.Todo", "query": {}}),
    ]).await;
    assert_eq!(answers[0], r#"{"id":1,"ok":{"count":1}}"#);
    // list 4 holds only the todo Ada may not read: no todo of hers
    assert_eq!(
        answers[1],
        r#"{"id":2,"ok":{"rows":[{"family_id":1,"id":4,"title":"Empty"}]}}"#
    );
    assert_eq!(answers[2], r#"{"id":3,"ok":{"count":1}}"#);
    assert_eq!(answers[3], r#"{"id":4,"ok":{"count":150002}}"#);
}

/// R5 (M6): the error hook gets every error of a request whole, with the request's id and the
/// connection's number; the wire gets the request's id only.
static HOOKED: Mutex<Vec<(u64, u64, String)>> = Mutex::new(Vec::new());
fn hook(event: &django_orm_bridge::remote::ErrorEvent<'_>) {
    HOOKED.lock().unwrap().push((
        event.connection,
        event.request,
        format!("{:?}", event.error),
    ));
}
#[tokio::test(flavor = "multi_thread")]
async fn r5_the_error_hook() {
    let store = base("Alpha", false);
    let answers = raw(&store, &narrow_policy(), Limits::default().on_error(hook), &[
        json!({"op": "get", "model": "families.Family", "pk": 1}),
        json!({"op": "nope"}),
        json!({"op": "insert", "model": "todos.Todo", "new": {"id": 1, "list_id": 1, "title": "dup", "done": false}}),
        json!({"op": "get", "model": "todos.Todo", "pk": 1}),
    ]).await;
    assert_eq!(
        answers[2],
        r#"{"id":3,"error":{"kind":"conflict","request":3}}"#
    );
    let hooked = HOOKED.lock().unwrap().clone();
    let ids: Vec<u64> = hooked.iter().map(|(_, id, _)| *id).collect();
    assert_eq!(ids, [1, 2, 3]);
    assert!(
        hooked
            .iter()
            .all(|(connection, _, _)| *connection == hooked[0].0)
    );
    assert!(
        hooked[2].2.contains("a row with the key 1 exists already"),
        "{hooked:?}"
    );
}

/// R6: a store that panics inside a unit: what serve does, and the state of the MemoryStore after.
struct Panicking<'a> {
    inner: &'a MemoryStore,
}
struct PanicUnit<U> {
    unit: U,
}
struct PanicIn<'a, S> {
    inner: &'a S,
}
impl<U: AtomicUnit> AtomicUnit for PanicUnit<U> {
    type Output = U::Output;
    async fn run<S: Store>(self, store: &S) -> Result<U::Output, StoreError> {
        self.unit.run(&PanicIn { inner: store }).await
    }
}
macro_rules! pass {
    ($t:ty, $panics:expr) => {
        impl<'a, S: Store> Store for $t {
            async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
                self.inner.get(pk).await
            }
            async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
                self.inner.list(query).await
            }
            async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
                if $panics {
                    panic!("a bug in the store, after the unit's insert");
                }
                self.inner.count(query).await
            }
            async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
                self.inner.insert(new).await
            }
            async fn update<M: BridgeModel>(
                &self,
                pk: M::Pk,
                changes: M::Changes,
            ) -> Result<M, StoreError> {
                self.inner.update(pk, changes).await
            }
            async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
                self.inner.save(row).await
            }
            async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
                self.inner.delete::<M>(pk).await
            }
            async fn expression_values<M: BridgeModel>(
                &self,
                name: &str,
                pks: Vec<M::Pk>,
            ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
                self.inner.expression_values::<M>(name, pks).await
            }
            async fn update_where<M: BridgeModel>(
                &self,
                query: Query<M>,
                changes: M::Changes,
            ) -> Result<u64, StoreError> {
                self.inner.update_where(query, changes).await
            }
            async fn delete_where<M: BridgeModel>(
                &self,
                query: Query<M>,
            ) -> Result<Deleted, StoreError> {
                self.inner.delete_where(query).await
            }
            async fn atomic<U: AtomicUnit>(&self, unit: U) -> Result<U::Output, StoreError> {
                self.inner.atomic(PanicUnit { unit }).await
            }
        }
    };
}
pass!(PanicIn<'a, S>, true);
struct Outer<'a, S> {
    inner: &'a S,
}
pass!(Outer<'a, S>, false);

#[tokio::test(flavor = "multi_thread")]
async fn r6_a_panic_inside_a_unit() {
    let store = Arc::new(base("Alpha", false));
    let served = store.clone();
    let task = tokio::spawn(async move {
        let outer = Outer { inner: &*served };
        raw(&outer, &narrow_policy(), Limits::default(), &[
            // the insert is made, then the after-check (a count) panics
            json!({"op": "insert", "model": "todos.Todo", "new": {"id": 500, "list_id": 1, "title": "half", "done": false}}),
        ]).await
    });
    let ended = task.await;
    println!(
        "the serve task: {:?}",
        ended.as_ref().map(|_| ()).map_err(|e| e.is_panic())
    );
    assert!(ended.is_err(), "the panic ends the connection's task");
    // the store afterwards: the half-made insert undone, the gate free, reads and writes work
    assert_eq!(
        store.get::<Todo>(500).await.unwrap(),
        None,
        "the unit's insert is undone"
    );
    let after = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        store.insert::<Todo>(
            json!({"id": 501, "list_id": 1, "title": "next", "done": false, "created_by_id": 1})
                .as_object()
                .unwrap()
                .clone(),
        ),
    )
    .await;
    println!("a write after the panic: {after:?}");
    assert!(matches!(after, Ok(Ok(_))), "the store still writes");
}

/// R7 (M5): a write made on the outer store from inside one of its own units (a mistake an
/// application can make) is refused at once, instead of waiting for the unit forever.
struct Mistake<'a> {
    outer: &'a MemoryStore,
}
impl AtomicUnit for Mistake<'_> {
    type Output = ();
    async fn run<S: Store>(self, _store: &S) -> Result<(), StoreError> {
        self.outer
            .insert::<Todo>(
                json!({"id": 600, "list_id": 1, "title": "x", "done": false, "created_by_id": 1})
                    .as_object()
                    .unwrap()
                    .clone(),
            )
            .await?;
        Ok(())
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn r7_the_outer_store_used_inside_a_unit() {
    let store = base("Alpha", false);
    let done = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        store.atomic(Mistake { outer: &store }),
    )
    .await;
    match done {
        Ok(Err(StoreError::Refused(why))) => {
            assert!(why.contains("inside one of its own atomic units"), "{why}")
        }
        other => panic!("expected a refusal: {other:?}"),
    }
    assert_eq!(store.get::<Todo>(600).await.unwrap(), None);
    // the store works on
    store
        .insert::<Todo>(
            json!({"id": 601, "list_id": 1, "title": "next", "done": false, "created_by_id": 1})
                .as_object()
                .unwrap()
                .clone(),
        )
        .await
        .unwrap();
}

/// R8 (M5): `MemoryStore` has no isolation: a reader during a unit sees its writes, which are
/// undone if the unit fails (docs/stores.md says so).
struct Parked<'a> {
    seen: &'a tokio::sync::Notify,
    go: &'a tokio::sync::Notify,
}
impl AtomicUnit for Parked<'_> {
    type Output = ();
    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        store.insert::<Todo>(json!({"id": 700, "list_id": 2, "title": "planted", "done": false, "created_by_id": 1}).as_object().unwrap().clone()).await?;
        self.seen.notify_one();
        self.go.notified().await;
        Err(StoreError::Refused("todos.Todo: not allowed".to_owned()))
    }
}
#[tokio::test(flavor = "multi_thread")]
async fn r8_a_reader_sees_a_unit_that_is_undone() {
    let store = base("Alpha", false);
    let (seen, go) = (tokio::sync::Notify::new(), tokio::sync::Notify::new());
    let unit = store.atomic(Parked {
        seen: &seen,
        go: &go,
    });
    let reader = async {
        seen.notified().await;
        let during = store.get::<Todo>(700).await.unwrap();
        go.notify_one();
        during
    };
    let (ended, during) = tokio::join!(unit, reader);
    assert!(ended.is_err());
    assert!(during.is_some(), "a reader during the unit sees its write");
    assert_eq!(store.get::<Todo>(700).await.unwrap(), None, "undone after");
}

/// R9: "update but not read": a member may tick any todo of the family's lists, reads only the
/// todos they created. Can a bulk write's own condition read the fields of a todo it may not read?
fn tick_any_policy() -> Policy<Member> {
    let family = |m: &Member| Some(todo::LIST.via(todo_list::FAMILY_ID.is_in(fam(m))));
    Policy::deny_all()
        .read::<TodoList, _>(|m: &Member| Some(todo_list::FAMILY_ID.is_in(fam(m))))
        .read::<Todo, _>(|m: &Member| Some(todo::CREATED_BY_ID.exact(m.user)))
        .update::<Todo, _>(family)
        .delete::<Todo, _>(family)
        .set_on_insert(todo::CREATED_BY_ID, |m| Some(m.user))
}

#[tokio::test(flavor = "multi_thread")]
async fn r9_a_bulk_write_reads_what_the_caller_may_not() {
    let policy = tick_any_policy();
    let mut all = Vec::new();
    for title in ["Alpha", "Omega"] {
        let store = base(title, false);
        let guess = |prefix: &str| json!({"and": [lookup("id", "exact", json!(9)), lookup("title", "startswith", json!(prefix))]});
        let answers = raw(&store, &policy, Limits::default(), &[
            // the row itself: not readable
            json!({"op": "get", "model": "todos.Todo", "pk": 9}),
            json!({"op": "count", "model": "todos.Todo", "query": {"filter": lookup("id", "exact", json!(9))}}),
            // a fixed field named in a bulk write whose condition guesses the title
            json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": guess("A")}, "changes": {"created_by_id": 1}}),
            json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": guess("O")}, "changes": {"created_by_id": 1}}),
            // a move out of the rule, selected by the guess
            json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": guess("A")}, "changes": {"list_id": 2}}),
            json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": guess("O")}, "changes": {"list_id": 2}}),
        ]).await;
        println!("the hidden todo's title is {title}:");
        for a in &answers {
            println!("   {a}");
        }
        let rows = store.rows_json("todos.Todo").unwrap();
        println!(
            "   stored: {}",
            rows.iter().find(|r| r["id"] == json!(9)).unwrap()
        );
        all.push(answers);
    }
    assert_eq!(
        all[0], all[1],
        "ORACLE: the answers tell the hidden todo's title"
    );
}

/// R9's twin: `delete_where` with a delete rule wider than the read rule. Its condition selects
/// among the rows the caller may read: a guess at a hidden row's title deletes nothing and answers
/// as a wrong guess does.
#[tokio::test(flavor = "multi_thread")]
async fn r9_a_bulk_delete_reads_nothing_the_caller_may_not() {
    let policy = tick_any_policy();
    let mut all = Vec::new();
    for title in ["Alpha", "Omega"] {
        let store = base(title, false);
        let guess = |prefix: &str| json!({"and": [lookup("id", "exact", json!(9)), lookup("title", "startswith", json!(prefix))]});
        let answers = raw(&store, &policy, Limits::default(), &[
            json!({"op": "delete_where", "model": "todos.Todo", "query": {"filter": guess("A")}}),
            json!({"op": "delete_where", "model": "todos.Todo", "query": {"filter": guess("O")}}),
            json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": guess("A")}, "changes": {"done": true}}),
            json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": guess("O")}, "changes": {"done": true}}),
        ]).await;
        let rows = store.rows_json("todos.Todo").unwrap();
        let hidden = rows
            .iter()
            .find(|r| r["id"] == json!(9))
            .expect("the hidden todo is not deleted");
        assert_eq!(hidden["done"], json!(false), "nor changed");
        all.push(answers);
    }
    assert_eq!(
        all[0], all[1],
        "ORACLE: the answers tell the hidden todo's title"
    );
    assert_eq!(
        all[0][0],
        r#"{"id":1,"ok":{"deleted":{"total":0,"by_model":[]}}}"#
    );
    assert_eq!(all[0][2], r#"{"id":3,"ok":{"count":0}}"#);
    // the caller's own todos are still within reach of both
    let store = base("Alpha", false);
    let answers = raw(&store, &policy, Limits::default(), &[
        json!({"op": "update_where", "model": "todos.Todo", "query": {"filter": lookup("list_id", "exact", json!(1))}, "changes": {"done": true}}),
        json!({"op": "delete_where", "model": "todos.Todo", "query": {"filter": lookup("id", "exact", json!(1))}}),
    ]).await;
    assert_eq!(answers[0], r#"{"id":1,"ok":{"count":2}}"#);
    assert!(answers[1].contains(r#""total":1"#), "{}", answers[1]);
}

/// Raw texts sent one after the other; everything the server sent until it closed, and how serve ended.
async fn session<S: Store + Sync>(
    store: &S,
    policy: &Policy<Member>,
    limits: Limits,
    texts: Vec<String>,
) -> (Vec<String>, String) {
    let (mut near, far) = loopback();
    let me = Member {
        user: 1,
        families: vec![1],
    };
    let server = async {
        let r = serve(far, store, &Models, policy, me, limits).await;
        format!("{r:?}")
    };
    let client = async {
        let mut got = Vec::new();
        for text in texts {
            if near.send(text).await.is_err() {
                break;
            }
            match tokio::time::timeout(std::time::Duration::from_millis(300), near.recv()).await {
                Ok(Ok(Some(answer))) => got.push(answer),
                Ok(_) => {
                    got.push("<closed>".to_owned());
                    break;
                }
                Err(_) => got.push("<no answer>".to_owned()),
            }
        }
        near.close().await;
        drop(near);
        got
    };
    let (ended, got) = tokio::join!(server, client);
    (got, ended)
}

struct NoAtomic<'a> {
    inner: &'a MemoryStore,
}
impl Store for NoAtomic<'_> {
    async fn get<M: BridgeModel>(&self, pk: M::Pk) -> Result<Option<M>, StoreError> {
        self.inner.get(pk).await
    }
    async fn list<M: BridgeModel>(&self, query: Query<M>) -> Result<Vec<M>, StoreError> {
        self.inner.list(query).await
    }
    async fn count<M: BridgeModel>(&self, query: Query<M>) -> Result<u64, StoreError> {
        self.inner.count(query).await
    }
    async fn insert<M: BridgeModel>(&self, new: M::New) -> Result<M, StoreError> {
        self.inner.insert(new).await
    }
    async fn update<M: BridgeModel>(
        &self,
        pk: M::Pk,
        changes: M::Changes,
    ) -> Result<M, StoreError> {
        self.inner.update(pk, changes).await
    }
    async fn save<M: BridgeModel>(&self, row: M) -> Result<M, StoreError> {
        self.inner.save(row).await
    }
    async fn delete<M: BridgeModel>(&self, pk: M::Pk) -> Result<Deleted, StoreError> {
        self.inner.delete::<M>(pk).await
    }
    async fn expression_values<M: BridgeModel>(
        &self,
        name: &str,
        pks: Vec<M::Pk>,
    ) -> Result<Vec<(M::Pk, Value)>, StoreError> {
        self.inner.expression_values::<M>(name, pks).await
    }
    async fn update_where<M: BridgeModel>(
        &self,
        query: Query<M>,
        changes: M::Changes,
    ) -> Result<u64, StoreError> {
        self.inner.update_where(query, changes).await
    }
}

/// R10: claims of docs/remote.md, run.
#[tokio::test(flavor = "multi_thread")]
async fn r10_claims_of_the_page() {
    let hello = json!({"hello": {"protocol": 1, "schema": "family-todo"}}).to_string();
    let policy = narrow_policy().max_rows(2);
    let show = |name: &str, (got, ended): (Vec<String>, String)| {
        println!("-- {name}\n   serve: {ended}");
        for g in got {
            println!("   {}", &g[..g.len().min(260)]);
        }
    };
    let store = big(5);
    let s = |texts: Vec<Value>| {
        let mut all = vec![hello.clone()];
        all.extend(texts.into_iter().map(|t| t.to_string()));
        all
    };
    show(
        "1 an unknown key is an error, never ignored",
        session(
            &store,
            &policy,
            Limits::default(),
            s(vec![
                json!({"id": 1, "op": "get", "model": "todos.Todo", "pk": 1, "extra": 1}),
            ]),
        )
        .await,
    );
    show(
        "2 a message with no id that is not a request closes",
        session(
            &store,
            &policy,
            Limits::default(),
            s(vec![
                json!({"op": "get"}),
                json!({"id": 2, "op": "get", "model": "todos.Todo", "pk": 1}),
            ]),
        )
        .await,
    );
    show("3 a message over the limit", session(&store, &policy, Limits::default().message_bytes(200), s(vec![json!({"id": 1, "op": "get", "model": "todos.Todo", "pk": 1, "pad": "x".repeat(300)})])).await);
    show("4 list and update_where over max_rows (2), a slice answers", session(&store, &policy, Limits::default(), s(vec![
        json!({"id": 1, "op": "list", "model": "todos.Todo", "query": {}}),
        json!({"id": 2, "op": "update_where", "model": "todos.Todo", "query": {}, "changes": {"done": true}}),
        json!({"id": 3, "op": "list", "model": "todos.Todo", "query": {"limit": 2, "offset": 2}}),
        json!({"id": 4, "op": "count", "model": "todos.Todo", "query": {"filter": {"lookup": {"field": "done", "op": "exact", "value": true}}}}),
    ])).await);
    show(
        "5 subscribe, unsubscribe",
        session(
            &store,
            &policy,
            Limits::default(),
            s(vec![
                json!({"id": 1, "op": "subscribe", "model": "todos.Todo", "query": {}}),
                json!({"id": 2, "op": "unsubscribe", "subscription": 1}),
            ]),
        )
        .await,
    );
    show(
        "6 a first message that is not a hello",
        session(
            &store,
            &policy,
            Limits::default(),
            vec![json!({"id": 1, "op": "get", "model": "todos.Todo", "pk": 1}).to_string()],
        )
        .await,
    );
    show(
        "7 another schema, another protocol",
        session(
            &store,
            &policy,
            Limits::default(),
            vec![json!({"hello": {"protocol": 1, "schema": "5e1a"}}).to_string()],
        )
        .await,
    );
    show(
        "7b",
        session(
            &store,
            &policy,
            Limits::default(),
            vec![json!({"hello": {"protocol": 2, "schema": "family-todo"}}).to_string()],
        )
        .await,
    );
    show("8 delete_where of a slice; a delete of another family's list", session(&store, &policy, Limits::default(), s(vec![
        json!({"id": 1, "op": "delete_where", "model": "todos.Todo", "query": {"limit": 1}}),
        json!({"id": 2, "op": "delete", "model": "todos.TodoList", "pk": 2}),
    ])).await);
    let plain = NoAtomic { inner: &store };
    show("9 a store without atomic refuses every write (reads answer)", session(&plain, &policy, Limits::default(), s(vec![
        json!({"id": 1, "op": "insert", "model": "todos.Todo", "new": {"list_id": 1, "title": "n", "done": false}}),
        json!({"id": 2, "op": "delete", "model": "todos.Todo", "pk": 1}),
        json!({"id": 3, "op": "get", "model": "todos.Todo", "pk": 1}),
    ])).await);
    show("10 expression_values of more than 100000 keys; rows' keys in alphabetical order", session(&store, &policy, Limits::default().message_bytes(4 << 20), s(vec![
        json!({"id": 1, "op": "expression_values", "model": "todos.TodoList", "name": "open_count", "pks": (0..100_001).collect::<Vec<i64>>()}),
        json!({"id": 2, "op": "get", "model": "todos.Todo", "pk": 1}),
    ])).await);
    show(
        "11 the same id twice in flight; a second hello",
        session(
            &store,
            &policy,
            Limits::default(),
            s(vec![
                json!({"id": 7, "op": "get", "model": "todos.Todo", "pk": 1}),
                json!({"id": 7, "op": "get", "model": "todos.Todo", "pk": 2}),
                json!({"hello": {"protocol": 1, "schema": "family-todo"}}),
            ]),
        )
        .await,
    );
}

/// M4: a request within the limits whose composed query is over them is refused with a text
/// that says the policy's narrowings count, before any store call.
#[tokio::test(flavor = "multi_thread")]
async fn r11_a_size_refusal_counts_the_narrowings() {
    let store = base("Alpha", false);
    let log = Mutex::new(Vec::new());
    let logged = Log {
        inner: &store,
        log: &log,
        prefix: "",
    };
    let mut parts: Vec<Value> = (0..996).map(|i| lookup("id", "exact", json!(i))).collect();
    parts.push(via_todos(lookup("title", "exact", json!("x"))));
    let answers = raw(
        &logged,
        &narrow_policy(),
        Limits::default(),
        &[json!({"op": "count", "model": "todos.TodoList", "query": {"filter": {"or": parts}}})],
    )
    .await;
    assert!(
        answers[0].contains("more than 1000 condition nodes, the policy's narrowings included"),
        "{}",
        answers[0]
    );
    assert!(log.lock().unwrap().is_empty());
}

/// M9: a peer that sends no hello, or stays idle, loses the connection.
#[tokio::test(flavor = "multi_thread")]
async fn r12_a_silent_peer_loses_the_connection() {
    use django_orm_bridge::remote::ServeError;
    let store = base("Alpha", false);
    let policy = narrow_policy();
    let short = std::time::Duration::from_millis(50);
    let (mut near, far) = loopback();
    let me = Member {
        user: 1,
        families: vec![1],
    };
    let ended = serve(
        far,
        &store,
        &Models,
        &policy,
        me,
        Limits::default().hello_timeout(short),
    )
    .await;
    assert!(
        matches!(ended, Err(ServeError::Timeout { .. })),
        "{ended:?}"
    );
    assert!(
        near.recv()
            .await
            .unwrap()
            .unwrap()
            .contains("the peer sent nothing within")
    );

    let (mut near, far) = loopback();
    let me = Member {
        user: 1,
        families: vec![1],
    };
    let server = serve(
        far,
        &store,
        &Models,
        &policy,
        me,
        Limits::default().idle_timeout(short),
    );
    let client = async {
        near.send(json!({"hello": {"protocol": 1, "schema": "family-todo"}}).to_string())
            .await
            .unwrap();
        near.recv().await.unwrap().unwrap();
        near.send(json!({"id": 1, "op": "count", "model": "todos.Todo", "query": {}}).to_string())
            .await
            .unwrap();
        let answer = near.recv().await.unwrap().unwrap();
        let closing = near.recv().await.unwrap().unwrap();
        (answer, closing)
    };
    let (ended, (answer, closing)) = tokio::join!(server, client);
    assert_eq!(answer, r#"{"id":1,"ok":{"count":2}}"#);
    assert!(
        closing.contains("the peer sent nothing within"),
        "{closing}"
    );
    assert!(
        matches!(ended, Err(ServeError::Timeout { .. })),
        "{ended:?}"
    );
}
