//! `Policy` (feature `remote`): nothing allowed by default; a request narrowed, never widened;
//! a relation step narrowed by the target's own read rule (a condition is an oracle); an
//! `@expression` member only when named; fields a request may not set. `Policy::apply` is pure:
//! these tests run the planned queries on a `MemoryStore` themselves.

#![cfg(feature = "remote")]

mod library;

use django_orm_bridge::remote::protocol::Op;
use django_orm_bridge::remote::{Planned, Policy, ReadAnswer};
use django_orm_bridge::{
    BridgeModel, Cond, MemoryStore, Op as Lookup, Q, Query, QueryError, RawQuery, Store,
    StoreError, Value,
};
use library::{Author, Book, Tag, author, book, row, store};
use serde_json::json;

/// The caller: an author.
struct Reader {
    author: i64,
}

fn raw(value: Value) -> RawQuery {
    serde_json::from_value(value).unwrap()
}

fn refused(model: &str) -> StoreError {
    StoreError::Refused(format!("{model}: not allowed"))
}

/// Every operation of protocol 1 on `model`, with a key and a query that fit `library`'s models.
fn every_op(model: &str, pk: Value) -> Vec<Op> {
    let m = || model.to_owned();
    vec![
        Op::Get {
            model: m(),
            pk: pk.clone(),
        },
        Op::List {
            model: m(),
            query: RawQuery::default(),
        },
        Op::Count {
            model: m(),
            query: RawQuery::default(),
        },
        Op::Insert {
            model: m(),
            new: json!({}),
        },
        Op::Update {
            model: m(),
            pk: pk.clone(),
            changes: json!({}),
        },
        Op::Save {
            model: m(),
            row: json!({}),
        },
        Op::Delete {
            model: m(),
            pk: pk.clone(),
        },
        Op::UpdateWhere {
            model: m(),
            query: RawQuery::default(),
            changes: json!({}),
        },
        Op::DeleteWhere {
            model: m(),
            query: RawQuery::default(),
        },
        Op::ExpressionValues {
            model: m(),
            name: "book_count".into(),
            pks: vec![pk],
        },
    ]
}

#[test]
fn deny_all_refuses_every_op_on_every_model() {
    let policy = Policy::<Reader>::deny_all();
    let me = Reader { author: 1 };
    let models = [
        ("library.Author", json!(1)),
        ("library.Book", json!(1)),
        ("library.Tag", json!("fun")),
        ("library.BookTags", json!(1)),
        ("library.Review", json!(1)),
        ("library.Loan", json!(1)),
        ("library.Note", json!(1)),
        ("library.Badge", json!(1)),
        ("library.Nope", json!(1)),
    ];
    for (model, pk) in models {
        for op in every_op(model, pk.clone()) {
            let name = op.name();
            assert_eq!(policy.apply(&me, op), Err(refused(model)), "{model} {name}");
        }
    }
    // a rule that answers None for this caller is no rule
    let policy = Policy::<Reader>::deny_all().read::<Book, _>(|r| (r.author == 2).then(Q::all));
    assert_eq!(
        policy.apply(
            &me,
            Op::List {
                model: "library.Book".into(),
                query: RawQuery::default()
            }
        ),
        Err(refused("library.Book"))
    );
    // a rule for one operation allows no other
    for op in every_op("library.Book", json!(1)) {
        let name = op.name();
        let found = policy.apply(&Reader { author: 2 }, op);
        assert_eq!(
            found.is_ok(),
            ["get", "list", "count"].contains(&name),
            "{name}: {found:?}"
        );
    }
}

fn mine() -> Policy<Reader> {
    Policy::<Reader>::deny_all()
        .read::<Author, _>(|_| Some(Q::all()))
        .read::<Book, _>(|r| Some(book::AUTHOR_ID.exact(r.author)))
        .update::<Book, _>(|r| Some(book::AUTHOR_ID.exact(r.author)))
        .insert::<Book, _>(|r| Some(book::AUTHOR_ID.exact(r.author)))
        .delete::<Book, _>(|r| Some(book::AUTHOR_ID.exact(r.author)))
}

fn read_query(planned: Planned) -> RawQuery {
    match planned {
        Planned::Read { query, .. } => query,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_narrowing_is_anded_never_put_in_place() {
    let me = Reader { author: 1 };
    let client = json!({"filter": {"or": [
        {"lookup": {"field": "pages", "op": "gt", "value": 60}},
        {"lookup": {"field": "title", "op": "icontains", "value": "tea"}}
    ]}});
    let planned = mine()
        .apply(
            &me,
            Op::List {
                model: "library.Book".into(),
                query: raw(client.clone()),
            },
        )
        .unwrap();
    let Planned::Read {
        query,
        answer,
        model,
    } = planned
    else {
        panic!()
    };
    assert_eq!(
        (model, answer),
        ("library.Book", ReadAnswer::Rows { max: 1_000 })
    );
    let client: RawQuery = raw(client).validate::<Book>().unwrap().into_raw();
    assert_eq!(
        query.filter,
        Some(Cond::And(vec![
            book::AUTHOR_ID.exact(1).into_cond(),
            client.filter.unwrap()
        ]))
    );
    // a list is capped one row above the limit, the caller's slice kept
    assert_eq!((query.offset, query.limit), (0, Some(1_001)));
    let sliced = mine()
        .max_rows(10)
        .apply(
            &me,
            Op::List {
                model: "library.Book".into(),
                query: raw(json!({"offset": 5, "limit": 50})),
            },
        )
        .unwrap();
    let query = read_query(sliced);
    assert_eq!((query.offset, query.limit), (5, Some(11)));
    // an `and` of the caller's is joined with the narrowing, the narrowing first
    let client = json!({"filter": {"and": [
        {"lookup": {"field": "pages", "op": "gt", "value": 60}},
        {"lookup": {"field": "title", "op": "icontains", "value": "tea"}}
    ]}});
    let query = read_query(
        mine()
            .apply(
                &me,
                Op::Count {
                    model: "library.Book".into(),
                    query: raw(client),
                },
            )
            .unwrap(),
    );
    let Some(Cond::And(parts)) = query.filter else {
        panic!()
    };
    assert_eq!(parts.len(), 3);
    assert_eq!(parts[0], book::AUTHOR_ID.exact(1).into_cond());

    // a get: the key within the narrowing
    let query = read_query(
        mine()
            .apply(
                &me,
                Op::Get {
                    model: "library.Book".into(),
                    pk: json!(3),
                },
            )
            .unwrap(),
    );
    assert_eq!(
        query.filter,
        Some(Cond::And(vec![
            book::AUTHOR_ID.exact(1).into_cond(),
            book::ID.exact(3).into_cond()
        ]))
    );
}

/// Review Focus 1: counting parents by a condition on their children tells about the children.
/// Inside the relation step the children's own read narrowing applies, so the count does not
/// depend on the data of children the caller may not read.
#[tokio::test]
async fn a_condition_across_a_relation_is_no_oracle() {
    let me = Reader { author: 1 };
    // the authors with a book about coffee: only author 2 wrote one, which author 1 may not read
    let ask = json!({"filter": {"via": {"relation": "books", "cond":
        {"lookup": {"field": "title", "op": "icontains", "value": "coffee"}}}}});
    async fn count(
        policy: &Policy<Reader>,
        me: &Reader,
        store: &MemoryStore,
        query: &Value,
    ) -> u64 {
        let planned = policy
            .apply(
                me,
                Op::Count {
                    model: "library.Author".into(),
                    query: raw(query.clone()),
                },
            )
            .unwrap();
        store
            .count(read_query(planned).validate::<Author>().unwrap())
            .await
            .unwrap()
    }
    let s = store();
    let before = count(&mine(), &me, &s, &ask).await;
    // the unreadable book is changed: the answer must not change with it
    s.update::<Book>(3, row(json!({"title": "Tea"})))
        .await
        .unwrap();
    let after = count(&mine(), &me, &s, &ask).await;
    assert_eq!((before, after), (0, 0));
    // without the narrowing the same query tells (what the policy prevents)
    let plain = Query::<Author>::all()
        .filter(author::BOOKS.via(book::TITLE.icontains("tea")))
        .unwrap();
    assert_eq!(s.count(plain).await.unwrap(), 2);
    // nor does `exclude` (no book about tea that I may read: both other authors)
    let none = json!({"filter": {"not": {"via": {"relation": "books", "cond":
        {"lookup": {"field": "title", "op": "icontains", "value": "tea"}}}}}});
    assert_eq!(count(&mine(), &me, &s, &none).await, 2);

    // a step into a model with no read rule is refused, whatever the data
    let tags = json!({"filter": {"via": {"relation": "tags", "cond": {"lookup": {"field": "slug", "op": "exact", "value": "fun"}}}}});
    assert_eq!(
        mine().apply(
            &me,
            Op::Count {
                model: "library.Book".into(),
                query: raw(tags)
            }
        ),
        Err(refused("library.Tag"))
    );
    // a narrowing that crosses a relation goes inside the step too (a step inside the step, which
    // the server resolves into keys before the store runs the query)
    let crossing =
        mine().read::<Tag, _>(|r| Some(library::tag::BOOKS.via(book::AUTHOR_ID.exact(r.author))));
    let tags = json!({"filter": {"via": {"relation": "tags", "cond": "all"}}});
    let planned = read_query(
        crossing
            .apply(
                &me,
                Op::List {
                    model: "library.Book".into(),
                    query: raw(tags),
                },
            )
            .unwrap(),
    );
    let tag_rule = library::tag::BOOKS
        .via(book::AUTHOR_ID.exact(1))
        .into_cond();
    assert_eq!(
        planned.filter,
        Some(Cond::And(vec![
            book::AUTHOR_ID.exact(1).into_cond(),
            Cond::Via {
                relation: "tags".into(),
                cond: Box::new(tag_rule)
            }
        ]))
    );
}

#[test]
fn an_ordering_reaches_no_further_than_a_condition() {
    let me = Reader { author: 1 };
    // the query language orders by the model's own fields and members only: a relation's field
    // is not one
    let by_author = json!({"order": [{"field": {"name": "author__name", "desc": false}}]});
    assert_eq!(
        mine().apply(
            &me,
            Op::List {
                model: "library.Book".into(),
                query: raw(by_author)
            }
        ),
        Err(StoreError::Query(QueryError::UnknownField {
            model: "library.Book".into(),
            name: "author__name".into()
        }))
    );
}

/// Review Focus 3: an `@expression` member aggregates rows the caller may not see.
#[test]
fn an_expression_is_refused_unless_named() {
    let me = Reader { author: 1 };
    let member = || "library.Author.book_count".to_owned();
    for query in [
        json!({"filter": {"member": {"name": "book_count", "op": "gt", "value": 0}}}),
        json!({"filter": {"not": {"member": {"name": "book_count", "op": "gt", "value": 0}}}}),
        json!({"order": [{"member": {"name": "book_count", "desc": true}}]}),
    ] {
        for op in [
            Op::List {
                model: "library.Author".into(),
                query: raw(query.clone()),
            },
            Op::Count {
                model: "library.Author".into(),
                query: raw(query.clone()),
            },
        ] {
            assert_eq!(
                mine().apply(&me, op),
                Err(StoreError::Refused(format!("{}: not allowed", member())))
            );
        }
    }
    let values = || Op::ExpressionValues {
        model: "library.Author".into(),
        name: "book_count".into(),
        pks: vec![json!(1)],
    };
    assert_eq!(
        mine().apply(&me, values()),
        Err(StoreError::Refused(format!("{}: not allowed", member())))
    );
    // named: allowed, and only for the rows the caller may read
    let named = mine().expression::<Author>("book_count");
    assert_eq!(
        named.apply(&me, values()),
        Ok(Planned::ExpressionValues {
            model: "library.Author",
            name: "book_count".into(),
            pks: vec![json!(1)],
            read: Cond::All
        })
    );
    let query = json!({"filter": {"member": {"name": "book_count", "op": "gt", "value": 0}}});
    assert!(
        named
            .apply(
                &me,
                Op::Count {
                    model: "library.Author".into(),
                    query: raw(query)
                }
            )
            .is_ok()
    );
}

#[test]
#[should_panic(expected = "library.Author has no @expression member weight")]
fn a_policy_naming_no_member_stops() {
    let _ = Policy::<Reader>::deny_all().expression::<Author>("weight");
}

#[test]
fn fields_a_request_may_not_set() {
    let me = Reader { author: 1 };
    let policy = mine()
        .readonly_fields::<Book>(["price"])
        .set_on_insert(book::AUTHOR_ID, |r: &Reader| r.author);
    let label = || "library.Book".to_owned();
    // on an insert a read-only field (not set on insert) may not be named
    for new in [
        json!({"title": "x", "price": "1.00"}),
        json!({"title": "x", "author_id": 2, "price": 0}),
    ] {
        let err = policy
            .apply(
                &me,
                Op::Insert {
                    model: label(),
                    new,
                },
            )
            .unwrap_err();
        assert_eq!(
            err,
            StoreError::Refused("library.Book.price: not allowed".into())
        );
    }
    // an update may name a fixed field: checked on the stored row (unchanged accepted)
    let Planned::Update { fixed, .. } = policy
        .apply(
            &me,
            Op::Update {
                model: label(),
                pk: json!(1),
                changes: json!({"price": "1.00", "author_id": 1}),
            },
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(fixed, ["price", "author_id"]);
    // a field set on insert is forced, whatever the request says; a read-only one sent as null is
    // left to the store
    let planned = policy
        .apply(
            &me,
            Op::Insert {
                model: label(),
                new: json!({"title": "x", "author_id": 2, "price": null}),
            },
        )
        .unwrap();
    let Planned::Insert { new, .. } = planned else {
        panic!()
    };
    assert_eq!(new, json!({"title": "x", "author_id": 1}));
    // an insert gets the server's value, before its row is checked
    let planned = policy
        .apply(
            &me,
            Op::Insert {
                model: label(),
                new: json!({"title": "x"}),
            },
        )
        .unwrap();
    assert_eq!(
        planned,
        Planned::Insert {
            model: "library.Book",
            new: json!({"title": "x", "author_id": 1}),
            after: book::AUTHOR_ID.exact(1).into_cond(),
            read: Some(book::AUTHOR_ID.exact(1).into_cond())
        }
    );
    // a save may carry them (the row as read), but not change them: checked on the stored row
    let Planned::Save {
        readonly,
        on_insert,
        update,
        insert,
        ..
    } = policy
        .apply(
            &me,
            Op::Save {
                model: label(),
                row: json!({"id": 1, "author_id": 1, "title": "t", "pages": 1, "price": null}),
            },
        )
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(readonly, ["price", "author_id"]);
    assert_eq!(on_insert, [("author_id", json!(1))]);
    assert_eq!((update.is_some(), insert.is_some()), (true, true));
    // a write is a JSON object
    assert!(matches!(
        policy.apply(
            &me,
            Op::Insert {
                model: label(),
                new: json!(["x", "1.00"])
            }
        ),
        Err(StoreError::Refused(_))
    ));
}

#[test]
fn a_query_of_the_request_is_checked_before_the_policy() {
    let me = Reader { author: 1 };
    // a field the model does not have; a secret field is refused the same way (RawQuery::validate)
    let wrong = json!({"filter": {"lookup": {"field": "isbn", "op": "exact", "value": 1}}});
    assert_eq!(
        mine().apply(
            &me,
            Op::List {
                model: "library.Book".into(),
                query: raw(wrong)
            }
        ),
        Err(StoreError::Query(QueryError::UnknownField {
            model: "library.Book".into(),
            name: "isbn".into()
        }))
    );
    // the narrowing is the server's: a lookup the handles built, its type checked by them
    let query = read_query(
        mine()
            .apply(
                &me,
                Op::Count {
                    model: "library.Book".into(),
                    query: RawQuery::default(),
                },
            )
            .unwrap(),
    );
    assert!(matches!(
        query.filter,
        Some(Cond::Lookup {
            op: Lookup::Exact,
            ..
        })
    ));
    assert_eq!(<Book as BridgeModel>::LABEL, "library.Book");
}
