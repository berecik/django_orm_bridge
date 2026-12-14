//! The database-free build: runs with `--no-default-features` as well as with `seaorm`.

use django_orm_bridge::Geometry;

#[test]
fn geometry_json_round_trip() {
    let g = Geometry::from_wkt("POINT (19.9354 50.054)", 4326).unwrap();
    let json = serde_json::to_value(&g).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"srid": 4326, "wkt": "POINT (19.9354 50.054)"})
    );
    assert_eq!(serde_json::from_value::<Geometry>(json).unwrap(), g);
}

#[test]
fn types_are_the_plain_crates() {
    let _: django_orm_bridge::types::DateTime =
        chrono::DateTime::parse_from_rfc3339("2026-12-14T10:00:00+01:00").unwrap();
    let _: django_orm_bridge::types::Decimal = "10.50".parse().unwrap();
}

#[test]
fn wkt_round_trips_for_every_kind() {
    for wkt in [
        "POINT (1 2)",
        "LINESTRING (0 0, 1 1.5, 2 -3)",
        "POLYGON ((0 0, 4 0, 4 4, 0 0), (1 1, 2 1, 2 2, 1 1))",
        "MULTIPOINT ((1 2), (3 4))",
        "MULTILINESTRING ((0 0, 1 1), (2 2, 3 3))",
        "MULTIPOLYGON (((0 0, 4 0, 4 4, 0 0)), ((5 5, 6 5, 6 6, 5 5)))",
        "GEOMETRYCOLLECTION (POINT (1 2), LINESTRING (0 0, 1 1))",
    ] {
        let g = Geometry::from_wkt(wkt, 4326).unwrap();
        assert_eq!(g.to_wkt(), wkt);
        assert_eq!(g.srid(), 4326);
    }
}

#[test]
fn geometry_without_srid_writes_null() {
    let g = Geometry {
        srid: None,
        geom: geo_types::Point::new(1.5, -2.0).into(),
    };
    let json = serde_json::to_value(&g).unwrap();
    assert_eq!(
        json,
        serde_json::json!({"srid": null, "wkt": "POINT (1.5 -2)"})
    );
    assert_eq!(serde_json::from_value::<Geometry>(json).unwrap(), g);
    assert_eq!(g.srid(), 0);
}

#[test]
fn invalid_wkt_is_a_serde_error() {
    let json = serde_json::json!({"srid": 4326, "wkt": "POINT (1"});
    let error = serde_json::from_value::<Geometry>(json).unwrap_err();
    assert!(error.is_data(), "{error}");
}

#[test]
fn empty_geometries_round_trip() {
    for wkt in [
        "LINESTRING EMPTY",
        "POLYGON EMPTY",
        "MULTIPOINT EMPTY",
        "MULTILINESTRING EMPTY",
        "MULTIPOLYGON EMPTY",
        "GEOMETRYCOLLECTION EMPTY",
    ] {
        let g = Geometry::from_wkt(wkt, 4326).unwrap();
        assert_eq!(g.to_wkt(), wkt);
        let json = serde_json::to_value(&g).unwrap();
        assert_eq!(json, serde_json::json!({"srid": 4326, "wkt": wkt}));
        assert_eq!(serde_json::from_value::<Geometry>(json).unwrap(), g);
    }
}

#[test]
fn empty_members_print_as_empty() {
    let empty = geo_types::Polygon::new(geo_types::LineString::new(vec![]), vec![]);
    let square = geo_types::Polygon::new(
        geo_types::LineString::from(vec![(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)]),
        vec![],
    );
    let g = Geometry {
        srid: Some(4326),
        geom: geo_types::MultiPolygon::new(vec![empty, square]).into(),
    };
    let wkt = g.to_wkt();
    assert_eq!(wkt, "MULTIPOLYGON (EMPTY, ((0 0, 1 0, 1 1, 0 0)))");
    let back = Geometry::from_wkt(&wkt, 4326).unwrap();
    assert_eq!(back.to_wkt(), wkt);

    let lines = geo_types::MultiLineString::new(vec![
        geo_types::LineString::new(vec![]),
        geo_types::LineString::from(vec![(0.0, 0.0), (1.0, 1.0)]),
    ]);
    let g = Geometry {
        srid: Some(4326),
        geom: lines.into(),
    };
    assert_eq!(g.to_wkt(), "MULTILINESTRING (EMPTY, (0 0, 1 1))");
    let back = Geometry::from_wkt(&g.to_wkt(), 4326).unwrap();
    assert_eq!(back.to_wkt(), g.to_wkt());
}

#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Addresses {
    #[serde(with = "django_orm_bridge::serde_ip")]
    one: django_orm_bridge::types::IpNetwork,
    #[serde(with = "django_orm_bridge::serde_ip::option")]
    maybe: Option<django_orm_bridge::types::IpNetwork>,
}

#[test]
fn an_address_is_written_as_django_holds_it() {
    for (one, maybe) in [
        (
            serde_json::json!("192.168.0.1"),
            serde_json::json!("::ffff:192.168.0.1"),
        ),
        (serde_json::json!("10.0.0.0/8"), serde_json::Value::Null),
        (
            serde_json::json!("2001:db8::1"),
            serde_json::json!("2001:db8::/32"),
        ),
    ] {
        let json = serde_json::json!({"one": one, "maybe": maybe});
        let read: Addresses = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(serde_json::to_value(&read).unwrap(), json);
    }
    let read: Addresses =
        serde_json::from_value(serde_json::json!({"one": "192.168.0.1/32", "maybe": null}))
            .unwrap();
    assert_eq!(serde_json::to_value(&read).unwrap()["one"], "192.168.0.1");
    assert!(
        serde_json::from_value::<Addresses>(serde_json::json!({"one": "x", "maybe": null}))
            .is_err()
    );
}

#[test]
fn the_schema_version_is_plain_data() {
    const VERSION: django_orm_bridge::SchemaVersion = django_orm_bridge::SchemaVersion {
        hash: "abc",
        migrations: &[("shop", &["0001_initial"])],
        replaced: &[],
    };
    assert_eq!(VERSION.migrations[0].1, ["0001_initial"]);
}
