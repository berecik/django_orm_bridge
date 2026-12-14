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
