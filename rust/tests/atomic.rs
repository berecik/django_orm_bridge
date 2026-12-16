//! `Store::atomic` on `MemoryStore`: a unit's writes kept when it succeeds and undone when it
//! fails or is dropped; a unit nested in a unit is a savepoint, as on `SeaOrmStore` (its failure
//! undoes its own writes, the outer unit goes on); a write made meanwhile outside the unit is kept.

mod library;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use django_orm_bridge::{AtomicUnit, MemoryStore, Query, Store, StoreError};
use library::{Book, book, row};
use serde_json::json;

async fn titles(store: &MemoryStore) -> Vec<String> {
    let mut books = store.list(Query::<Book>::all()).await.unwrap();
    books.sort_by_key(|b| b.id);
    books.into_iter().map(|b| b.title).collect()
}

async fn add<S: Store>(store: &S, title: &str) -> Result<Book, StoreError> {
    store
        .insert::<Book>(row(json!({"author_id": 1, "title": title})))
        .await
}

/// Inserts `title`, then runs `inner` (if any) nested, then fails when `fail`.
struct Unit {
    title: &'static str,
    inner: Option<Box<Unit>>,
    fail: bool,
    keep_inner_error: bool,
}

impl AtomicUnit for Unit {
    type Output = ();

    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        add(store, self.title).await?;
        if let Some(inner) = self.inner {
            let nested = Box::pin(store.atomic(*inner)).await;
            if nested.is_err() && !self.keep_inner_error {
                // the outer unit goes on after its savepoint failed
            } else {
                nested?;
            }
        }
        if self.fail {
            return Err(StoreError::Refused("no".into()));
        }
        Ok(())
    }
}

fn unit(title: &'static str, fail: bool) -> Unit {
    Unit {
        title,
        inner: None,
        fail,
        keep_inner_error: false,
    }
}

#[tokio::test]
async fn a_nested_unit_is_a_savepoint() {
    let store = library::store();
    let before = titles(&store).await;
    // nested, both succeed
    let both = Unit {
        inner: Some(Box::new(unit("inner", false))),
        ..unit("outer", false)
    };
    tokio::time::timeout(Duration::from_secs(2), store.atomic(both))
        .await
        .expect("no deadlock")
        .unwrap();
    assert_eq!(
        titles(&store).await,
        [before.clone(), vec!["outer".into(), "inner".into()]].concat()
    );
    // the inner one fails: its own write undone, the outer goes on and is kept
    let inner_fails = Unit {
        inner: Some(Box::new(unit("inner2", true))),
        ..unit("outer2", false)
    };
    store.atomic(inner_fails).await.unwrap();
    let now = titles(&store).await;
    assert!(
        now.contains(&"outer2".to_owned()) && !now.contains(&"inner2".to_owned()),
        "{now:?}"
    );
    // the outer one fails after the inner succeeded: both undone
    let outer_fails = Unit {
        inner: Some(Box::new(unit("inner3", false))),
        ..unit("outer3", true)
    };
    assert!(store.atomic(outer_fails).await.is_err());
    assert_eq!(titles(&store).await, now);
    // an inner failure passed up fails the outer too
    let passed_up = Unit {
        inner: Some(Box::new(unit("inner4", true))),
        keep_inner_error: true,
        ..unit("outer4", false)
    };
    assert!(store.atomic(passed_up).await.is_err());
    assert_eq!(titles(&store).await, now);
    // later writes, in and out of units, still work
    add(&store, "later").await.unwrap();
    store.atomic(unit("later unit", false)).await.unwrap();
    assert!(
        titles(&store)
            .await
            .ends_with(&["later".to_owned(), "later unit".to_owned()])
    );
}

struct WaitThenFail(Arc<AtomicBool>);

impl AtomicUnit for WaitThenFail {
    type Output = ();

    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        add(store, "mine, undone").await?;
        while !self.0.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Err(StoreError::Refused("no".into()))
    }
}

/// One rule: every write takes the gate, so a write outside a unit waits while one is open, and
/// undoing the unit cannot overwrite it.
#[tokio::test(flavor = "multi_thread")]
async fn a_write_outside_a_unit_waits_and_is_never_undone() {
    let store = Arc::new(library::store());
    let go = Arc::new(AtomicBool::new(false));
    let (s, g) = (store.clone(), go.clone());
    let running = tokio::spawn(async move { s.atomic(WaitThenFail(g)).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let s = store.clone();
    let outside = tokio::spawn(async move { add(&*s, "someone else's").await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(
        !outside.is_finished(),
        "a write outside the unit waits for it"
    );
    go.store(true, Ordering::SeqCst);
    assert!(running.await.unwrap().is_err());
    outside.await.unwrap().unwrap();
    let now = titles(&store).await;
    assert!(
        now.contains(&"someone else's".to_owned()) && !now.contains(&"mine, undone".to_owned()),
        "{now:?}"
    );
}

/// Changes one row, then waits, then fails or succeeds.
struct Retitle {
    title: &'static str,
    go: Arc<AtomicBool>,
    fail: bool,
}

impl AtomicUnit for Retitle {
    type Output = ();

    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        store
            .update::<Book>(1, row(json!({"title": self.title})))
            .await?;
        while !self.go.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if self.fail {
            return Err(StoreError::Refused("no".into()));
        }
        Ok(())
    }
}

/// Two units on the same row run one after the other: the first, undone, does not overwrite the
/// second.
#[tokio::test(flavor = "multi_thread")]
async fn two_units_on_one_row_run_one_after_the_other() {
    let store = Arc::new(library::store());
    let (first_go, second_go) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(true)),
    );
    let (s, g) = (store.clone(), first_go.clone());
    let first = tokio::spawn(async move {
        s.atomic(Retitle {
            title: "first",
            go: g,
            fail: true,
        })
        .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let (s, g) = (store.clone(), second_go.clone());
    let second = tokio::spawn(async move {
        s.atomic(Retitle {
            title: "second",
            go: g,
            fail: false,
        })
        .await
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!second.is_finished(), "the second unit waits for the first");
    assert_eq!(store.get::<Book>(1).await.unwrap().unwrap().title, "first");
    first_go.store(true, Ordering::SeqCst);
    assert!(first.await.unwrap().is_err());
    second.await.unwrap().unwrap();
    assert_eq!(store.get::<Book>(1).await.unwrap().unwrap().title, "second");
}

struct Panics;

impl AtomicUnit for Panics {
    type Output = ();

    async fn run<S: Store>(self, store: &S) -> Result<(), StoreError> {
        add(store, "before the panic").await?;
        panic!("a unit that panics after a write");
    }
}

/// A unit whose body panics after a write: the store is left as before, and takes units again.
#[tokio::test(flavor = "multi_thread")]
async fn a_unit_that_panics_is_undone() {
    let store = Arc::new(library::store());
    let before = titles(&store).await;
    let s = store.clone();
    let panicked = tokio::spawn(async move { s.atomic(Panics).await }).await;
    assert!(panicked.unwrap_err().is_panic());
    assert_eq!(titles(&store).await, before);
    store.atomic(unit("after the panic", false)).await.unwrap();
    assert!(titles(&store).await.contains(&"after the panic".to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_unit_dropped_before_it_ends_is_undone() {
    let store = Arc::new(library::store());
    let before = titles(&store).await;
    let (s, never) = (store.clone(), Arc::new(AtomicBool::new(false)));
    let running = tokio::spawn(async move { s.atomic(WaitThenFail(never)).await });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(titles(&store).await.contains(&"mine, undone".to_owned()));
    running.abort();
    let _ = running.await;
    assert_eq!(titles(&store).await, before);
    // and the store takes units again
    store.atomic(unit("after", false)).await.unwrap();
    assert_eq!(
        store
            .count(
                Query::<Book>::all()
                    .filter(book::TITLE.exact("after"))
                    .unwrap()
            )
            .await
            .unwrap(),
        1
    );
}
