//! `docs/remote.md` cannot drift from protocol 1: every line of a block marked `<!-- wire -->`
//! reads as one message (`Hello`, `Welcome`, `Closing`, `Request`, `Response`) and is written back
//! byte for byte, and every operation, answer, error kind and query error kind has a line.

#![cfg(feature = "remote")]

use std::collections::BTreeSet;

use django_orm_bridge::remote::protocol::{Closing, Hello, Request, Response, Welcome};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

const PAGE: &str = include_str!("../../docs/remote.md");
const MARK: &str = "<!-- wire -->\n```json\n";

/// The lines of the page's wire blocks.
fn wire_lines(page: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    for block in page.split(MARK).skip(1) {
        let block = block.split("```").next().expect("a wire block is closed");
        lines.extend(block.lines().filter(|l| !l.is_empty()));
    }
    lines
}

/// The line as the message `T`, written back.
fn again<T: Serialize + DeserializeOwned>(line: &str) -> Option<String> {
    let message: T = serde_json::from_str(line).ok()?;
    Some(serde_json::to_string(&message).expect("a message is JSON"))
}

#[derive(Debug, PartialEq)]
enum Read {
    Hello,
    Welcome,
    Closing,
    Request(Request),
    Response(Response),
}

/// What the line is, if it is a message of protocol 1 written exactly as the protocol writes it.
fn read(line: &str) -> Result<Read, String> {
    let written = if let Some(w) = again::<Hello>(line) {
        (w, Read::Hello)
    } else if let Some(w) = again::<Welcome>(line) {
        (w, Read::Welcome)
    } else if let Some(w) = again::<Closing>(line) {
        (w, Read::Closing)
    } else if let Some(w) = again::<Request>(line) {
        (w, Read::Request(serde_json::from_str(line).unwrap()))
    } else if let Some(w) = again::<Response>(line) {
        (w, Read::Response(serde_json::from_str(line).unwrap()))
    } else {
        return Err(format!("not a message of protocol 1: {line}"));
    };
    if written.0 != line {
        return Err(format!(
            "written back otherwise:\n  page: {line}\n  code: {}",
            written.0
        ));
    }
    Ok(written.1)
}

fn kinds(value: &Value, path: &[&str]) -> Option<String> {
    let mut v = value;
    for key in path {
        v = v.get(key)?;
    }
    v.as_str().map(str::to_owned)
}

#[test]
fn every_message_on_the_page_is_protocol_1_written_as_the_protocol_writes_it() {
    let lines = wire_lines(PAGE);
    assert!(lines.len() > 40, "the page's wire blocks were not found");
    let wrong: Vec<String> = lines.iter().filter_map(|l| read(l).err()).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn every_operation_answer_and_error_has_a_line() {
    let [mut ops, mut answers, mut errors, mut query_errors] = <[BTreeSet<String>; 4]>::default();
    let mut seen = BTreeSet::new();
    for line in wire_lines(PAGE) {
        match read(line).unwrap() {
            Read::Request(r) => {
                ops.insert(r.op.name().to_owned());
            }
            Read::Response(r) => match &r.result {
                Ok(answer) => {
                    answers.insert(answer.kind().to_owned());
                }
                Err(error) => {
                    let json = serde_json::to_value(error).unwrap();
                    errors.extend(kinds(&json, &["kind"]));
                    query_errors.extend(kinds(&json, &["error", "kind"]));
                }
            },
            other => {
                seen.insert(format!("{other:?}"));
            }
        }
    }
    let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(
        seen,
        set(&["Closing", "Hello", "Welcome"]),
        "the handshake and closing"
    );
    // the operations of `Op`, the answers of `Answer`, the kinds of `WireError` and of the
    // `QueryError` wire form (protocol.rs)
    assert_eq!(
        ops,
        set(&[
            "get",
            "list",
            "count",
            "insert",
            "update",
            "save",
            "delete",
            "update_where",
            "delete_where",
            "expression_values",
            "subscribe",
            "unsubscribe"
        ])
    );
    assert_eq!(answers, set(&["row", "rows", "count", "deleted", "values"]));
    assert_eq!(
        errors,
        set(&[
            "does_not_exist",
            "multiple_objects_returned",
            "backend",
            "conflict",
            "foreign_key",
            "refused",
            "unavailable",
            "not_cached",
            "stale",
            "query"
        ])
    );
    assert_eq!(
        query_errors,
        set(&[
            "secret",
            "sliced",
            "unknown_field",
            "unknown_relation",
            "unknown_member",
            "op_not_for_kind",
            "bad_value",
            "null_value",
            "projected",
            "nested_via",
            "member_across_relation",
            "empty_group",
            "ordering_not_carried",
            "too_large",
            "not_orderable",
            "bad_json"
        ])
    );
}

#[test]
fn a_line_the_protocol_does_not_write_so_is_caught() {
    // an unknown key, a key out of order, a value the protocol writes otherwise
    for wrong in [
        r#"{"hello":{"protocol":1,"schema":"a","extra":1}}"#,
        r#"{"op":"get","id":1,"model":"library.Book","pk":3}"#,
        r#"{"id":1,"ok":{"count":2.0}}"#,
        r#"{"id":1,"error":{"kind":"query","error":{"kind":"sliced","message":"cut"}}}"#,
    ] {
        assert!(read(wrong).is_err(), "{wrong}");
    }
    let page = "<!-- wire -->\n```json\n{\"closing\":\"bye\"}\n```\n";
    assert_eq!(wire_lines(page), [r#"{"closing":"bye"}"#]);
}
