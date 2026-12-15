//! `MemoryStore`: the query contract in plain Rust, writes and Django's `on_delete` rules. Plain:
//! runs with `--no-default-features` as well as with `seaorm`.

mod library;

use django_orm_bridge::types::Decimal;
use django_orm_bridge::{Geometry, MemoryStore, Query, QuerySet, Store, StoreError};
use library::{Author, Badge, Book, Note, Review, Tag, author, book, row, store, tag};
use serde_json::json;

async fn book_ids(s: &MemoryStore, q: Query<Book>) -> Vec<i64> {
    s.list(q.order_by([book::ID.asc()]).unwrap())
        .await
        .unwrap()
        .iter()
        .map(|b| b.id)
        .collect()
}

fn books() -> Query<Book> {
    Query::all()
}

#[tokio::test]
async fn lookups_and_nulls() {
    let s = store();
    let q = |c| books().filter(c).unwrap();
    assert_eq!(book_ids(&s, q(book::PAGES.gt(60))).await, [1, 3]);
    // NULL: a lookup is false, its negation true (Django's two-valued exclude)
    assert_eq!(
        book_ids(&s, books().exclude(book::PAGES.gt(60)).unwrap()).await,
        [2, 4]
    );
    assert_eq!(book_ids(&s, q(book::PAGES.isnull(true))).await, [2]);
    // in []: nothing; not in []: everything
    assert_eq!(
        book_ids(&s, q(book::PAGES.is_in(Vec::<i32>::new()))).await,
        Vec::<i64>::new()
    );
    assert_eq!(
        book_ids(
            &s,
            books()
                .exclude(book::PAGES.is_in(Vec::<i32>::new()))
                .unwrap()
        )
        .await,
        [1, 2, 3, 4]
    );
    // decimals compare numerically ("9.5" and "9.50")
    let nine_fifty: Decimal = "9.50".parse().unwrap();
    assert_eq!(book_ids(&s, q(book::PRICE.exact(nine_fifty))).await, [1, 4]);
    assert_eq!(
        book_ids(
            &s,
            q(book::PRICE.range(nine_fifty, "20".parse::<Decimal>().unwrap()))
        )
        .await,
        [1, 3, 4]
    );
    // text: literal %, _; case-insensitive by Unicode lower-casing
    assert_eq!(book_ids(&s, q(book::TITLE.contains("%_"))).await, [2]);
    assert_eq!(
        book_ids(&s, q(book::TITLE.istartswith("TEA"))).await,
        [1, 4]
    );
    assert_eq!(book_ids(&s, q(book::TITLE.startswith("Tea"))).await, [1]);
    let authors = s
        .list(
            Query::<Author>::all()
                .filter(author::NAME.iexact("ZOË"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(authors.iter().map(|a| a.id).collect::<Vec<_>>(), [1]);
    assert_eq!(
        book_ids(&s, q(book::TITLE.iendswith("TIME") | book::ID.exact(3))).await,
        [1, 3]
    );
}

#[tokio::test]
async fn relation_steps_forward_reverse_and_many_to_many() {
    let s = store();
    // forward
    assert_eq!(
        book_ids(
            &s,
            books()
                .filter(book::AUTHOR.via(author::NAME.exact("adam")))
                .unwrap()
        )
        .await,
        [3, 4]
    );
    // reverse: existential, each author once
    let with_tea = Query::<Author>::all()
        .filter(author::BOOKS.via(book::TITLE.icontains("tea")))
        .unwrap();
    let names: Vec<String> = s
        .list(with_tea)
        .await
        .unwrap()
        .into_iter()
        .map(|a| a.name)
        .collect();
    assert_eq!(names, ["Zoë", "adam"]); // Meta.ordering: name, code point order
    // one related row meeting both, or two rows meeting one each
    let one_row = author::BOOKS.via(book::TITLE.icontains("tea") & book::PAGES.gt(60));
    let ids = |q: Query<Author>| async {
        s.list(q)
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(Query::all().filter(one_row).unwrap()).await, [1]);
    let two_rows =
        author::BOOKS.via(book::TITLE.icontains("tea")) & author::BOOKS.via(book::PAGES.gt(200));
    assert_eq!(ids(Query::all().filter(two_rows).unwrap()).await, [2]);
    // Not(via): no related row; an author without books is kept
    let no_tea = Query::<Author>::all()
        .exclude(author::BOOKS.via(book::TITLE.icontains("tea")))
        .unwrap();
    assert_eq!(ids(no_tea).await, [3]);
    // many-to-many, both ways
    assert_eq!(
        book_ids(
            &s,
            books()
                .filter(book::TAGS.via(tag::SLUG.exact("drinks")))
                .unwrap()
        )
        .await,
        [1, 3]
    );
    let tags = s
        .list(
            Query::<Tag>::all()
                .filter(tag::BOOKS.via(book::ID.exact(4)))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(tags, [Tag { slug: "fun".into() }]);
    let untagged = books()
        .exclude(book::TAGS.via(tag::SLUG.isnull(false)))
        .unwrap();
    assert_eq!(book_ids(&s, untagged).await, [2]);
}

#[tokio::test]
async fn ordering_nulls_slices_and_meta_ordering() {
    let s = store();
    let pages = |q: Query<Book>| async {
        s.list(q)
            .await
            .unwrap()
            .into_iter()
            .map(|b| b.id)
            .collect::<Vec<_>>()
    };
    // NULLs last ascending, first descending
    assert_eq!(
        pages(books().order_by([book::PAGES.asc()]).unwrap()).await,
        [4, 1, 3, 2]
    );
    assert_eq!(
        pages(books().order_by([book::PAGES.desc()]).unwrap()).await,
        [2, 3, 1, 4]
    );
    assert_eq!(
        pages(
            books()
                .order_by([book::PAGES.asc()])
                .unwrap()
                .slice(1, Some(3))
        )
        .await,
        [1, 3]
    );
    assert_eq!(pages(books().none()).await, Vec::<i64>::new());
    // Meta.ordering (name), reversed; text in code point order: "Zoë" < "adam" < "Émile"
    let names = |q: Query<Author>| async {
        s.list(q)
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(Query::all()).await, [1, 2, 3]);
    assert_eq!(names(Query::all().reverse().unwrap()).await, [3, 2, 1]);
    assert_eq!(
        s.count(Query::<Book>::all().slice(1, None)).await.unwrap(),
        3
    );
}

#[tokio::test]
async fn geography_by_great_circle() {
    let s = store();
    let krakow = Geometry::point(19.94, 50.06, 4326);
    // Kraków-Warsaw is about 252 km
    let near = |m| {
        Query::<Author>::all()
            .filter(author::HOME.dwithin(krakow.clone(), m))
            .unwrap()
    };
    let ids = |q: Query<Author>| async {
        s.list(q)
            .await
            .unwrap()
            .into_iter()
            .map(|a| a.id)
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(near(100_000.0)).await, [1]);
    assert_eq!(ids(near(300_000.0)).await, [1, 2]);
    let far_first = Query::<Author>::all()
        .order_by([author::HOME.distance_to(krakow.clone()).desc()])
        .unwrap();
    assert_eq!(ids(far_first).await, [3, 2, 1]); // NULL first descending
}

#[tokio::test]
async fn expression_members_answer_from_what_was_loaded() {
    let s = store();
    s.load_expression_values::<Author>("book_count", [(1, json!(2)), (2, json!(2))])
        .unwrap();
    let busy = Query::<Author>::all()
        .filter(author::BOOK_COUNT.gte(2))
        .unwrap();
    // author 3 has no value: an error naming it, not a guess
    assert_eq!(
        s.list(busy).await.unwrap_err(),
        StoreError::NotCached {
            model: "library.Author".into(),
            what: "the member book_count of a row it does not hold".into()
        }
    );
    s.load_expression_values::<Author>("book_count", [(3, json!(0))])
        .unwrap();
    let busy = Query::<Author>::all()
        .filter(author::BOOK_COUNT.gte(2))
        .unwrap();
    assert_eq!(s.count(busy).await.unwrap(), 2);
    assert_eq!(
        s.expression_values::<Author>("book_count", vec![3, 9])
            .await
            .unwrap(),
        vec![(3, json!(0))]
    );
}

#[tokio::test]
async fn writes() {
    let s = store();
    // an integer key is the largest plus one; a nullable field left out is NULL
    let new = row(json!({"author_id": 3, "title": "New"}));
    let made: Book = s.insert(new).await.unwrap();
    assert_eq!((made.id, made.pages, made.price), (5, None, None));
    // a field without a value nor null: refused; a duplicate key: refused
    let err = s
        .insert::<Book>(row(json!({"author_id": 3})))
        .await
        .unwrap_err();
    assert!(
        err.to_string()
            .contains("library.Book.title: no value given"),
        "{err}"
    );
    let dup = s
        .insert::<Book>(row(json!({"id": 1, "author_id": 3, "title": "x"})))
        .await
        .unwrap_err();
    assert!(dup.to_string().contains("exists already"));
    // update, save, get
    let changed: Book = s.update(5, row(json!({"pages": 7}))).await.unwrap();
    assert_eq!(changed.pages, Some(7));
    assert_eq!(
        s.update::<Book>(99, row(json!({}))).await.unwrap_err(),
        StoreError::DoesNotExist {
            model: "library.Book".into()
        }
    );
    s.save(Book {
        title: "Renamed".into(),
        ..changed
    })
    .await
    .unwrap();
    assert_eq!(s.get::<Book>(5).await.unwrap().unwrap().title, "Renamed");
    assert_eq!(s.get::<Book>(99).await.unwrap(), None);
}

#[tokio::test]
async fn delete_follows_on_delete() {
    let s = store();
    // PROTECT: book 3 is lent, so author 2 (CASCADE to it) cannot go
    let protected = s.delete::<Author>(2).await.unwrap_err();
    assert!(
        protected
            .to_string()
            .contains("protected foreign keys: 'library.Loan.book'"),
        "{protected}"
    );
    assert_eq!(s.count(Query::<Book>::all()).await.unwrap(), 4); // nothing changed
    // SET_NULL, CASCADE through the through table
    assert_eq!(s.delete::<Book>(1).await.unwrap().total, 4); // the book, two tag links, the note
    let review: Review = s.get(1).await.unwrap().unwrap();
    assert_eq!(review.book_id, None);
    assert_eq!(s.count(Query::<Tag>::all()).await.unwrap(), 3); // tags stay
    assert_eq!(s.get::<Note>(1).await.unwrap(), None);
    // RESTRICT: a note on author 1 whose book is author 2's: deleting author 1 alone is refused,
    s.load_json(
        "library.Note",
        [json!({"id": 2, "author_id": 1, "book_id": 4})],
    )
    .unwrap();
    let restricted = s.delete::<Author>(1).await.unwrap_err();
    assert!(
        restricted
            .to_string()
            .contains("restricted foreign keys: 'library.Note.author'"),
        "{restricted}"
    );
    // the relation, never the key of the row that restricts (a server's caller may not read it)
    assert!(!restricted.to_string().contains("row 2"), "{restricted}");
    // but allowed when the same delete removes the note through its book
    s.load_json(
        "library.Note",
        [json!({"id": 2, "author_id": 1, "book_id": 2})],
    )
    .unwrap();
    assert_eq!(s.delete::<Author>(1).await.unwrap().total, 3); // the author, book 2, the note
    // SET_DEFAULT: deleting author 2 sets the badge to author 1
    s.delete::<library::Loan>(1).await.unwrap();
    s.load_json(
        "library.Author",
        [json!({"id": 1, "name": "back", "born": null, "home": null})],
    )
    .unwrap();
    s.delete::<Author>(2).await.unwrap();
    let badge: Badge = s.get(1).await.unwrap().unwrap();
    assert_eq!(badge.author_id, 1);
    assert_eq!(s.delete::<Author>(42).await.unwrap().total, 0);
}

#[tokio::test]
async fn queryset_on_the_memory_store() {
    let s = store();
    let qs = || QuerySet::<Book, _>::new(&s);
    assert_eq!(qs().filter(book::PAGES.gt(60)).count().await.unwrap(), 2);
    assert!(
        qs().filter(book::PAGES.gt(1000))
            .exists()
            .await
            .map(|e| !e)
            .unwrap()
    );
    assert_eq!(qs().get(book::ID.exact(3)).await.unwrap().title, "Coffee");
    assert_eq!(qs().values_list(book::PRICE).await.unwrap().len(), 4);
}

#[tokio::test]
async fn expression_values_typed_by_their_handle() {
    let s = store();
    s.load_expression_values::<Author>("book_count", [(1, json!(2)), (2, json!(1)), (3, json!(0))])
        .unwrap();
    // the handle knows its Rust type: (pk, i64), for the keys asked, in their order
    let counts: Vec<(i64, i64)> = author::BOOK_COUNT.values(&s, vec![3, 9, 1]).await.unwrap();
    assert_eq!(counts, [(3, 0), (1, 2)]);
    // on a queryset: its rows, in its order
    let ordered = QuerySet::<Author, _>::new(&s).order_by([author::NAME.desc()]);
    let names: Vec<i64> = ordered
        .clone()
        .to_vec()
        .await
        .unwrap()
        .iter()
        .map(|a| a.id)
        .collect();
    let counts = ordered.expression_values(author::BOOK_COUNT).await.unwrap();
    assert_eq!(counts.iter().map(|(pk, _)| *pk).collect::<Vec<_>>(), names);
    assert!(counts.contains(&(2, 1)));
    // a value that does not read as the type: an error that names the member, not the value
    s.load_expression_values::<Author>("book_count", [(1, json!("s3cr3t"))])
        .unwrap();
    let error = author::BOOK_COUNT.values(&s, vec![1]).await.unwrap_err();
    assert!(
        matches!(&error, StoreError::Backend(text) if text.contains("library.Author.book_count"))
    );
    assert!(!error.to_string().contains("s3cr3t"), "{error}");
}
