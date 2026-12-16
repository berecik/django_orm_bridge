//! The data API's protocol 1 (feature `remote`): every message has one fixed JSON form, an unknown
//! operation or key is an error, every `StoreError` crosses the wire keeping its variant and data
//! (a backend's text excepted, which never leaves the server), and the loopback transport.

#![cfg(feature = "remote")]

use django_orm_bridge::remote::protocol::{
    Answer, Hello, Op, PROTOCOL, Request, Response, Welcome, WireError,
};
use django_orm_bridge::remote::transport::{Transport, loopback};
use django_orm_bridge::{Deleted, FieldKind, Op as Lookup, QueryError, RawQuery, StoreError};
use serde_json::json;

fn round_trip<T>(value: &T, text: &str)
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    assert_eq!(serde_json::to_string(value).unwrap(), text);
    let back: T = serde_json::from_str(text).unwrap();
    assert_eq!(&back, value);
}

fn query(text: &str) -> RawQuery {
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_handshake_messages() {
    assert_eq!(PROTOCOL, 1);
    round_trip(
        &Hello {
            protocol: 1,
            schema: "abc".into(),
        },
        r#"{"hello":{"protocol":1,"schema":"abc"}}"#,
    );
    round_trip(
        &Welcome::Accepted {
            protocol: 1,
            schema: "abc".into(),
        },
        r#"{"welcome":{"protocol":1,"schema":"abc"}}"#,
    );
    round_trip(
        &Welcome::Refused {
            protocol: 1,
            schema: "def".into(),
            reason: "schema mismatch".into(),
        },
        r#"{"refused":{"protocol":1,"schema":"def","reason":"schema mismatch"}}"#,
    );
    for wrong in [
        r#"{"hello":{"protocol":1,"schema":"abc","x":1}}"#,
        r#"{"hello":{"protocol":1}}"#,
        r#"{"protocol":1,"schema":"abc"}"#,
        r#"{"hello":{"protocol":1,"schema":"abc"},"x":1}"#,
    ] {
        assert!(serde_json::from_str::<Hello>(wrong).is_err(), "{wrong}");
    }
    for wrong in [
        r#"{"welcome":{"protocol":1,"schema":"abc","reason":"x"}}"#,
        r#"{"welcomed":{"protocol":1,"schema":"abc"}}"#,
    ] {
        assert!(serde_json::from_str::<Welcome>(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn every_op_has_one_json_form() {
    let model = || "shop.Product".to_owned();
    let cases: Vec<(Op, &str)> = vec![
        (
            Op::Get {
                model: model(),
                pk: json!(5),
            },
            r#"{"id":1,"op":"get","model":"shop.Product","pk":5}"#,
        ),
        (
            Op::List {
                model: model(),
                query: query(r#"{"limit":10}"#),
            },
            r#"{"id":1,"op":"list","model":"shop.Product","query":{"limit":10}}"#,
        ),
        (
            Op::Count {
                model: model(),
                query: RawQuery::default(),
            },
            r#"{"id":1,"op":"count","model":"shop.Product","query":{}}"#,
        ),
        (
            Op::Insert {
                model: model(),
                new: json!({"title": "Tea"}),
            },
            r#"{"id":1,"op":"insert","model":"shop.Product","new":{"title":"Tea"}}"#,
        ),
        (
            Op::Update {
                model: model(),
                pk: json!(5),
                changes: json!({"stock": 2}),
            },
            r#"{"id":1,"op":"update","model":"shop.Product","pk":5,"changes":{"stock":2}}"#,
        ),
        (
            Op::Save {
                model: model(),
                row: json!({"id": 5, "title": "Tea"}),
            },
            r#"{"id":1,"op":"save","model":"shop.Product","row":{"id":5,"title":"Tea"}}"#,
        ),
        (
            Op::Delete {
                model: model(),
                pk: json!("a-key"),
            },
            r#"{"id":1,"op":"delete","model":"shop.Product","pk":"a-key"}"#,
        ),
        (
            Op::UpdateWhere {
                model: model(),
                query: query(r#"{"filter":{"lookup":{"field":"stock","op":"gt","value":1}}}"#),
                changes: json!({"stock": 0}),
            },
            r#"{"id":1,"op":"update_where","model":"shop.Product","query":{"filter":{"lookup":{"field":"stock","op":"gt","value":1}}},"changes":{"stock":0}}"#,
        ),
        (
            Op::DeleteWhere {
                model: model(),
                query: query(r#"{"empty":true}"#),
            },
            r#"{"id":1,"op":"delete_where","model":"shop.Product","query":{"empty":true}}"#,
        ),
        (
            Op::ExpressionValues {
                model: model(),
                name: "review_count".into(),
                pks: vec![json!(1), json!(2)],
            },
            r#"{"id":1,"op":"expression_values","model":"shop.Product","name":"review_count","pks":[1,2]}"#,
        ),
        (
            Op::Subscribe {
                model: model(),
                query: RawQuery::default(),
            },
            r#"{"id":1,"op":"subscribe","model":"shop.Product","query":{}}"#,
        ),
        (
            Op::Unsubscribe { subscription: 3 },
            r#"{"id":1,"op":"unsubscribe","subscription":3}"#,
        ),
    ];
    for (op, text) in cases {
        round_trip(&Request { id: 1, op }, text);
    }
}

#[test]
fn an_unknown_op_or_key_is_an_error() {
    for wrong in [
        // an operation protocol 1 does not have
        r#"{"id":1,"op":"truncate","model":"shop.Product"}"#,
        // a key an operation does not have
        r#"{"id":1,"op":"get","model":"shop.Product","pk":5,"fields":["title"]}"#,
        r#"{"id":1,"op":"get","model":"shop.Product","pk":5,"id2":1}"#,
        // a key missing
        r#"{"id":1,"op":"get","model":"shop.Product"}"#,
        r#"{"op":"get","model":"shop.Product","pk":5}"#,
        r#"{"id":1,"model":"shop.Product","pk":5}"#,
        // a query that is not one
        r#"{"id":1,"op":"list","model":"shop.Product","query":{"limit":10,"secret":true}}"#,
        r#"{"id":-1,"op":"get","model":"shop.Product","pk":5}"#,
        r#"{"id":1,"op":"Get","model":"shop.Product","pk":5}"#,
    ] {
        assert!(serde_json::from_str::<Request>(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn subscriptions_are_reserved_and_refused_in_protocol_1() {
    let subscribe: Request =
        serde_json::from_str(r#"{"id":4,"op":"subscribe","model":"shop.Product","query":{}}"#)
            .unwrap();
    let unsubscribe: Request =
        serde_json::from_str(r#"{"id":5,"op":"unsubscribe","subscription":3}"#).unwrap();
    for (request, name) in [(subscribe, "subscribe"), (unsubscribe, "unsubscribe")] {
        assert_eq!(request.op.name(), name);
        let refused = request.op.supported().unwrap_err();
        assert_eq!(
            StoreError::from(refused),
            StoreError::Refused(format!("{name} is not in protocol 1"))
        );
    }
    let get = Op::Get {
        model: "shop.Product".into(),
        pk: json!(1),
    };
    assert_eq!(get.supported(), Ok(()));
    assert_eq!(get.model(), Some("shop.Product"));
    assert_eq!(Op::Unsubscribe { subscription: 1 }.model(), None);
}

#[test]
fn every_answer_has_one_json_form() {
    let deleted =
        Deleted::from_counts([("shop.Product".to_owned(), 2), ("shop.Shop".to_owned(), 1)]);
    let cases: Vec<(Answer, &str)> = vec![
        (Answer::Row(Some(json!({"id": 1}))), r#"{"row":{"id":1}}"#),
        (Answer::Row(None), r#"{"row":null}"#),
        (
            Answer::Rows(vec![json!({"id": 1}), json!({"id": 2})]),
            r#"{"rows":[{"id":1},{"id":2}]}"#,
        ),
        (Answer::Rows(vec![]), r#"{"rows":[]}"#),
        (Answer::Count(3), r#"{"count":3}"#),
        (
            Answer::Deleted(deleted),
            r#"{"deleted":{"total":3,"by_model":[["shop.Product",2],["shop.Shop",1]]}}"#,
        ),
        (
            Answer::Values(vec![(json!(1), json!(4)), (json!(2), json!(null))]),
            r#"{"values":[[1,4],[2,null]]}"#,
        ),
    ];
    for (answer, text) in cases {
        round_trip(&answer, text);
        round_trip(
            &Response {
                id: 9,
                result: Ok(answer),
            },
            &format!(r#"{{"id":9,"ok":{text}}}"#),
        );
    }
    round_trip(
        &Response {
            id: 9,
            result: Err(WireError::from_store(
                StoreError::DoesNotExist {
                    model: "shop.Product".into(),
                },
                9,
            )),
        },
        r#"{"id":9,"error":{"kind":"does_not_exist","model":"shop.Product"}}"#,
    );
    for wrong in [
        r#"{"id":9}"#,
        r#"{"id":9,"ok":{"count":1},"error":{"kind":"stale","model":"a.B","pk":"1"}}"#,
        r#"{"id":9,"ok":{"count":1},"extra":1}"#,
        r#"{"id":9,"ok":{"total":1}}"#,
        r#"{"id":9,"ok":{"deleted":{"total":1,"by_model":[],"more":1}}}"#,
        r#"{"id":9,"error":{"kind":"gone"}}"#,
        r#"{"id":9,"error":{"kind":"refused","message":"x","model":"a.B"}}"#,
    ] {
        assert!(serde_json::from_str::<Response>(wrong).is_err(), "{wrong}");
    }
}

fn query_errors() -> Vec<QueryError> {
    let s = |t: &str| t.to_owned();
    let mut all = vec![
        QueryError::Secret {
            model: s("keys.Token"),
            field: s("hash"),
        },
        QueryError::UnknownField {
            model: s("shop.Product"),
            name: s("isbn"),
        },
        QueryError::UnknownRelation {
            model: s("shop.Product"),
            name: s("owner"),
        },
        QueryError::UnknownMember {
            model: s("shop.Product"),
            name: s("rank"),
        },
        QueryError::BadValue {
            model: s("shop.Product"),
            name: s("stock"),
            op: Lookup::Gt,
            value: s("\"x\""),
            expected: s("an integer"),
        },
        QueryError::NullValue {
            model: s("shop.Product"),
            name: s("stock"),
            op: Lookup::Exact,
        },
        QueryError::Projected {
            model: s("shop.Shop"),
            name: s("location"),
            srid: 2180,
        },
        QueryError::NestedVia {
            model: s("shop.Shop"),
            relation: s("products"),
            inner: s("reviews"),
        },
        QueryError::MemberAcrossRelation {
            model: s("shop.Shop"),
            relation: s("products"),
        },
        QueryError::EmptyGroup("and"),
        QueryError::EmptyGroup("or"),
        QueryError::OrderingNotCarried {
            model: s("shop.Shop"),
            reason: s("a relation path"),
        },
        QueryError::TooLarge(s("more than 1000 condition nodes")),
        QueryError::BadJson {
            model: s("shop.Product"),
            what: s("New: missing field `title`"),
        },
    ];
    for kind in [
        FieldKind::Int { bits: 16 },
        FieldKind::Int { bits: 32 },
        FieldKind::Int { bits: 64 },
        FieldKind::Float,
        FieldKind::Bool,
        FieldKind::Text,
        FieldKind::Decimal { scale: 2 },
        FieldKind::DateTime,
        FieldKind::Date,
        FieldKind::Time,
        FieldKind::Uuid,
        FieldKind::Json,
        FieldKind::Bytes,
        FieldKind::Geometry {
            geography: true,
            srid: 4326,
        },
        FieldKind::Geometry {
            geography: false,
            srid: 2180,
        },
        FieldKind::Ip,
        FieldKind::File,
        FieldKind::Other,
    ] {
        all.push(QueryError::OpNotForKind {
            model: s("shop.Product"),
            name: s("stock"),
            op: Lookup::Icontains,
            kind,
        });
        all.push(QueryError::NotOrderable {
            model: s("shop.Product"),
            name: s("data"),
            kind,
        });
    }
    // every message Django gives for a sliced queryset
    for message in [
        "Cannot filter a query once a slice has been taken.",
        "Cannot reorder a query once a slice has been taken.",
        "Cannot reverse a query once a slice has been taken.",
        "Cannot create distinct fields once a slice has been taken.",
        "Cannot update a query once a slice has been taken.",
        "Cannot use 'limit' or 'offset' with delete().",
    ] {
        all.push(QueryError::Sliced(message));
    }
    all
}

/// The library's sliced messages, as its own operations give them (so the list above is complete).
#[test]
fn the_sliced_messages_are_the_crates() {
    let sliced = RawQuery::default().slice(0, Some(1));
    let errors = [
        sliced
            .clone()
            .filter(django_orm_bridge::Cond::All)
            .unwrap_err(),
        sliced.clone().order_by(vec![]).unwrap_err(),
        sliced.clone().reverse().unwrap_err(),
        sliced.distinct().unwrap_err(),
    ];
    let known = query_errors();
    for error in errors {
        assert!(known.contains(&error), "{error:?}");
    }
}

#[test]
fn every_store_error_crosses_the_wire_with_its_variant_and_data() {
    let s = |t: &str| t.to_owned();
    let mut errors = vec![
        StoreError::DoesNotExist {
            model: s("shop.Product"),
        },
        StoreError::MultipleObjectsReturned {
            model: s("shop.Product"),
            at_least: 2,
        },
        StoreError::Refused(s(
            "cannot delete shop.Shop: shop.Product.shop still points to it",
        )),
        StoreError::NotCached {
            model: s("shop.Product"),
            what: s("every row"),
        },
        StoreError::Unavailable(s("the database is down")),
        StoreError::Stale {
            model: s("shop.Product"),
            pk: s("5"),
        },
    ];
    errors.extend(query_errors().into_iter().map(StoreError::Query));
    for error in errors {
        let wire = WireError::from_store(error.clone(), 7);
        let text = serde_json::to_string(&wire).unwrap();
        let back: WireError = serde_json::from_str(&text).unwrap();
        assert_eq!(back, wire, "{text}");
        assert_eq!(StoreError::from(back), error, "{text}");
    }
}

#[test]
fn a_conflict_and_a_foreign_key_cross_without_their_text() {
    // a driver's message may quote the row (`Key (email)=(ada@example.com) already exists`)
    let value = "ada@example.com";
    let cases = [
        (
            StoreError::Conflict(format!(
                "duplicate key value violates unique constraint \"users_email\": Key (email)=({value}) already exists"
            )),
            r#"{"kind":"conflict","request":7}"#,
            StoreError::Conflict(
                "request 7: the database refused the write as a conflict, a unique constraint or a deadlock to retry (the server's message is left out)"
                    .into(),
            ),
        ),
        (
            StoreError::ForeignKey(format!(
                "insert or update violates foreign key constraint \"fk\": Key (owner)=({value}) is not present"
            )),
            r#"{"kind":"foreign_key","request":7}"#,
            StoreError::ForeignKey(
                "request 7: a foreign key refused the write (the server's message is left out)"
                    .into(),
            ),
        ),
    ];
    for (error, wire_text, arrives) in cases {
        let text = serde_json::to_string(&WireError::from_store(error, 7)).unwrap();
        assert_eq!(text, wire_text);
        assert!(!text.contains(value));
        let back = StoreError::from(serde_json::from_str::<WireError>(&text).unwrap());
        assert_eq!(back, arrives);
    }
    for wrong in [
        r#"{"kind":"conflict","message":"Key (email)=(x) already exists"}"#,
        r#"{"kind":"foreign_key","request":7,"message":"x"}"#,
    ] {
        assert!(serde_json::from_str::<WireError>(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_few_error_forms_are_fixed() {
    let text = |e: StoreError| serde_json::to_string(&WireError::from_store(e, 7)).unwrap();
    assert_eq!(
        text(StoreError::MultipleObjectsReturned {
            model: "shop.Product".into(),
            at_least: 2
        }),
        r#"{"kind":"multiple_objects_returned","model":"shop.Product","at_least":2}"#
    );
    assert_eq!(
        text(StoreError::Refused("no".into())),
        r#"{"kind":"refused","message":"no"}"#
    );
    assert_eq!(
        text(StoreError::Query(QueryError::UnknownField {
            model: "shop.Product".into(),
            name: "isbn".into()
        })),
        r#"{"kind":"query","error":{"kind":"unknown_field","model":"shop.Product","name":"isbn"}}"#
    );
    assert_eq!(
        text(StoreError::Query(QueryError::OpNotForKind {
            model: "shop.Product".into(),
            name: "stock".into(),
            op: Lookup::Icontains,
            kind: FieldKind::Geometry {
                geography: true,
                srid: 4326
            },
        })),
        r#"{"kind":"query","error":{"kind":"op_not_for_kind","model":"shop.Product","name":"stock","op":"icontains","field_kind":"geography(4326)"}}"#
    );
    // a kind, a sliced message or a group this version does not know does not read
    for wrong in [
        r#"{"kind":"query","error":{"kind":"not_orderable","model":"a.B","name":"c","field_kind":"int8"}}"#,
        r#"{"kind":"query","error":{"kind":"sliced","message":"Cannot do that once sliced."}}"#,
        r#"{"kind":"query","error":{"kind":"empty_group","group":"xor"}}"#,
    ] {
        assert!(serde_json::from_str::<WireError>(wrong).is_err(), "{wrong}");
    }
}

#[test]
fn a_backend_error_never_leaves_the_server() {
    let wire = WireError::from_store(
        StoreError::Backend("select * from keys_token where hash = 's3cr3t'".into()),
        7,
    );
    let text = serde_json::to_string(&wire).unwrap();
    assert_eq!(text, r#"{"kind":"backend","request":7}"#);
    assert_eq!(
        StoreError::from(serde_json::from_str::<WireError>(&text).unwrap()),
        StoreError::Backend("request 7 failed on the server".into())
    );
}

#[tokio::test]
async fn the_loopback_carries_text_both_ways_in_order() {
    let (mut a, mut b) = loopback();
    a.send("one".into()).await.unwrap();
    a.send("two".into()).await.unwrap();
    b.send("back".into()).await.unwrap();
    assert_eq!(b.recv().await.unwrap().as_deref(), Some("one"));
    assert_eq!(b.recv().await.unwrap().as_deref(), Some("two"));
    assert_eq!(a.recv().await.unwrap().as_deref(), Some("back"));

    // a waiting receiver is woken by the other side
    let waiting = tokio::spawn(async move {
        let got = b.recv().await.unwrap();
        (b, got)
    });
    tokio::task::yield_now().await;
    a.send("later".into()).await.unwrap();
    let (b, got) = waiting.await.unwrap();
    assert_eq!(got.as_deref(), Some("later"));

    // a closed end: what was sent still arrives, then the end of the stream; sending fails
    let mut b = b;
    b.send("last".into()).await.unwrap();
    drop(b);
    assert_eq!(a.recv().await.unwrap().as_deref(), Some("last"));
    assert_eq!(a.recv().await.unwrap(), None);
    assert!(a.send("nobody".into()).await.is_err());
}

#[tokio::test]
async fn a_dropped_receive_loses_no_message() {
    let (mut a, mut b) = loopback();
    {
        // started and dropped before anything arrived (cancellation)
        let recv = b.recv();
        let polled = futures_timer::Delay::new(std::time::Duration::from_millis(5));
        tokio::select! {
            _ = recv => panic!("nothing was sent"),
            _ = polled => {}
        }
    }
    a.send("kept".into()).await.unwrap();
    assert_eq!(b.recv().await.unwrap().as_deref(), Some("kept"));
}

#[test]
fn keys_cross_exactly_through_a_request() {
    // the request is read through `flatten`, which buffers: big integers must stay integers
    for (pk, text) in [
        (json!(i64::MAX), "9223372036854775807"),
        (json!(u64::MAX), "18446744073709551615"),
        (json!(i64::MIN), "-9223372036854775808"),
        (json!((1_i64 << 53) + 1), "9007199254740993"),
        (json!("9.50"), "\"9.50\""),
        (
            json!("4f9c2a52-7b2e-4c55-9d2e-0b1c2d3e4f50"),
            "\"4f9c2a52-7b2e-4c55-9d2e-0b1c2d3e4f50\"",
        ),
        (json!(1.5), "1.5"),
    ] {
        round_trip(
            &Request {
                id: u64::MAX,
                op: Op::Get {
                    model: "shop.Product".into(),
                    pk: pk.clone(),
                },
            },
            &format!(
                r#"{{"id":18446744073709551615,"op":"get","model":"shop.Product","pk":{text}}}"#
            ),
        );
        round_trip(
            &Request {
                id: 1,
                op: Op::ExpressionValues {
                    model: "shop.Product".into(),
                    name: "n".into(),
                    pks: vec![pk],
                },
            },
            &format!(
                r#"{{"id":1,"op":"expression_values","model":"shop.Product","name":"n","pks":[{text}]}}"#
            ),
        );
    }
}

/// 0.5.1 (K): the id of a frame, as `serve` reads it, for an application that must answer a frame
/// itself (a rate limit in front of `serve`): a request's, and that of a frame which is no request
/// but still names one (which `serve` answers with an error under that id).
#[test]
fn the_id_of_a_frame_as_serve_reads_it() {
    use django_orm_bridge::remote::protocol::request_id;

    let request = r#"{"id":7,"op":"get","model":"shop.Product","pk":1}"#;
    assert_eq!(request_id(request), Some(7));
    assert_eq!(
        serde_json::from_str::<Request>(request).unwrap().id,
        request_id(request).unwrap()
    );
    // not a request of protocol 1, but it names its id: `serve` answers it under that id
    assert_eq!(request_id(r#"{"id":8,"op":"nope"}"#), Some(8));
    assert_eq!(
        request_id(r#"{"op":"get","id":18446744073709551615}"#),
        Some(u64::MAX)
    );
    // no id `serve` can answer: it closes the connection
    for frame in [
        r#"{"op":"get","model":"shop.Product","pk":1}"#,
        r#"{"id":"7","op":"get"}"#,
        r#"{"id":-1,"op":"get"}"#,
        r#"{"id":1.5,"op":"get"}"#,
        r#"{"id":null}"#,
        r#"[{"id":1}]"#,
        r#"{"id":1"#,
        "",
        "7",
    ] {
        assert_eq!(request_id(frame), None, "{frame}");
    }
}
