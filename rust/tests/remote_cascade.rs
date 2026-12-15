//! A remote delete and what it cascades into (feature `remote`): Django's `on_delete` reaches rows
//! of other models, so each of them must be within the caller's rules too: a CASCADE child within
//! its model's delete rule, a SET_NULL or SET_DEFAULT row within its update rule (the field not
//! read-only). Otherwise the whole request is refused with the standard text and nothing is
//! deleted. The answer counts only the models the caller may read. On a `MemoryStore` here; on
//! `SeaOrmStore` in the end-to-end proof.

#![cfg(feature = "remote")]

mod library;

use std::sync::Arc;

use django_orm_bridge::remote::transport::loopback;
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, RemoteStore, serve};
use django_orm_bridge::{
    BridgeModel, Deleted, Field, MemoryStore, ModelMeta, Q, Query, Store, StoreError,
};
use library::{Author, Badge, Book, BookTags, Loan, Note, Review, Tag, book};

const NOTE_ID: Field<Note, i64> = Field::new("id");

struct Library;

static MODELS: std::sync::LazyLock<Vec<&'static ModelMeta>> =
    std::sync::LazyLock::new(|| library::REGISTRY.iter().collect());

impl Dispatch for Library {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        Ok(match label {
            "library.Author" => visitor.visit::<Author>(),
            "library.Book" => visitor.visit::<Book>(),
            "library.Tag" => visitor.visit::<Tag>(),
            "library.BookTags" => visitor.visit::<BookTags>(),
            "library.Review" => visitor.visit::<Review>(),
            "library.Loan" => visitor.visit::<Loan>(),
            "library.Note" => visitor.visit::<Note>(),
            "library.Badge" => visitor.visit::<Badge>(),
            _ => return Err(visitor),
        })
    }
    fn schema(&self) -> &'static str {
        "library"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        library::REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        &MODELS
    }
}

fn all<M: BridgeModel>() -> Option<Q<M>> {
    Some(Q::all())
}

/// Books deletable; reviews (SET_NULL) updatable; notes (CASCADE) deletable; only books readable.
fn books_and_their_rows() -> Policy<()> {
    Policy::deny_all()
        .read::<Book, _>(|_| all())
        .delete::<Book, _>(|_| all())
        .update::<Review, _>(|_| all())
        .delete::<Note, _>(|_| all())
}

/// A client on a server of `store` under `policy`.
async fn client(store: Arc<MemoryStore>, policy: Policy<()>) -> RemoteStore {
    let (near, far) = loopback();
    tokio::spawn(
        async move { serve(far, &*store, &Library, &policy, (), Limits::default()).await },
    );
    let (remote, driver) = RemoteStore::connect(near, "library").await.unwrap();
    tokio::spawn(driver);
    remote
}

fn refused(label: &str) -> StoreError {
    StoreError::Refused(format!("{label}: not allowed"))
}

async fn rows(store: &MemoryStore) -> Vec<Vec<serde_json::Value>> {
    library::REGISTRY
        .iter()
        .map(|m| store.rows_json(m.label).unwrap())
        .collect()
}

#[tokio::test]
async fn a_delete_whose_cascade_is_within_the_rules() {
    let store = Arc::new(library::store());
    let remote = client(store.clone(), books_and_their_rows()).await;
    // book 1: its tag links follow it, its note is deleted, its review's key set to NULL
    let deleted = remote.delete::<Book>(1).await.unwrap();
    // the answer counts only the models the caller may read
    assert_eq!(
        deleted,
        Deleted::from_counts([("library.Book".to_owned(), 1)])
    );
    assert_eq!(store.get::<Book>(1).await.unwrap(), None);
    assert_eq!(store.get::<Note>(1).await.unwrap(), None);
    assert_eq!(store.get::<Review>(1).await.unwrap().unwrap().book_id, None);
    assert_eq!(store.count(Query::<BookTags>::all()).await.unwrap(), 2);
    // a book with nothing pointing to it
    assert_eq!(remote.delete::<Book>(2).await.unwrap().total, 1);
}

#[tokio::test]
async fn a_child_outside_its_rule_refuses_the_whole_delete() {
    let store = Arc::new(library::store());
    let before = rows(&store).await;
    // the note of book 1 is not within the note rule
    let policy = Policy::deny_all()
        .read::<Book, _>(|_| all())
        .delete::<Book, _>(|_| all())
        .update::<Review, _>(|_| all())
        .delete::<Note, _>(|_| Some(NOTE_ID.exact(99)));
    let remote = client(store.clone(), policy).await;
    assert_eq!(
        remote.delete::<Book>(1).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(rows(&store).await, before);
    // the same text as a delete with no rule at all
    let remote = client(store.clone(), Policy::deny_all().read::<Book, _>(|_| all())).await;
    assert_eq!(
        remote.delete::<Book>(1).await.unwrap_err(),
        refused("library.Book")
    );
}

#[tokio::test]
async fn a_cascade_into_a_model_without_a_rule_is_refused() {
    let store = Arc::new(library::store());
    let before = rows(&store).await;
    // author 1 cascades to books 1 and 2, and from book 1 to its note: notes have no rule
    let policy = Policy::deny_all()
        .delete::<Author, _>(|_| all())
        .delete::<Book, _>(|_| all())
        .update::<Review, _>(|_| all());
    let remote = client(store.clone(), policy).await;
    assert_eq!(
        remote.delete::<Author>(1).await.unwrap_err(),
        refused("library.Author")
    );
    assert_eq!(rows(&store).await, before);
}

#[tokio::test]
async fn a_set_null_needs_the_update_rule() {
    let store = Arc::new(library::store());
    let before = rows(&store).await;
    // book 1's review is set to NULL: reviews have no update rule
    let policy = Policy::deny_all()
        .delete::<Book, _>(|_| all())
        .delete::<Note, _>(|_| all());
    let remote = client(store.clone(), policy).await;
    assert_eq!(
        remote.delete::<Book>(1).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(rows(&store).await, before);
    // nor may a field the caller cannot set be set by a delete
    let policy = books_and_their_rows().readonly_fields::<Review>(["book_id"]);
    let remote = client(store.clone(), policy).await;
    assert_eq!(
        remote.delete::<Book>(1).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(rows(&store).await, before);
}

#[tokio::test]
async fn delete_where_follows_the_same_rules() {
    let store = Arc::new(library::store());
    let before = rows(&store).await;
    let tea = || {
        Query::<Book>::all()
            .filter(book::TITLE.icontains("tea"))
            .unwrap()
    };
    let policy = Policy::deny_all()
        .read::<Book, _>(|_| all())
        .delete::<Book, _>(|_| all());
    let remote = client(store.clone(), policy).await;
    // book 1 (tea) has a note and a review: no rules for them
    assert_eq!(
        remote.delete_where(tea()).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(rows(&store).await, before);
    let remote = client(store.clone(), books_and_their_rows()).await;
    let deleted = remote.delete_where(tea()).await.unwrap();
    assert_eq!(
        deleted,
        Deleted::from_counts([("library.Book".to_owned(), 2)])
    );
    assert_eq!(store.count(tea()).await.unwrap(), 0);
}
