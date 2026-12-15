//! No answer of `serve` carries a stored value or the key of another row (review I2): rows the
//! caller may not read hold marker values (in their keys and their text), and a battery of
//! requests that reach every refusal the stores give (PROTECT, RESTRICT, a key change, a conflict,
//! a member not held, a cascade, a planted or moved row) is checked: no marker in any answer.

#![cfg(feature = "remote")]

mod library;

use std::sync::Arc;

use django_orm_bridge::remote::protocol::{Hello, Op, Request, Welcome};
use django_orm_bridge::remote::transport::{Loopback, Transport, loopback};
use django_orm_bridge::remote::{Dispatch, Limits, ModelVisitor, Policy, serve};
use django_orm_bridge::{BridgeModel, ModelMeta, Q, RawQuery, Value};
use library::{Author, Badge, Book, BookTags, Loan, Note, Review, Tag, book};
use serde_json::json;

static LIBRARY: std::sync::LazyLock<Vec<&'static ModelMeta>> =
    std::sync::LazyLock::new(|| library::REGISTRY.iter().collect());

struct Library;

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
        &LIBRARY
    }
}

const MARKERS: [&str; 4] = ["777777", "777778", "777779", "MARKER"];

/// Reads: author 1's books only; deletes and updates of everything (so the store's own refusals
/// are reached), no read of the marked rows.
fn policy() -> Policy<()> {
    let all = |p: Policy<()>| p;
    all(Policy::deny_all())
        .read::<Book, _>(|_| Some(book::AUTHOR_ID.exact(1)))
        .read::<Author, _>(|_| Some(library::author::ID.exact(1)))
        .expression::<Author>("book_count")
        .insert::<Book, _>(|_| Some(Q::all()))
        .update::<Book, _>(|_| Some(Q::all()))
        .delete::<Book, _>(|_| Some(Q::all()))
        .delete::<Author, _>(|_| Some(Q::all()))
        .delete::<Note, _>(|_| Some(Q::all()))
        .update::<Review, _>(|_| Some(Q::all()))
        .update::<Badge, _>(|_| Some(Q::all()))
        .delete::<Loan, _>(|_| Some(Q::all()))
}

async fn connected() -> Loopback {
    let store = library::store();
    store
        .load_json(
            "library.Author",
            [json!({"id": 9, "name": "MARKER author", "born": null, "home": null})],
        )
        .unwrap();
    store
        .load_json(
            "library.Book",
            [json!({"id": 777777, "author_id": 9, "title": "MARKER-SECRET", "pages": 777778, "price": "7.77"})],
        )
        .unwrap();
    // a note RESTRICTing author 9 through a book not deleted with it, a loan PROTECTing the book
    store
        .load_json(
            "library.Note",
            [json!({"id": 777778, "author_id": 9, "book_id": 1})],
        )
        .unwrap();
    store
        .load_json("library.Loan", [json!({"id": 777779, "book_id": 777777})])
        .unwrap();
    let store = Arc::new(store);
    let (mut near, far) = loopback();
    tokio::spawn(
        async move { serve(far, &*store, &Library, &policy(), (), Limits::default()).await },
    );
    near.send(
        serde_json::to_string(&Hello {
            protocol: 1,
            schema: "library".into(),
        })
        .unwrap(),
    )
    .await
    .unwrap();
    let welcome: Welcome = serde_json::from_str(&near.recv().await.unwrap().unwrap()).unwrap();
    assert!(matches!(welcome, Welcome::Accepted { .. }));
    near
}

fn raw(value: Value) -> RawQuery {
    serde_json::from_value(value).unwrap()
}

#[tokio::test]
async fn no_answer_carries_a_stored_value_or_another_rows_key() {
    let mut peer = connected().await;
    let b = || "library.Book".to_owned();
    let a = || "library.Author".to_owned();
    let ops = vec![
        // PROTECT (a loan of the marked book), through a delete of its author and of the book
        Op::Delete {
            model: a(),
            pk: json!(9),
        },
        Op::Delete {
            model: b(),
            pk: json!(777777),
        },
        Op::DeleteWhere {
            model: b(),
            query: raw(
                json!({"filter": {"lookup": {"field": "author_id", "op": "exact", "value": 9}}}),
            ),
        },
        // a key change, on the marked row and on mine
        Op::Update {
            model: b(),
            pk: json!(777777),
            changes: json!({"id": 5}),
        },
        Op::Update {
            model: b(),
            pk: json!(1),
            changes: json!({"id": 777777}),
        },
        // a conflict on the marked key
        Op::Insert {
            model: b(),
            new: json!({"id": 777777, "author_id": 1, "title": "x"}),
        },
        Op::Save {
            model: b(),
            row: json!({"id": 777777, "author_id": 1, "title": "x", "pages": null, "price": null}),
        },
        // reads that cannot see it
        Op::Get {
            model: b(),
            pk: json!(777777),
        },
        Op::List {
            model: b(),
            query: raw(
                json!({"filter": {"lookup": {"field": "title", "op": "contains", "value": "SECRET"}}}),
            ),
        },
        Op::Count {
            model: b(),
            query: RawQuery::default(),
        },
        Op::List {
            model: a(),
            query: raw(json!({"order": [{"member": {"name": "book_count", "desc": true}}]})),
        },
        Op::ExpressionValues {
            model: a(),
            name: "book_count".into(),
            pks: vec![json!(9), json!(1)],
        },
        Op::List {
            model: a(),
            query: raw(
                json!({"filter": {"via": {"relation": "books", "cond": {"lookup": {"field": "pages", "op": "gt", "value": 777777}}}}}),
            ),
        },
        // a value of the wrong type for the marked row's field
        Op::Update {
            model: b(),
            pk: json!(777777),
            changes: json!({"pages": "x"}),
        },
        Op::UpdateWhere {
            model: b(),
            query: RawQuery::default(),
            changes: json!({"author_id": 9}),
        },
        // RESTRICT: with the loan gone, author 9 is held by the note on book 1, which stays
        Op::Delete {
            model: "library.Loan".into(),
            pk: json!(777779),
        },
        Op::Delete {
            model: a(),
            pk: json!(9),
        },
    ];
    for (id, op) in ops.into_iter().enumerate() {
        let text = serde_json::to_string(&Request {
            id: id as u64 + 1,
            op,
        })
        .unwrap();
        let request = text.clone();
        peer.send(text).await.unwrap();
        let answer = peer.recv().await.unwrap().unwrap();
        for marker in MARKERS {
            // the caller's own request may name it; the answer to it adds nothing of the data
            if request.contains(marker) {
                continue;
            }
            assert!(!answer.contains(marker), "{request}\n -> {answer}");
        }
        // and no answer names a stored value of the marked rows, whatever the request
        assert!(
            !answer.contains("MARKER") && !answer.contains("777778") && !answer.contains("777779"),
            "{request}\n -> {answer}"
        );
    }
}
