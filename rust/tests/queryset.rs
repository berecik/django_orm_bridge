//! `QuerySet`: Django's lazy queryset over a `Store`, here the `MemoryStore`. Plain: runs with
//! `--no-default-features` as well as with `seaorm`.

mod library;

use std::sync::Arc;

use django_orm_bridge::{MemoryStore, QuerySet, Store, StoreError};
use library::{Author, Book, author, book, row};
use serde_json::json;

fn books(s: &MemoryStore) -> QuerySet<'_, Book, MemoryStore> {
    QuerySet::new(s)
}

fn ids(rows: Vec<Book>) -> Vec<i64> {
    rows.into_iter().map(|b| b.id).collect()
}

#[tokio::test]
async fn lazy_methods_chain_like_django() {
    let s = library::store();
    let all = books(&s).all().order_by([book::ID.asc()]);
    assert_eq!(ids(all.clone().to_vec().await.unwrap()), [1, 2, 3, 4]);
    assert_eq!(
        ids(all
            .clone()
            .filter(book::PAGES.gt(60))
            .to_vec()
            .await
            .unwrap()),
        [1, 3]
    );
    assert_eq!(
        ids(all
            .clone()
            .exclude(book::PAGES.gt(60))
            .to_vec()
            .await
            .unwrap()),
        [2, 4]
    );
    assert_eq!(
        ids(all.clone().reverse().to_vec().await.unwrap()),
        [4, 3, 2, 1]
    );
    assert_eq!(
        ids(all.clone().slice(1, Some(3)).to_vec().await.unwrap()),
        [2, 3]
    );
    assert_eq!(
        ids(all.clone().distinct().to_vec().await.unwrap()),
        [1, 2, 3, 4]
    );
    assert!(all.clone().none().to_vec().await.unwrap().is_empty());
    assert_eq!(all.clone().count().await.unwrap(), 4);
    assert!(all.clone().exists().await.unwrap());
    assert!(!all.clone().none().exists().await.unwrap());
    // what Django refuses is kept and returned when the queryset is evaluated
    let sliced = all.clone().slice(0, Some(2)).filter(book::PAGES.gt(1));
    assert_eq!(
        sliced.count().await.unwrap_err().to_string(),
        "Cannot filter a query once a slice has been taken."
    );
}

#[tokio::test]
async fn get_and_its_two_errors() {
    let s = library::store();
    assert_eq!(
        books(&s).get(book::ID.exact(3)).await.unwrap().title,
        "Coffee"
    );
    assert_eq!(
        books(&s).get(book::ID.exact(9)).await.unwrap_err(),
        StoreError::DoesNotExist {
            model: "library.Book".into()
        }
    );
    let several = books(&s)
        .get(book::TITLE.icontains("tea"))
        .await
        .unwrap_err();
    assert_eq!(
        several,
        StoreError::MultipleObjectsReturned {
            model: "library.Book".into(),
            at_least: 2
        }
    );
    assert_eq!(
        several.to_string(),
        "get() returned more than one library.Book -- it returned at least 2!"
    );
    assert_eq!(
        books(&s).filter(book::ID.exact(4)).one().await.unwrap().id,
        4
    );
}

#[tokio::test]
async fn first_and_last_follow_django() {
    let s = library::store();
    // unordered: by key
    assert_eq!(books(&s).first().await.unwrap().unwrap().id, 1);
    assert_eq!(books(&s).last().await.unwrap().unwrap().id, 4);
    // ordered: in its order, last() reversed
    let by_pages = books(&s).order_by([book::PAGES.asc()]);
    assert_eq!(by_pages.clone().first().await.unwrap().unwrap().id, 4);
    assert_eq!(by_pages.last().await.unwrap().unwrap().id, 2); // NULL last ascending
    // Meta.ordering (authors by name) counts as an order
    let authors = QuerySet::<Author, _>::new(&s);
    assert_eq!(authors.clone().first().await.unwrap().unwrap().name, "Zoë");
    assert_eq!(authors.last().await.unwrap().unwrap().name, "Émile");
    assert_eq!(books(&s).none().first().await.unwrap(), None);
}

#[tokio::test]
async fn values_list_and_writes() {
    let s = library::store();
    let titles = books(&s)
        .order_by([book::ID.asc()])
        .values_list(book::TITLE)
        .await
        .unwrap();
    assert_eq!(titles, ["Tea time", "50%_off", "Coffee", "tea for two"]);
    let made = books(&s)
        .create(row(json!({"author_id": 3, "title": "Made"})))
        .await
        .unwrap();
    assert_eq!(made.id, 5);
    let changed = books(&s)
        .filter(book::AUTHOR_ID.exact(3))
        .update(row(json!({"pages": 9})))
        .await
        .unwrap();
    assert_eq!(changed, 1);
    assert_eq!(s.get::<Book>(5).await.unwrap().unwrap().pages, Some(9));
    // deletes follow on_delete: the book 1 takes its tag links and its note along
    assert_eq!(
        books(&s)
            .filter(book::ID.is_in([1, 5]))
            .delete()
            .await
            .unwrap()
            .total,
        5
    );
    let gone = QuerySet::<Author, _>::new(&s)
        .filter(author::BOOKS.via(book::ID.exact(1)))
        .count()
        .await
        .unwrap();
    assert_eq!(gone, 0);
}

/// Code generic over any store, as model members will be: its futures are `Send`, so it runs on a
/// multi-threaded runtime.
async fn tea_titles<S: Store>(store: &S) -> Result<Vec<String>, StoreError> {
    let rows = QuerySet::<Book, S>::new(store)
        .filter(book::TITLE.icontains("tea"))
        .order_by([book::ID.asc()]);
    rows.values_list(book::TITLE).await
}

fn spawn_generic<S: Store + 'static>(
    store: Arc<S>,
) -> tokio::task::JoinHandle<Result<Vec<String>, StoreError>> {
    tokio::spawn(async move { tea_titles(&*store).await })
}

#[tokio::test(flavor = "multi_thread")]
async fn generic_store_code_spawns_on_tokio() {
    let store = Arc::new(library::store());
    let titles = spawn_generic(store).await.unwrap().unwrap();
    assert_eq!(titles, ["Tea time", "tea for two"]);
}
