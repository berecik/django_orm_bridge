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

/// The rows of every model, each table in key order (an undone write may move a row's position).
async fn rows(store: &MemoryStore) -> Vec<Vec<serde_json::Value>> {
    library::REGISTRY
        .iter()
        .map(|m| {
            let mut rows = store.rows_json(m.label).unwrap();
            rows.sort_by_key(|r| r.to_string());
            rows
        })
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

/// Review: a SET_NULL that moves a row out of the caller's narrowing is refused and undone.
#[tokio::test]
async fn a_set_null_that_leaves_the_update_rule_is_undone() {
    const REVIEW_BOOK: Field<Review, Option<i64>> = Field::new("book_id");
    let store = Arc::new(library::store());
    let before = rows(&store).await;
    // reviews may be updated while they point to a book: the delete would null book 1's review
    let policy = Policy::deny_all()
        .delete::<Book, _>(|_| all())
        .delete::<Note, _>(|_| all())
        .update::<Review, _>(|_| Some(REVIEW_BOOK.isnull(false)));
    let remote = client(store.clone(), policy).await;
    assert_eq!(
        remote.delete::<Book>(1).await.unwrap_err(),
        refused("library.Book")
    );
    assert_eq!(rows(&store).await, before);
}

// --- an explicit through model --------------------------------------------------------------------

mod clubs {
    use django_orm_bridge::{
        BridgeModel, DefaultOrdering, FieldKind, FieldMeta, OnDelete, RelationKind, RelationMeta,
        Through,
    };
    use serde_json::{Map, Value};

    const INT: FieldKind = FieldKind::Int { bits: 64 };

    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Club {
        pub id: i64,
    }
    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Person {
        pub id: i64,
    }
    /// An explicit through model: a membership with a role of its own.
    #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
    pub struct Membership {
        pub id: i64,
        pub club_id: i64,
        pub person_id: i64,
        pub role: String,
    }

    const CLUB_FIELDS: &[FieldMeta] = &[FieldMeta::new("id", "id", INT, false)];
    const PERSON_FIELDS: &[FieldMeta] = &[FieldMeta::new("id", "id", INT, false)];
    const MEMBERSHIP_FIELDS: &[FieldMeta] = &[
        FieldMeta::new("id", "id", INT, false),
        FieldMeta::new("club_id", "club_id", INT, false),
        FieldMeta::new("person_id", "person_id", INT, false),
        FieldMeta::new("role", "role", FieldKind::Text, false),
    ];

    macro_rules! model {
        ($name:ident, $label:literal, $fields:expr, $relations:expr) => {
            impl BridgeModel for $name {
                type Pk = i64;
                type New = Map<String, Value>;
                type Changes = Map<String, Value>;
                const LABEL: &'static str = $label;
                const TABLE: &'static str = $label;
                const PK: &'static str = "id";
                const FIELDS: &'static [FieldMeta] = $fields;
                const RELATIONS: &'static [RelationMeta] = $relations;
                const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[]);
                fn pk(&self) -> i64 {
                    self.id
                }
            }
        };
    }

    model!(
        Club,
        "clubs.Club",
        CLUB_FIELDS,
        &[RelationMeta::new(
            "members",
            RelationKind::ManyToMany,
            "clubs.Person",
            PERSON_FIELDS
        )
        .on("id", "id", "id", "id")
        .through(Through::new(
            "clubs.Membership",
            "clubs_membership",
            ("club_id", "club_id"),
            ("person_id", "person_id")
        ))]
    );
    model!(Person, "clubs.Person", PERSON_FIELDS, &[]);
    model!(
        Membership,
        "clubs.Membership",
        MEMBERSHIP_FIELDS,
        &[
            RelationMeta::new("club", RelationKind::ForeignKey, "clubs.Club", CLUB_FIELDS)
                .on("club_id", "club_id", "id", "id")
                .on_delete(OnDelete::Cascade),
            RelationMeta::new(
                "person",
                RelationKind::ForeignKey,
                "clubs.Person",
                PERSON_FIELDS
            )
            .on("person_id", "person_id", "id", "id")
            .on_delete(OnDelete::Cascade),
        ]
    );

    pub static REGISTRY: &[django_orm_bridge::ModelMeta] =
        &[Club::META, Person::META, Membership::META];
}

struct Clubs;

static CLUB_MODELS: std::sync::LazyLock<Vec<&'static ModelMeta>> =
    std::sync::LazyLock::new(|| clubs::REGISTRY.iter().collect());

impl Dispatch for Clubs {
    fn visit<V: ModelVisitor>(&self, label: &str, visitor: V) -> Result<V::Output, V> {
        Ok(match label {
            "clubs.Club" => visitor.visit::<clubs::Club>(),
            "clubs.Person" => visitor.visit::<clubs::Person>(),
            "clubs.Membership" => visitor.visit::<clubs::Membership>(),
            _ => return Err(visitor),
        })
    }
    fn schema(&self) -> &'static str {
        "clubs"
    }
    fn model(&self, label: &str) -> Option<&'static ModelMeta> {
        clubs::REGISTRY.iter().find(|m| m.label == label)
    }
    fn models(&self) -> &'static [&'static ModelMeta] {
        &CLUB_MODELS
    }
}

/// Review: only an auto-created link table follows its rows without a rule; an explicit through
/// model (a membership with a role) needs the caller's delete rule like any CASCADE child.
#[tokio::test]
async fn an_explicit_through_model_needs_its_delete_rule() {
    let store = Arc::new(MemoryStore::new(clubs::REGISTRY));
    store
        .load_json("clubs.Club", [serde_json::json!({"id": 1})])
        .unwrap();
    store
        .load_json("clubs.Person", [serde_json::json!({"id": 1})])
        .unwrap();
    store
        .load_json(
            "clubs.Membership",
            [serde_json::json!({"id": 1, "club_id": 1, "person_id": 1, "role": "chair"})],
        )
        .unwrap();
    store.mark_all_complete().unwrap();
    let connect = |policy: Policy<()>| {
        let store = store.clone();
        async move {
            let (near, far) = loopback();
            tokio::spawn(async move {
                serve(far, &*store, &Clubs, &policy, (), Limits::default()).await
            });
            let (remote, driver) = RemoteStore::connect(near, "clubs").await.unwrap();
            tokio::spawn(driver);
            remote
        }
    };
    let clubs_only = || Policy::deny_all().delete::<clubs::Club, _>(|_| all());
    let remote = connect(clubs_only()).await;
    assert_eq!(
        remote.delete::<clubs::Club>(1).await.unwrap_err(),
        refused("clubs.Club")
    );
    assert_eq!(
        store
            .count(Query::<clubs::Membership>::all())
            .await
            .unwrap(),
        1
    );
    let remote = connect(clubs_only().delete::<clubs::Membership, _>(|_| all())).await;
    assert_eq!(remote.delete::<clubs::Club>(1).await.unwrap().total, 0); // nothing readable
    assert_eq!(
        store
            .count(Query::<clubs::Membership>::all())
            .await
            .unwrap(),
        0
    );
}
