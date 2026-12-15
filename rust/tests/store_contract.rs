//! The store contract's corrections from the review of Task 8, on `MemoryStore`: Django's
//! upper-casing, three-valued `@expression` members, `All` (a related row or none), decimals never
//! rounded, `in` without NULLs, `jsonb` equality, one collector for a queryset's delete, the primary
//! key as the last ordering key, a `Meta.ordering` that is not carried, a deep cascade, and the
//! cost of loading and of a relation step. Plain.

mod library;

use django_orm_bridge::{
    BridgeModel, DefaultOrdering, ExpressionMeta, Field, FieldKind, FieldMeta, MemoryStore,
    ModelMeta, OnDelete, Query, QuerySet, RawQuery, RelationKind, RelationMeta, Store, StoreError,
};
use library::{Author, Book, author, book, store};
use serde_json::{Value, json};

async fn author_ids(s: &MemoryStore, q: Query<Author>) -> Vec<i64> {
    s.list(q.order_by([author::ID.asc()]).unwrap())
        .await
        .unwrap()
        .iter()
        .map(|a| a.id)
        .collect()
}

#[tokio::test]
async fn case_insensitive_lookups_upper_case_as_postgresql() {
    let s = store();
    let names = ["ẞ", "İstanbul", "ı", "ΟΔΟΣ", "\u{212A}", "STRASSE", "ǅ"];
    s.load_json(
        "library.Author",
        names
            .iter()
            .enumerate()
            .map(|(i, n)| json!({"id": 10 + i, "name": n, "born": null, "home": null})),
    )
    .unwrap();
    let q = |c| Query::<Author>::all().filter(c).unwrap();
    // ẞ and ß: no (ß has no one-character upper case)
    assert_eq!(
        author_ids(&s, q(author::NAME.iexact("ß"))).await,
        Vec::<i64>::new()
    );
    // İstanbul has no plain I (only ı, 12, matches)
    assert_eq!(
        author_ids(&s, q(author::NAME.icontains("i") & author::ID.gte(10))).await,
        [12]
    );
    // dotless ı upper-cases to I, as i does
    assert_eq!(author_ids(&s, q(author::NAME.iexact("i"))).await, [12]);
    // no final sigma: ς and σ both upper-case to Σ
    assert_eq!(author_ids(&s, q(author::NAME.iexact("οδοσ"))).await, [13]);
    assert_eq!(author_ids(&s, q(author::NAME.iexact("οδος"))).await, [13]);
    // the Kelvin sign is its own upper case, not K
    assert_eq!(
        author_ids(&s, q(author::NAME.iexact("k"))).await,
        Vec::<i64>::new()
    );
    // straße is not STRASSE; ǆ is ǅ
    assert_eq!(
        author_ids(&s, q(author::NAME.iexact("straße"))).await,
        Vec::<i64>::new()
    );
    assert_eq!(author_ids(&s, q(author::NAME.iexact("ǆ"))).await, [16]);
}

#[tokio::test]
async fn members_are_three_valued() {
    let s = store();
    s.load_expression_values::<Author>(
        "book_count",
        [(1, json!(2)), (2, json!(0)), (3, Value::Null)],
    )
    .unwrap();
    let all = Query::<Author>::all;
    // a NULL member is unknown: neither the lookup nor its negation keeps the row
    assert_eq!(
        author_ids(&s, all().filter(author::BOOK_COUNT.gt(1)).unwrap()).await,
        [1]
    );
    assert_eq!(
        author_ids(&s, all().exclude(author::BOOK_COUNT.gt(1)).unwrap()).await,
        [2]
    );
    // unknown OR true is true; unknown AND false is false, NOT of that true
    let either = author::BOOK_COUNT.gt(1) | author::ID.exact(3);
    assert_eq!(author_ids(&s, all().filter(either).unwrap()).await, [1, 3]);
    let neither = author::BOOK_COUNT.gt(1) & author::ID.exact(2);
    assert_eq!(
        author_ids(&s, all().exclude(neither).unwrap()).await,
        [1, 2, 3]
    );
    assert_eq!(
        author_ids(&s, all().filter(author::BOOK_COUNT.isnull(true)).unwrap()).await,
        [3]
    );
}

#[tokio::test]
async fn a_related_row_or_none() {
    let s = store();
    let all = Query::<Author>::all;
    assert_eq!(
        author_ids(&s, all().filter(author::BOOKS.exists()).unwrap()).await,
        [1, 2]
    );
    assert_eq!(
        author_ids(&s, all().filter(author::BOOKS.is_empty()).unwrap()).await,
        [3]
    );
    // Django's books__pages__isnull=True: a book without pages, or no book at all
    let no_pages = author::BOOKS.via(book::PAGES.isnull(true)) | author::BOOKS.is_empty();
    assert_eq!(
        author_ids(&s, all().filter(no_pages).unwrap()).await,
        [1, 3]
    );
    // exclude(books__a, books__b) is Not(via a & via b), not Not(via(a & b))
    let split =
        author::BOOKS.via(book::PAGES.gt(60)) & author::BOOKS.via(book::TITLE.startswith("tea"));
    assert_eq!(author_ids(&s, all().exclude(split).unwrap()).await, [1, 3]);
    let one_row = author::BOOKS.via(book::PAGES.gt(60) & book::TITLE.startswith("tea"));
    assert_eq!(
        author_ids(&s, all().exclude(one_row).unwrap()).await,
        [1, 2, 3]
    );
    // JSON: `"all"`, and the canonical form drops it from an `and`
    let raw: RawQuery =
        serde_json::from_value(json!({"filter": {"via": {"relation": "books", "cond": "all"}}}))
            .unwrap();
    assert_eq!(raw.clone().validate::<Author>().unwrap().into_raw(), raw);
    let and_all =
        json!({"filter": {"and": ["all", {"lookup": {"field": "id", "op": "gt", "value": 1}}]}});
    let canonical = serde_json::from_value::<RawQuery>(and_all)
        .unwrap()
        .canonical();
    assert_eq!(
        serde_json::to_value(canonical).unwrap(),
        json!({"filter": {"lookup": {"field": "id", "op": "gt", "value": 1}}})
    );
}

#[tokio::test]
async fn values_as_django_compares_them() {
    let s = store();
    let q = |c| {
        Query::<Book>::all()
            .filter(c)
            .unwrap()
            .order_by([book::ID.asc()])
            .unwrap()
    };
    let ids = |rows: Vec<Book>| rows.iter().map(|b| b.id).collect::<Vec<_>>();
    // a decimal is never rounded to the field's scale
    let tiny: django_orm_bridge::types::Decimal = "9.501".parse().unwrap();
    assert_eq!(
        ids(s.list(q(book::PRICE.exact(tiny))).await.unwrap()),
        Vec::<i64>::new()
    );
    assert_eq!(ids(s.list(q(book::PRICE.lt(tiny))).await.unwrap()), [1, 4]);
    let canonical = q(book::PRICE.exact(tiny)).canonical().unwrap();
    assert!(
        serde_json::to_string(&canonical)
            .unwrap()
            .contains("\"9.501\"")
    );
    // a null in an `in` list is refused: Django drops it from a filter, not under negation
    let raw: RawQuery = serde_json::from_value(
        json!({"filter": {"lookup": {"field": "pages", "op": "in", "value": [100, null]}}}),
    )
    .unwrap();
    assert_eq!(
        raw.validate::<Book>().unwrap_err().to_string(),
        "library.Book.pages__in: None is not a value to compare with; use isnull"
    );
}

#[tokio::test]
async fn order_ends_with_the_key() {
    let s = store();
    // ties on author_id come by key; an unordered slice is a slice by key
    let by_author = Query::<Book>::all()
        .order_by([book::AUTHOR_ID.desc()])
        .unwrap();
    let ids: Vec<i64> = s
        .list(by_author)
        .await
        .unwrap()
        .iter()
        .map(|b| b.id)
        .collect();
    assert_eq!(ids, [3, 4, 1, 2]);
    let slice = Query::<Book>::all().slice(1, Some(3));
    let ids: Vec<i64> = s.list(slice).await.unwrap().iter().map(|b| b.id).collect();
    assert_eq!(ids, [2, 3]);
}

#[tokio::test]
async fn a_querysets_delete_is_one_collector() {
    let s = store();
    s.delete::<library::Loan>(1).await.unwrap();
    // a note on author 1 about author 2's book: deleting author 1 alone is refused (RESTRICT),
    // deleting both authors at once is not, whatever order the rows come in
    s.load_json(
        "library.Note",
        [json!({"id": 2, "author_id": 1, "book_id": 4})],
    )
    .unwrap();
    assert!(s.delete::<Author>(1).await.is_err());
    let both = QuerySet::<Author, _>::new(&s).filter(author::ID.is_in([1, 2]));
    let deleted = both.order_by([author::ID.desc()]).delete().await.unwrap();
    assert!(deleted.total >= 2, "{deleted:?}");
    assert_eq!(s.count(Query::<Author>::all()).await.unwrap(), 1);
    // update on a slice is refused as Django refuses it
    let sliced = QuerySet::<Book, _>::new(&s).slice(0, Some(1));
    assert_eq!(
        sliced
            .update(Default::default())
            .await
            .unwrap_err()
            .to_string(),
        "Cannot update a query once a slice has been taken."
    );
}

// --- models of this test only: a chain of rows deleting each other, a model whose
// Meta.ordering is not carried, and a JSON field

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Link {
    id: i64,
    prev_id: Option<i64>,
    meta: Option<Value>,
}

const LINK_FIELDS: &[FieldMeta] = &[
    FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
    FieldMeta::new("prev_id", "prev_id", FieldKind::Int { bits: 64 }, true),
    FieldMeta::new("meta", "meta", FieldKind::Json, true),
];

impl BridgeModel for Link {
    type Pk = i64;
    type New = serde_json::Map<String, Value>;
    type Changes = serde_json::Map<String, Value>;
    const LABEL: &'static str = "chain.Link";
    const TABLE: &'static str = "chain_link";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = LINK_FIELDS;
    const RELATIONS: &'static [RelationMeta] =
        &[
            RelationMeta::new("prev", RelationKind::ForeignKey, "chain.Link", LINK_FIELDS)
                .on("prev_id", "prev_id", "id", "id")
                .on_delete(OnDelete::Cascade),
        ];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[];
    const ORDERING: DefaultOrdering = DefaultOrdering::NotCarried("Lower(\"name\")");

    fn pk(&self) -> i64 {
        self.id
    }
}

static CHAIN: &[ModelMeta] = &[Link::META];
const LINK_ID: Field<Link, i64> = Field::new("id");
const META: Field<Link, Option<Value>> = Field::new("meta");

#[tokio::test]
async fn a_long_cascade_needs_no_deep_stack() {
    let s = MemoryStore::new(CHAIN);
    let n = 100_000i64;
    s.load_json(
        "chain.Link",
        (1..=n).map(|i| json!({"id": i, "prev_id": if i == 1 { Value::Null } else { json!(i - 1) }, "meta": null})),
    )
    .unwrap();
    s.mark_all_complete().unwrap();
    assert_eq!(s.delete::<Link>(1).await.unwrap().total, n as u64);
}

#[tokio::test]
async fn an_ordering_not_carried_stops_only_what_depends_on_order() {
    let s = MemoryStore::new(CHAIN);
    s.load_json(
        "chain.Link",
        [
            json!({"id": 1, "prev_id": null, "meta": {"n": 1}}),
            json!({"id": 2, "prev_id": 1, "meta": null}),
        ],
    )
    .unwrap();
    s.mark_all_complete().unwrap();
    let objects = || QuerySet::<Link, _>::new(&s);
    assert_eq!(objects().get(LINK_ID.exact(2)).await.unwrap().id, 2);
    assert_eq!(objects().count().await.unwrap(), 2);
    assert!(objects().exists().await.unwrap());
    assert!(matches!(
        objects().to_vec().await,
        Err(StoreError::Query(_))
    ));
    // jsonb equality: 1 equals 1.0
    assert_eq!(
        objects()
            .get(META.exact(json!({"n": 1.0})))
            .await
            .unwrap()
            .id,
        1
    );
}

/// Loading 20 000 rows and one relation step over 20 000 × 20 000. Run in a release build:
/// `cargo test --release --test store_contract -- --ignored --nocapture`.
#[tokio::test]
#[ignore]
async fn twenty_thousand_rows() {
    let s = MemoryStore::new(library::REGISTRY);
    let n = 20_000;
    let started = std::time::Instant::now();
    s.load_json(
        "library.Author",
        (1..=n).map(|i| json!({"id": i, "name": format!("a{i}"), "born": null, "home": null})),
    )
    .unwrap();
    let authors = started.elapsed();
    let started = std::time::Instant::now();
    s.load_json(
        "library.Book",
        (1..=n).map(|i| json!({"id": i, "author_id": i, "title": format!("t{i}"), "pages": i % 500, "price": null})),
    )
    .unwrap();
    let books = started.elapsed();
    s.mark_all_complete().unwrap();
    let started = std::time::Instant::now();
    let found = s
        .count(
            Query::<Book>::all()
                .filter(book::AUTHOR.via(author::NAME.endswith("7")))
                .unwrap(),
        )
        .await
        .unwrap();
    let step = started.elapsed();
    assert_eq!(found, 2_000);
    println!(
        "20 000 authors loaded in {authors:?}, 20 000 books in {books:?}, a forward step in {step:?}"
    );
    assert!(authors.as_secs_f64() < 1.0 && books.as_secs_f64() < 1.0 && step.as_secs_f64() < 1.0);
}

// --- the second review: limits, refusals, write semantics

fn deep(depth: usize) -> RawQuery {
    let mut cond = json!({"lookup": {"field": "id", "op": "gt", "value": 0}});
    for _ in 1..depth {
        cond = json!({"not": cond});
    }
    serde_json::from_value(json!({"filter": cond})).unwrap()
}

fn wide(parts: usize) -> RawQuery {
    let parts: Vec<Value> = (0..parts)
        .map(|i| json!({"lookup": {"field": "id", "op": "exact", "value": i}}))
        .collect();
    serde_json::from_value(json!({"filter": {"or": parts}})).unwrap()
}

#[test]
fn limits_of_a_query() {
    use django_orm_bridge::{MAX_DEPTH, MAX_IN, MAX_NODES};
    // at the limits: accepted (the `or` and its parts are MAX_NODES nodes)
    assert!(wide(MAX_NODES - 1).validate::<Author>().is_ok());
    assert!(deep(MAX_DEPTH).validate::<Author>().is_ok());
    // beyond: refused, every store alike
    let err = |q: RawQuery| q.validate::<Author>().unwrap_err().to_string();
    assert_eq!(
        err(wide(MAX_NODES)),
        "the query is too large: more than 1000 condition nodes"
    );
    assert_eq!(
        err(deep(MAX_DEPTH + 1)),
        "the query is too large: conditions nested deeper than 32"
    );
    let many: Vec<i64> = (0..=MAX_IN as i64).collect();
    let raw: RawQuery = serde_json::from_value(
        json!({"filter": {"lookup": {"field": "id", "op": "in", "value": many}}}),
    )
    .unwrap();
    assert_eq!(
        err(raw),
        "the query is too large: an in list of more than 100000 values"
    );
    for slice in [
        json!({"limit": u64::MAX}),
        json!({"offset": (i64::MAX as u64) + 1}),
    ] {
        let raw: RawQuery = serde_json::from_value(slice).unwrap();
        assert_eq!(
            err(raw),
            "the query is too large: an offset or a limit above 9223372036854775807"
        );
    }
    // ordering by a kind the stores order differently; a NUL in text
    let raw: RawQuery =
        serde_json::from_value(json!({"order": [{"field": {"name": "home", "desc": false}}]}))
            .unwrap();
    assert!(err(raw).contains("cannot be an ordering key"));
    let raw: RawQuery = serde_json::from_value(
        json!({"filter": {"lookup": {"field": "name", "op": "exact", "value": "a\0b"}}}),
    )
    .unwrap();
    assert!(err(raw).contains("is not a value of kind text"));
}

/// At the limits, on the default 2 MiB stack of a test thread in a debug build: `canonical`,
/// `validate` and the in-memory store answer (the SQL store: `tests/e2e/queryset.rs`).
#[tokio::test]
async fn at_the_limits_on_a_small_stack() {
    use django_orm_bridge::{MAX_DEPTH, MAX_NODES};
    let s = store();
    for raw in [wide(MAX_NODES - 1), deep(MAX_DEPTH)] {
        let _ = raw.clone().canonical();
        let query = raw.validate::<Author>().unwrap();
        s.list(query).await.unwrap();
    }
}

#[tokio::test]
async fn bulk_writes_as_django() {
    let s = store();
    let books = || QuerySet::<Book, _>::new(&s);
    let mut title = serde_json::Map::new();
    title.insert("title".into(), json!("same"));
    // a slice is refused by the store itself, not only by the queryset
    let sliced = Query::<Book>::all().slice(0, Some(2));
    assert_eq!(
        s.update_where(sliced.clone(), title.clone())
            .await
            .unwrap_err()
            .to_string(),
        "Cannot update a query once a slice has been taken."
    );
    assert_eq!(
        s.delete_where(sliced).await.unwrap_err().to_string(),
        "Cannot use 'limit' or 'offset' with delete()."
    );
    // no changes: 0, as Django's update()
    assert_eq!(books().update(serde_json::Map::new()).await.unwrap(), 0);
    // the key is not changed
    let mut key = serde_json::Map::new();
    key.insert("id".into(), json!(77));
    let refused = s.update::<Book>(1, key.clone()).await.unwrap_err();
    assert!(
        refused
            .to_string()
            .contains("the primary key of a row cannot be changed"),
        "{refused}"
    );
    assert!(books().filter(book::ID.exact(1)).update(key).await.is_err());
    // a delete counts per model, as Django's (total, {label: n})
    s.delete::<library::Loan>(1).await.unwrap();
    let deleted = books().filter(book::ID.exact(1)).delete().await.unwrap();
    assert_eq!(
        deleted.by_model,
        [
            ("library.Book".into(), 1),
            ("library.BookTags".into(), 2),
            ("library.Note".into(), 1)
        ]
    );
    assert_eq!(deleted.total, 4);
}

#[tokio::test]
async fn a_partial_store_does_not_guess() {
    let s = MemoryStore::new(library::REGISTRY);
    s.load_json(
        "library.Author",
        [json!({"id": 1, "name": "a", "born": null, "home": null})],
    )
    .unwrap();
    s.load_json(
        "library.Book",
        [json!({"id": 1, "author_id": 1, "title": "t", "pages": null, "price": null})],
    )
    .unwrap();
    let not_cached = |r: Result<_, StoreError>, label: &str| matches!(r, Err(StoreError::NotCached { model, .. }) if model == label);
    // nothing marked complete: a held row is answered by key, anything else is not guessed
    assert_eq!(s.get::<Author>(1).await.unwrap().unwrap().name, "a");
    assert!(not_cached(
        s.get::<Author>(2).await.map(|_| ()),
        "library.Author"
    ));
    assert!(not_cached(
        s.list(Query::<Author>::all()).await.map(|_| ()),
        "library.Author"
    ));
    assert!(not_cached(
        s.count(Query::<Author>::all()).await.map(|_| ()),
        "library.Author"
    ));
    let authors = || QuerySet::<Author, _>::new(&s);
    assert!(not_cached(
        authors().first().await.map(|_| ()),
        "library.Author"
    ));
    assert!(not_cached(
        authors().exists().await.map(|_| ()),
        "library.Author"
    ));
    assert!(not_cached(
        authors().count().await.map(|_| ()),
        "library.Author"
    ));
    assert!(not_cached(
        authors().get(author::ID.exact(1)).await.map(|_| ()),
        "library.Author"
    ));
    s.mark_complete::<Author>().unwrap();
    // complete: an absent key is no row
    assert_eq!(s.get::<Author>(2).await.unwrap(), None);
    assert_eq!(authors().count().await.unwrap(), 1);
    // books are not all held: a relation step into them is not answered from what is there
    let q = Query::<Author>::all()
        .filter(author::BOOKS.exists())
        .unwrap();
    assert!(
        matches!(s.list(q.clone()).await, Err(StoreError::NotCached { model, .. }) if model == "library.Book")
    );
    s.mark_complete::<Book>().unwrap();
    assert_eq!(s.list(q).await.unwrap().len(), 1);
    // a cascade needs every referring model in full
    assert!(matches!(
        s.delete::<Author>(1).await,
        Err(StoreError::NotCached { .. })
    ));
}

#[tokio::test]
async fn floats_simple_upper_case_and_the_last_key() {
    let s = MemoryStore::new(CHAIN);
    let link = |id: i64, meta: Value| json!({"id": id, "prev_id": null, "meta": meta});
    s.load_json("chain.Link", [link(i64::MAX, Value::Null)])
        .unwrap();
    let mut new = serde_json::Map::new();
    new.insert("meta".into(), Value::Null);
    let refused = s.insert::<Link>(new).await.unwrap_err();
    assert!(refused.to_string().contains("no key above"), "{refused}");
    // the simple mapping of a Greek letter with ypogegrammeni: ᾳ upper-cases to ᾼ, as in PostgreSQL
    let st = store();
    st.load_json(
        "library.Author",
        [json!({"id": 9, "name": "ᾳ", "born": null, "home": null})],
    )
    .unwrap();
    let q = Query::<Author>::all()
        .filter(author::NAME.iexact("ᾼ"))
        .unwrap();
    assert_eq!(st.list(q).await.unwrap().len(), 1);
}

/// 2 000 single deletes among 22 000 rows (2 000 authors with ten books each). Release build:
/// `cargo test --release --test store_contract -- --ignored --nocapture`.
#[tokio::test]
#[ignore]
async fn two_thousand_deletes() {
    let s = MemoryStore::new(library::REGISTRY);
    s.load_json(
        "library.Author",
        (1..=2_000).map(|i| json!({"id": i, "name": "a", "born": null, "home": null})),
    )
    .unwrap();
    s.load_json(
        "library.Book",
        (1..=20_000).map(|i| json!({"id": i, "author_id": (i - 1) / 10 + 1, "title": "t", "pages": null, "price": null})),
    )
    .unwrap();
    s.mark_all_complete().unwrap();
    let started = std::time::Instant::now();
    let mut total = 0;
    for i in 1..=2_000 {
        total += s.delete::<Author>(i).await.unwrap().total;
    }
    let took = started.elapsed();
    assert_eq!(total, 22_000);
    println!("2 000 deletes of 22 000 rows in {took:?}");
    assert!(took.as_secs_f64() < 1.0);
}

#[tokio::test]
async fn a_load_is_checked_against_the_model_and_a_refused_load_changes_nothing() {
    let s = MemoryStore::new(library::REGISTRY);
    let author = |id: i64, name: Value| json!({"id": id, "name": name, "born": null, "home": null});
    let refused = |rows: Vec<Value>| match s.load_json("library.Author", rows) {
        Err(StoreError::Refused(text)) => text,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        refused(vec![author(1, json!("a")), author(2, json!(5))]),
        "library.Author: row 1, field name: 5 is not a value of kind text"
    );
    assert_eq!(
        refused(vec![json!({"id": 3, "born": null, "home": null})]),
        "library.Author: row 0 has no field name"
    );
    assert_eq!(
        refused(vec![author(4, Value::Null)]),
        "library.Author: row 0, field name: null is not a value of kind text"
    );
    let mut extra = author(5, json!("e"));
    extra["isbn"] = json!("x");
    assert_eq!(
        refused(vec![extra]),
        "library.Author: row 0: isbn is not a field of the model"
    );
    assert_eq!(
        refused(vec![json!([1])]),
        "library.Author: row 0 is not a JSON object"
    );
    // nothing of the refused loads is held
    assert!(s.rows_json("library.Author").unwrap().is_empty());
    s.load_json("library.Author", [author(1, json!("a"))])
        .unwrap();
    assert_eq!(s.rows_json("library.Author").unwrap().len(), 1);
}
