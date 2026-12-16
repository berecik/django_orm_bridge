//! 0.5.1 (I): many `RemoteStore` calls in one async function run on a thread with the default
//! stack of 2 MiB in a debug build. A call's future was held whole in its caller (560 to 1 136
//! bytes for the small models of the tests, more with a row or its changes inside), and a debug
//! build keeps a slot of the caller's one stack frame for every call and for every move of its
//! future: an application's long test overflowed the stack until it boxed each call itself. The
//! store boxes its futures now: a call costs its caller a pointer.
//!
//! The model here is as wide as an application's (a key and twenty text columns), the function
//! 640 calls long: it needs more than 2 MiB with 0.5.0's futures.

#![cfg(feature = "remote")]

use std::sync::Arc;

use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, Field, FieldKind, FieldMeta, MemoryStore, ModelMeta, Query,
    QuerySet, RelationMeta, Store, StoreError,
};

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Card {
    pub id: i64,
    pub f00: String,
    pub f01: String,
    pub f02: String,
    pub f03: String,
    pub f04: String,
    pub f05: String,
    pub f06: String,
    pub f07: String,
    pub f08: String,
    pub f09: String,
    pub f10: String,
    pub f11: String,
    pub f12: String,
    pub f13: String,
    pub f14: String,
    pub f15: String,
    pub f16: String,
    pub f17: String,
    pub f18: String,
    pub f19: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct NewCard {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    pub f00: String,
    pub f01: String,
    pub f02: String,
    pub f03: String,
    pub f04: String,
    pub f05: String,
    pub f06: String,
    pub f07: String,
    pub f08: String,
    pub f09: String,
    pub f10: String,
    pub f11: String,
    pub f12: String,
    pub f13: String,
    pub f14: String,
    pub f15: String,
    pub f16: String,
    pub f17: String,
    pub f18: String,
    pub f19: String,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CardChanges {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f00: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f01: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f02: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f03: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f04: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f05: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f06: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f07: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f08: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f09: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f10: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f11: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f12: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f13: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f14: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f15: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f16: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f17: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f18: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub f19: Option<String>,
}

impl BridgeModel for Card {
    type Pk = i64;
    type New = NewCard;
    type Changes = CardChanges;
    const LABEL: &'static str = "cards.Card";
    const TABLE: &'static str = "cards_card";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false).generated(),
        FieldMeta::new("f00", "f00", FieldKind::Text, false),
        FieldMeta::new("f01", "f01", FieldKind::Text, false),
        FieldMeta::new("f02", "f02", FieldKind::Text, false),
        FieldMeta::new("f03", "f03", FieldKind::Text, false),
        FieldMeta::new("f04", "f04", FieldKind::Text, false),
        FieldMeta::new("f05", "f05", FieldKind::Text, false),
        FieldMeta::new("f06", "f06", FieldKind::Text, false),
        FieldMeta::new("f07", "f07", FieldKind::Text, false),
        FieldMeta::new("f08", "f08", FieldKind::Text, false),
        FieldMeta::new("f09", "f09", FieldKind::Text, false),
        FieldMeta::new("f10", "f10", FieldKind::Text, false),
        FieldMeta::new("f11", "f11", FieldKind::Text, false),
        FieldMeta::new("f12", "f12", FieldKind::Text, false),
        FieldMeta::new("f13", "f13", FieldKind::Text, false),
        FieldMeta::new("f14", "f14", FieldKind::Text, false),
        FieldMeta::new("f15", "f15", FieldKind::Text, false),
        FieldMeta::new("f16", "f16", FieldKind::Text, false),
        FieldMeta::new("f17", "f17", FieldKind::Text, false),
        FieldMeta::new("f18", "f18", FieldKind::Text, false),
        FieldMeta::new("f19", "f19", FieldKind::Text, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
    fn pk(&self) -> i64 {
        self.id
    }
}

const ID: Field<Card, i64> = Field::new("id");
const F00: Field<Card, String> = Field::new("f00");
static REGISTRY: &[ModelMeta] = &[Card::META];
static MODELS: &[&ModelMeta] = &[&Card::META];

struct Cards;

impl Dispatch for Cards {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        match label {
            "cards.Card" => Ok(visitor.visit::<Card>()),
            _ => Err(visitor),
        }
    }
    fn schema(&self) -> &'static str {
        "cards"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        MODELS
    }
}

macro_rules! five_times {
    ($($body:tt)*) => { $($body)* $($body)* $($body)* $($body)* $($body)* };
}

macro_rules! four_times {
    ($($body:tt)*) => { $($body)* $($body)* $($body)* $($body)* };
}

/// 80 times the calls of a front's screen: 640 calls in one async function, as an application's
/// long test has them. With 0.5.0's futures it needs between 2 and 2.25 MiB of stack in a debug
/// build (measured on aarch64-apple-darwin, Rust 1.96), with the boxed ones between 1 and 1.125
/// MiB: what is left is the caller's own (the queries and the changes it builds, the rows it is
/// answered).
async fn many_calls(store: &RemoteStore) -> Result<usize, StoreError> {
    let mut seen = 0;
    five_times! { four_times! { four_times! { {
        let own = || Query::<Card>::all().filter(ID.exact(1)).unwrap();
        let changes = || CardChanges {
            f00: Some("changed".to_owned()),
            ..CardChanges::default()
        };
        seen += store.count(own()).await? as usize;
        seen += QuerySet::<Card, _>::new(store).filter(F00.exact("changed")).count().await? as usize;
        seen += store.update_where(own(), changes()).await? as usize;
        seen += store.update::<Card>(1, changes()).await?.f00.len();
        seen += store.list(own()).await?.len();
        seen += usize::from(store.get::<Card>(0).await?.is_none());
        seen += store.delete_where(Query::<Card>::all().filter(ID.exact(0)).unwrap()).await?.total as usize;
        seen += store.delete::<Card>(0).await?.total as usize;
    } } } }
    Ok(seen)
}

/// The size of each future a caller holds: a pointer, whatever the model.
#[test]
fn a_call_costs_its_caller_a_pointer() {
    let (near, _far) = loopback();
    let (store, _driver) = RemoteStore::new(near, "cards");
    let pointer = std::mem::size_of::<usize>();
    let all = Query::<Card>::all;
    assert_eq!(std::mem::size_of_val(&store.get::<Card>(1)), pointer);
    assert_eq!(std::mem::size_of_val(&store.list(all())), pointer);
    assert_eq!(std::mem::size_of_val(&store.count(all())), pointer);
    assert_eq!(
        std::mem::size_of_val(&store.insert::<Card>(NewCard::default())),
        pointer
    );
    assert_eq!(
        std::mem::size_of_val(&store.update::<Card>(1, CardChanges::default())),
        pointer
    );
    assert_eq!(std::mem::size_of_val(&store.save(Card::default())), pointer);
    assert_eq!(std::mem::size_of_val(&store.delete::<Card>(1)), pointer);
    assert_eq!(
        std::mem::size_of_val(&store.update_where(all(), CardChanges::default())),
        pointer
    );
    assert_eq!(std::mem::size_of_val(&store.delete_where(all())), pointer);
    assert_eq!(
        std::mem::size_of_val(&store.expression_values::<Card>("x", Vec::new())),
        pointer
    );
    // a queryset's future holds its query beside the store's
    let cards = QuerySet::<Card, _>::new(&store).filter(F00.exact("x"));
    assert!(std::mem::size_of_val(&cards.to_vec()) <= 320);
}

#[test]
fn many_calls_in_one_async_function_fit_a_default_stack() {
    // the server on a thread of its own: only the client's stack is measured
    let (near, far) = loopback();
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        runtime.block_on(async {
            let store = Arc::new(MemoryStore::new(REGISTRY));
            let card = serde_json::to_value(Card {
                id: 1,
                ..Card::default()
            });
            store.load_json("cards.Card", [card.unwrap()]).unwrap();
            store.mark_all_complete().unwrap();
            let policy = Policy::<()>::allow_all(&Cards, MODELS);
            let _ = serve(far, &*store, &Cards, &policy, (), Limits::default()).await;
        });
    });
    // the default stack of a spawned thread (2 MiB), whatever RUST_MIN_STACK says
    let client = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .build()
                .unwrap();
            runtime.block_on(async {
                let (store, driver) = RemoteStore::connect(near, "cards").await.unwrap();
                let driver = tokio::spawn(driver);
                let seen = many_calls(&store).await.unwrap();
                drop(store);
                assert_eq!(driver.await.unwrap(), Ok(()));
                seen
            })
        })
        .unwrap();
    let seen = client.join().expect("the calls fit the stack");
    assert!(seen >= 80 * 3, "{seen}");
    server.join().unwrap();
}
