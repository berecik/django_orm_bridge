//! The JSON form of datetimes and times, as Django writes them (`datetime.isoformat()`): a numeric
//! offset (`+00:00`, never `Z`), and microseconds only when there are some. Plain build.

use django_orm_bridge::types::{DateTime, Time};
use serde_json::json;

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Row {
    #[serde(with = "django_orm_bridge::serde_datetime")]
    at: DateTime,
    #[serde(with = "django_orm_bridge::serde_datetime::option")]
    maybe: Option<DateTime>,
    #[serde(with = "django_orm_bridge::serde_time")]
    time: Time,
    #[serde(with = "django_orm_bridge::serde_time::option")]
    maybe_time: Option<Time>,
}

fn round_trip(value: serde_json::Value) -> serde_json::Value {
    serde_json::to_value(serde_json::from_value::<Row>(value).unwrap()).unwrap()
}

#[test]
fn datetimes_write_django_text() {
    for (at, maybe, time, maybe_time) in [
        (
            "2026-12-14T20:23:07.038225+00:00",
            json!(null),
            "10:00:00",
            json!(null),
        ),
        (
            "2026-12-14T20:23:07+00:00",
            json!("2000-01-03T04:05:06+01:00"),
            "10:00:00.000123",
            json!("23:59:59.999999"),
        ),
        (
            "2026-12-14T10:00:00.120000-05:30",
            json!("1999-12-31T23:59:59.000001+14:00"),
            "00:00:00",
            json!("12:30:00"),
        ),
        (
            "0033-02-01T00:00:00-00:30",
            json!(null),
            "01:02:03.100000",
            json!(null),
        ),
    ] {
        let value = json!({"at": at, "maybe": maybe, "time": time, "maybe_time": maybe_time});
        assert_eq!(round_trip(value.clone()), value);
    }
}

#[test]
fn z_and_other_offsets_are_read() {
    let read: Row = serde_json::from_value(json!({
        "at": "2026-12-14T20:23:07.038225Z", "maybe": "2026-12-14T20:23:07Z",
        "time": "10:00:00.5", "maybe_time": null,
    }))
    .unwrap();
    assert_eq!(
        read.at,
        DateTime::parse_from_rfc3339("2026-12-14T20:23:07.038225+00:00").unwrap()
    );
    let back = serde_json::to_value(&read).unwrap();
    assert_eq!(back["at"], "2026-12-14T20:23:07.038225+00:00");
    assert_eq!(back["maybe"], "2026-12-14T20:23:07+00:00");
    assert_eq!(back["time"], "10:00:00.500000");
    assert!(
        serde_json::from_value::<Row>(
            json!({"at": "x", "maybe": null, "time": "10:00:00", "maybe_time": null})
        )
        .is_err()
    );
}

#[test]
fn an_offset_with_seconds_round_trips() {
    // Python writes the seconds of an offset (old local mean times): `-05:50:36`
    let value = json!({"at": "1880-01-01T00:00:00-05:50:36", "maybe": null, "time": "10:00:00", "maybe_time": null});
    assert_eq!(round_trip(value.clone()), value);
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Prices {
    #[serde(
        serialize_with = "django_orm_bridge::serde_decimal::serialize::<2, _>",
        deserialize_with = "django_orm_bridge::serde_decimal::deserialize"
    )]
    price: django_orm_bridge::types::Decimal,
    #[serde(
        serialize_with = "django_orm_bridge::serde_decimal::option::serialize::<3, _>",
        deserialize_with = "django_orm_bridge::serde_decimal::option::deserialize"
    )]
    maybe: Option<django_orm_bridge::types::Decimal>,
}

#[test]
fn decimals_write_django_text_at_the_columns_scale() {
    for (price, maybe) in [
        ("0.00", json!(null)),
        ("10.50", json!("1.500")),
        ("-5.25", json!("-0.001")),
        (
            "123456789012345678901234.56",
            json!("99999999999999999999999.999"),
        ),
    ] {
        let value = json!({"price": price, "maybe": maybe});
        assert_eq!(
            serde_json::to_value(serde_json::from_value::<Prices>(value.clone()).unwrap()).unwrap(),
            value
        );
    }
    // what the database gives back for a zero (`0`, scale lost) is written at the column's scale,
    // as Django writes it; a number is read too, but written as text
    let read: Prices = serde_json::from_value(json!({"price": "0", "maybe": 1.5})).unwrap();
    assert_eq!(
        serde_json::to_value(&read).unwrap(),
        json!({"price": "0.00", "maybe": "1.500"})
    );
}

#[test]
fn a_leap_second_is_refused() {
    for row in [
        json!({"at": "2016-12-31T23:59:60Z", "maybe": null, "time": "10:00:00", "maybe_time": null}),
        json!({"at": "2016-12-31T23:59:59+00:00", "maybe": "2016-12-31T23:59:60.5+00:00", "time": "10:00:00", "maybe_time": null}),
        json!({"at": "2016-12-31T23:59:59+00:00", "maybe": null, "time": "23:59:60", "maybe_time": null}),
        json!({"at": "2016-12-31T23:59:59+00:00", "maybe": null, "time": "10:00:00", "maybe_time": "23:59:60.000001"}),
    ] {
        let error = serde_json::from_value::<Row>(row.clone()).unwrap_err();
        assert!(error.to_string().contains("leap second"), "{row}: {error}");
    }
}
