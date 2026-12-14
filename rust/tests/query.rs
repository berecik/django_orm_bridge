//! `Query`: a queryset as data. Plain: runs with `--no-default-features` as well as with `seaorm`.

mod common;

use common::{Product, Shop, product_fields as product, shop_fields as shop};
use django_orm_bridge::types::{Date, DateTime, Decimal, Time, Uuid};
use django_orm_bridge::{Cond, Geometry, Op, Order, Query, QueryError, RawQuery};
use serde_json::{Value, json};

fn title_is_x() -> django_orm_bridge::Q<Product> {
    product::TITLE.exact("x")
}

fn cond(json: Value) -> Cond {
    serde_json::from_value(json).unwrap()
}

// --- the rules of Django's lazy methods ---------------------------------------------------------

/// `../tests/data/django_querysets.json`: chains of steps on `Product.objects.all()` and what
/// Django made of them (written and checked by `python/tests/test_query_rules.py`).
#[test]
fn the_lazy_methods_do_what_django_does() {
    let text = include_str!("data/django_querysets.json");
    let rules: Vec<Value> = serde_json::from_str(text).unwrap();
    assert!(rules.len() > 20);
    for rule in &rules {
        let name = rule["case"].as_str().unwrap();
        let django = &rule["django"];
        let mut query: Result<Query<Product>, QueryError> = Ok(Query::all());
        let mut failed_at = None;
        for (i, step) in rule["steps"].as_array().unwrap().iter().enumerate() {
            let q = query.unwrap();
            let step = step.as_array().unwrap();
            query = match step[0].as_str().unwrap() {
                "filter" => q.filter(title_is_x()),
                "exclude" => q.exclude(title_is_x()),
                "slice" => Ok(q.slice(step[1].as_u64().unwrap_or(0), step[2].as_u64())),
                "order_by" => {
                    let keys =
                        step[1]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|k| match k.as_str().unwrap() {
                                "title" => product::TITLE.asc(),
                                "-title" => product::TITLE.desc(),
                                "id" => product::ID.asc(),
                                "-id" => product::ID.desc(),
                                other => panic!("{other}"),
                            });
                    q.order_by(keys.collect::<Vec<_>>())
                }
                "reverse" => q.reverse(),
                "distinct" => q.distinct(),
                "none" => Ok(q.none()),
                other => panic!("{other}"),
            };
            if query.is_err() {
                failed_at = Some(i);
                break;
            }
        }
        if let Some(error) = django.get("error") {
            let found = query.expect_err(name);
            assert_eq!(found.to_string(), error.as_str().unwrap(), "{name}");
            assert_eq!(
                failed_at,
                django["at"].as_u64().map(|a| a as usize),
                "{name}"
            );
            continue;
        }
        let raw = query.expect(name).into_raw();
        let keys = |order: &[Order]| -> Vec<String> {
            order
                .iter()
                .map(|o| match o {
                    Order::Field { name, desc } => {
                        format!("{}{name}", if *desc { "-" } else { "" })
                    }
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        let found = json!({
            "offset": raw.offset,
            "limit": raw.limit,
            "order": keys(&raw.order),
            "reversed": raw.reversed,
            "default_ordering": raw.default_ordering,
            "distinct": raw.distinct,
            "empty": raw.empty,
            // Django marks an empty query by a condition that matches nothing
            "filtered": raw.filter.is_some() || raw.empty,
            "ordered": raw.is_ordered(&[]),
            "effective": keys(&raw.effective_order(&[])),
        });
        assert_eq!(&found, django, "{name}");
    }
}

#[test]
fn filter_twice_is_and_and_exclude_is_and_not() {
    let a = product::TITLE.exact("x");
    let b = product::STOCK.gt(3);
    let c = product::PRICE.isnull(true);
    let chained = Query::<Product>::all()
        .filter(a.clone())
        .unwrap()
        .filter(b.clone())
        .unwrap();
    let at_once = Query::<Product>::all()
        .filter(a.clone() & b.clone())
        .unwrap();
    // the same queryset, the same JSON text
    assert_eq!(chained, at_once);
    assert_eq!(
        serde_json::to_string(&chained).unwrap(),
        serde_json::to_string(&at_once).unwrap()
    );
    // and-s are flattened, whichever way they nest
    let three = Query::<Product>::all()
        .filter(a.clone())
        .unwrap()
        .filter(b.clone() & c.clone())
        .unwrap();
    assert_eq!(
        three.raw().filter,
        Some(Cond::And(vec![
            a.cond().clone(),
            b.cond().clone(),
            c.cond().clone()
        ]))
    );
    assert_eq!(
        (a.clone() & (b.clone() & c.clone())).into_cond(),
        ((a.clone() & b.clone()) & c.clone()).into_cond()
    );
    let excluded = Query::<Product>::all()
        .filter(a.clone())
        .unwrap()
        .exclude(b.clone())
        .unwrap();
    assert_eq!(
        excluded.raw().filter,
        Some(Cond::And(vec![
            a.into_cond(),
            Cond::Not(Box::new(b.into_cond()))
        ]))
    );
}

#[test]
fn or_and_not_compose() {
    let either =
        product::STOCK.lt(1) | product::TITLE.startswith("a") | product::TITLE.endswith("z");
    assert!(matches!(either.cond(), Cond::Or(parts) if parts.len() == 3));
    assert!(matches!((!either).into_cond(), Cond::Not(_)));
}

#[test]
fn slicing_composes_as_django_does() {
    let q = Query::<Product>::all().slice(5, None).slice(0, Some(3));
    assert_eq!(
        (q.raw().offset, q.raw().limit, q.raw().empty),
        (5, Some(3), false)
    );
    let q = Query::<Product>::all().slice(2, Some(8)).slice(1, Some(3));
    assert_eq!((q.raw().offset, q.raw().limit), (3, Some(2)));
    assert!(Query::<Product>::all().slice(3, Some(3)).raw().empty);
    assert_eq!(
        Query::<Product>::all()
            .slice(1, Some(3))
            .filter(title_is_x()),
        Err(QueryError::Sliced(
            "Cannot filter a query once a slice has been taken."
        ))
    );
}

#[test]
fn order_by_replaces_and_reverse_flips() {
    let q = Query::<Product>::all()
        .order_by([product::TITLE.asc()])
        .unwrap()
        .order_by([product::ID.desc()])
        .unwrap();
    assert_eq!(
        q.raw().order,
        vec![Order::Field {
            name: "id".into(),
            desc: true
        }]
    );
    let q = q.reverse().unwrap();
    assert_eq!(
        q.raw().effective_order(&[]),
        vec![Order::Field {
            name: "id".into(),
            desc: false
        }]
    );
    // with nothing to flip, reverse() leaves the rows unordered, as Django; a default ordering
    // (`Meta.ordering`) is flipped
    let q = Query::<Product>::all().reverse().unwrap();
    assert!(q.raw().effective_order(&[]).is_empty());
    let default = [Order::Field {
        name: "id".into(),
        desc: false,
    }];
    assert_eq!(
        q.raw().effective_order(&default),
        vec![Order::Field {
            name: "id".into(),
            desc: true
        }]
    );
    // order_by() with no keys drops the default too
    let q = Query::<Product>::all().order_by([]).unwrap();
    assert!(q.raw().effective_order(&default).is_empty() && !q.raw().is_ordered(&default));
}

// --- values in the model's JSON form ------------------------------------------------------------

#[test]
fn values_are_written_as_the_model_writes_its_fields() {
    let lookup_value = |q: django_orm_bridge::Q<Product>| match q.into_cond() {
        Cond::Lookup { value, .. } => value,
        other => panic!("{other:?}"),
    };
    // a decimal at the field's scale, a string
    assert_eq!(
        lookup_value(product::PRICE.gte("1.5".parse::<Decimal>().unwrap())),
        json!("1.50")
    );
    // a datetime with its offset as +hh:mm, six-digit fractions only when there are some
    let moment = DateTime::parse_from_rfc3339("2026-12-14T10:00:00.12Z").unwrap();
    assert_eq!(
        lookup_value(product::ADDED.lt(moment)),
        json!("2026-12-14T10:00:00.120000+00:00")
    );
    assert_eq!(
        lookup_value(product::DAY.exact(Date::from_ymd_opt(2026, 12, 14).unwrap())),
        json!("2026-12-14")
    );
    assert_eq!(
        lookup_value(product::AT.gt(Time::from_hms_micro_opt(10, 0, 0, 5).unwrap())),
        json!("10:00:00.000005")
    );
    assert_eq!(
        lookup_value(product::CODE.exact(Uuid::from_u128(1))),
        json!("00000000-0000-0000-0000-000000000001")
    );
    // an address as Django holds it, without a prefix length
    let ip: std::net::IpAddr = "192.168.0.1".parse().unwrap();
    assert_eq!(
        lookup_value(product::IP.exact(django_orm_bridge::types::IpNetwork::from(ip))),
        json!("192.168.0.1")
    );
    assert_eq!(lookup_value(product::STOCK.is_in([1, 2])), json!([1, 2]));
    assert_eq!(lookup_value(product::STOCK.range(1, 5)), json!([1, 5]));
    assert_eq!(lookup_value(product::PRICE.isnull(true)), json!(true));
    // that these are the texts of the generated models' own JSON is checked on Django's rows in
    // the generated crate (python/tests/e2e/interface.rs)
}

#[test]
fn geographic_conditions_and_ordering() {
    let point = Geometry::point(19.9354, 50.054, 4326);
    let near = shop::LOCATION.dwithin(point.clone(), 500.0);
    assert_eq!(
        near.cond(),
        &Cond::Lookup {
            field: "location".into(),
            op: Op::Dwithin,
            value: json!({"metres": 500.0, "point": {"srid": 4326, "wkt": "POINT (19.9354 50.054)"}}),
        }
    );
    let q = Query::<Shop>::all()
        .filter(shop::LOCATION.distance_lte(point.clone(), 1000.0))
        .unwrap()
        .order_by([
            shop::LOCATION.distance_to(point.clone()).asc(),
            shop::NAME.desc(),
        ])
        .unwrap();
    assert_eq!(
        q.raw().order[0],
        Order::Distance {
            field: "location".into(),
            point,
            desc: false
        }
    );
}

#[test]
fn one_relation_step() {
    let q = shop::PRODUCTS.via(product::TITLE.icontains("tea") & product::STOCK.gt(0));
    assert_eq!(
        q.cond(),
        &Cond::Via {
            relation: "products".into(),
            cond: Box::new(
                product::TITLE.icontains("tea").into_cond() & product::STOCK.gt(0).into_cond()
            ),
        }
    );
    // a condition across a relation composes with local ones
    let both = q & shop::NAME.exact("x");
    let query = Query::<Shop>::all().exclude(both).unwrap();
    assert!(
        matches!(&query.raw().filter, Some(Cond::Not(inner)) if matches!(**inner, Cond::And(_)))
    );
    // forward too
    let _ = product::SHOP.via(shop::NAME.istartswith("the"));
}

// --- the JSON form ------------------------------------------------------------------------------

fn every_op() -> Query<Product> {
    let point = Geometry::point(1.0, 2.0, 4326);
    let conds = product::TITLE.exact("a")
        & product::TITLE.iexact("a")
        & product::TITLE.contains("a")
        & product::TITLE.icontains("a")
        & product::TITLE.startswith("a")
        & product::TITLE.istartswith("a")
        & product::TITLE.endswith("a")
        & product::TITLE.iendswith("a")
        & product::STOCK.gt(1)
        & product::STOCK.gte(1)
        & product::STOCK.lt(1)
        & product::STOCK.lte(1)
        & product::STOCK.is_in([1, 2])
        & product::PRICE.isnull(false)
        & product::STOCK.range(1, 2)
        & product::SHOP.via(
            shop::LOCATION.dwithin(point.clone(), 10.0) | !shop::LOCATION.distance_lte(point, 5.0),
        );
    Query::all()
        .filter(conds)
        .unwrap()
        .order_by([product::TITLE.asc(), product::ID.desc()])
        .unwrap()
        .reverse()
        .unwrap()
        .distinct()
        .unwrap()
        .slice(2, Some(5))
}

#[test]
fn json_round_trip_with_every_op() {
    let query = every_op();
    let text = serde_json::to_string(&query).unwrap();
    for op in Op::ALL {
        assert!(
            text.contains(&format!("\"op\":\"{}\"", op.name())),
            "{op} is missing from {text}"
        );
    }
    let back: Query<Product> = serde_json::from_str(&text).unwrap();
    assert_eq!(back, query);
    assert_eq!(serde_json::to_string(&back).unwrap(), text);
    // members are data too: a query may filter and order by an @expression member
    let raw = json!({
        "filter": {"member": {"name": "product_count", "op": "gte", "value": 2}},
        "order": [{"member": {"name": "product_count", "desc": true}}],
    });
    let members: Query<Shop> = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(serde_json::to_value(&members).unwrap(), raw);
}

#[test]
fn the_json_form_is_fixed() {
    let q = Query::<Product>::all()
        .filter(product::STOCK.gt(1))
        .unwrap()
        .slice(0, Some(10));
    assert_eq!(
        serde_json::to_string(&q).unwrap(),
        r#"{"filter":{"lookup":{"field":"stock","op":"gt","value":1}},"limit":10}"#
    );
    // every part is optional and left out at its default: all() is {}
    assert_eq!(
        serde_json::to_string(&Query::<Product>::all()).unwrap(),
        "{}"
    );
    let full = r#"{"filter":{"lookup":{"field":"stock","op":"gt","value":1}},"order":[{"field":{"name":"id","desc":true}}],"default_ordering":false,"reversed":true,"offset":2,"limit":10,"distinct":true}"#;
    let raw: RawQuery = serde_json::from_str(full).unwrap();
    assert_eq!(serde_json::to_string(&raw).unwrap(), full);
}

#[test]
fn unknown_keys_and_ops_are_refused() {
    let base = serde_json::to_value(Query::<Product>::all()).unwrap();
    let mut extra = base.clone();
    extra["select_related"] = json!(["shop"]);
    assert!(
        serde_json::from_value::<RawQuery>(extra)
            .unwrap_err()
            .to_string()
            .contains("unknown field `select_related`")
    );
    assert!(
        serde_json::from_value::<Cond>(
            json!({"lookup": {"field": "title", "op": "regex", "value": "a"}})
        )
        .is_err()
    );
    assert!(
        serde_json::from_value::<Cond>(
            json!({"lookup": {"field": "title", "op": "exact", "value": "a", "x": 1}})
        )
        .is_err()
    );
    assert!(serde_json::from_value::<Cond>(json!({"annotate": {}})).is_err());
    // what is left out is at its default
    assert_eq!(
        serde_json::from_value::<RawQuery>(base).unwrap(),
        RawQuery::default()
    );
}

// --- validate ------------------------------------------------------------------------------------

fn validate<M: django_orm_bridge::BridgeModel>(filter: Value) -> Result<Query<M>, String> {
    let raw = RawQuery {
        filter: Some(cond(filter)),
        ..RawQuery::default()
    };
    raw.validate::<M>().map_err(|e| e.to_string())
}

#[test]
fn validate_names_what_does_not_fit() {
    let lookup = |field: &str, op: &str, value: Value| json!({"lookup": {"field": field, "op": op, "value": value}});
    assert_eq!(
        validate::<Product>(lookup("gone", "exact", json!(1))).unwrap_err(),
        "shop.Product has no field gone"
    );
    assert_eq!(
        validate::<Product>(lookup("stock", "icontains", json!("a"))).unwrap_err(),
        "shop.Product.stock: the lookup icontains does not apply to a Int { bits: 32 } value"
    );
    assert_eq!(
        validate::<Product>(lookup("title", "dwithin", json!({}))).unwrap_err(),
        "shop.Product.title: the lookup dwithin does not apply to a Text value"
    );
    assert_eq!(
        validate::<Product>(lookup("stock", "exact", json!("3"))).unwrap_err(),
        "shop.Product.stock__exact: \"3\" is not a Int { bits: 32 } value"
    );
    assert_eq!(
        validate::<Product>(lookup("price", "gt", json!("x"))).unwrap_err(),
        "shop.Product.price__gt: \"x\" is not a Decimal { scale: 2 } value"
    );
    assert_eq!(
        validate::<Product>(lookup("added", "lt", json!("2026-12-14"))).unwrap_err(),
        "shop.Product.added__lt: \"2026-12-14\" is not a DateTime value"
    );
    assert_eq!(
        validate::<Product>(lookup("price", "exact", json!(null))).unwrap_err(),
        "shop.Product.price__exact: None is not a value to compare with; use isnull"
    );
    assert!(
        validate::<Product>(lookup("price", "isnull", json!("yes")))
            .unwrap_err()
            .contains("is not true or false")
    );
    assert!(
        validate::<Product>(lookup("stock", "range", json!([1])))
            .unwrap_err()
            .contains("is not a list of two values")
    );
    assert!(validate::<Product>(lookup("stock", "in", json!([1, "2"]))).is_err());
    assert!(
        validate::<Shop>(lookup(
            "location",
            "dwithin",
            json!({"point": {"srid": 4326, "wkt": "LINESTRING (0 0, 1 1)"}, "metres": 1})
        ))
        .unwrap_err()
        .contains("<a point in SRID 4326>")
    );
    assert!(
        validate::<Shop>(lookup(
            "location",
            "dwithin",
            json!({"point": {"srid": 4326, "wkt": "POINT (0 0)"}, "metres": 1})
        ))
        .is_ok()
    );
    assert!(validate::<Product>(lookup("ip", "exact", json!("10.0.0.1"))).is_ok());
    assert!(validate::<Product>(lookup("at", "gte", json!("10:00:00"))).is_ok());
    // members, relations
    let member = |name: &str, op: &str, value: Value| json!({"member": {"name": name, "op": op, "value": value}});
    assert!(validate::<Shop>(member("product_count", "gt", json!(0))).is_ok());
    assert_eq!(
        validate::<Shop>(member("gone", "gt", json!(0))).unwrap_err(),
        "shop.Shop has no expression member gone"
    );
    assert_eq!(
        validate::<Shop>(
            json!({"via": {"relation": "gone", "cond": lookup("title", "exact", json!("a"))}})
        )
        .unwrap_err(),
        "shop.Shop has no relation gone"
    );
    assert_eq!(
        validate::<Shop>(
            json!({"via": {"relation": "products", "cond": lookup("gone", "exact", json!("a"))}})
        )
        .unwrap_err(),
        "shop.Product has no field gone"
    );
    let nested = json!({"via": {"relation": "products", "cond": {"via": {"relation": "shop", "cond": lookup("name", "exact", json!("a"))}}}});
    assert_eq!(
        validate::<Shop>(nested).unwrap_err(),
        "shop.Shop.products: a condition across a relation cannot cross another one (shop)"
    );
    let across =
        json!({"via": {"relation": "products", "cond": member("product_count", "gt", json!(0))}});
    assert!(
        validate::<Shop>(across)
            .unwrap_err()
            .contains("expression members cannot be used across a relation")
    );
    assert_eq!(
        validate::<Shop>(json!({"and": []})).unwrap_err(),
        "an empty and condition"
    );
    // the order too
    let raw = RawQuery {
        order: vec![Order::Field {
            name: "gone".into(),
            desc: false,
        }],
        ..RawQuery::default()
    };
    assert_eq!(
        raw.validate::<Shop>().unwrap_err().to_string(),
        "shop.Shop has no field gone"
    );
    let raw = RawQuery {
        order: vec![Order::Distance {
            field: "name".into(),
            point: Geometry::point(0.0, 0.0, 4326),
            desc: false,
        }],
        ..RawQuery::default()
    };
    assert!(raw.validate::<Shop>().is_err());
    // deserialising a typed query validates it
    let text = r#"{"filter":{"lookup":{"field":"gone","op":"gt","value":1}},"order":[],"default_ordering":true,"reversed":false,"offset":0,"limit":null,"distinct":false,"empty":false}"#;
    assert!(
        serde_json::from_str::<Query<Product>>(text)
            .unwrap_err()
            .to_string()
            .contains("shop.Product has no field gone")
    );
}

#[test]
fn what_the_builders_write_validates() {
    let raw = every_op().into_raw();
    assert!(raw.validate::<Product>().is_ok());
}

// --- compile-fail -------------------------------------------------------------------------------

/// The builders take only the field's own value type, a condition only goes to a query of its
/// own model, `exact(None)` does not exist (Django's `=None` is `isnull`), text lookups need a text
/// field and a condition across a relation cannot cross another one. rustc's messages change
/// between releases, so the expected output (`tests/compile_fail/*.stderr`) is checked on the
/// release it was written with only (`tests/compile_fail/RUSTC`, CI's `RUST_VERSION`); elsewhere
/// (the 1.94 floor) the test says it skipped. The `seaorm` build pulls in crates whose `From`
/// impls rustc lists in its hints, so the cases run in the plain build only.
#[cfg(not(feature = "seaorm"))]
#[test]
fn compile_fail() {
    let recorded = include_str!("compile_fail/RUSTC").trim();
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let version = std::process::Command::new(rustc)
        .arg("-V")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let running = version.unwrap_or_default();
    if !running.starts_with(&format!("rustc {recorded} ")) {
        println!(
            "compile_fail: skipped on {} (recorded on {recorded})",
            running.trim()
        );
        return;
    }
    trybuild::TestCases::new().compile_fail("tests/compile_fail/*.rs");
}

// --- review round: canonical form, ranges, geography, typed members, Meta.ordering -------------

#[test]
fn the_canonical_form() {
    let a = product::TITLE.exact("a").into_cond();
    let b = product::STOCK.gt(1).into_cond();
    // a group of one, nested groups, a double negation
    let raw = RawQuery {
        filter: Some(Cond::And(vec![
            Cond::And(vec![a.clone()]),
            Cond::Not(Box::new(Cond::Not(Box::new(Cond::Or(vec![b.clone()]))))),
        ])),
        ..RawQuery::default()
    };
    assert_eq!(
        raw.clone().canonical().filter,
        Some(Cond::And(vec![a.clone(), b.clone()]))
    );
    // empty absorbs everything; a slice to nothing is empty
    let empty = Query::<Product>::all()
        .filter(product::TITLE.exact("a"))
        .unwrap()
        .none();
    assert_eq!(
        serde_json::to_string(&empty.canonical().unwrap()).unwrap(),
        r#"{"empty":true}"#
    );
    let sliced = RawQuery {
        limit: Some(0),
        offset: 3,
        ..RawQuery::default()
    };
    assert_eq!(
        sliced.canonical(),
        RawQuery {
            empty: true,
            ..RawQuery::default()
        }
    );
    // values: a datetime at UTC, a decimal at the scale, a float as a float, a UUID in lower case
    let added = DateTime::parse_from_rfc3339("2026-12-14T11:00:00+01:00").unwrap();
    let typed = Query::<Product>::all()
        .filter(product::ADDED.lt(added) & product::PRICE.gt("1.5".parse::<Decimal>().unwrap()))
        .unwrap();
    let text = serde_json::to_string(&typed.clone().canonical().unwrap()).unwrap();
    assert!(
        text.contains(r#""value":"2026-12-14T10:00:00+00:00""#),
        "{text}"
    );
    let from_json: Query<Product> = serde_json::from_value(json!({"filter": {"and": [
        {"lookup": {"field": "added", "op": "lt", "value": "2026-12-14T10:00:00Z"}},
        {"lookup": {"field": "price", "op": "gt", "value": "1.5"}},
    ]}}))
    .unwrap();
    assert_eq!(from_json, typed.canonical().unwrap());
    let float: Query<Shop> = serde_json::from_value(
        json!({"filter": {"lookup": {"field": "rating", "op": "gt", "value": 3}}}),
    )
    .unwrap();
    assert!(
        serde_json::to_string(&float)
            .unwrap()
            .contains(r#""value":3.0"#)
    );
    let uuid: Query<Product> = serde_json::from_value(
        json!({"filter": {"lookup": {"field": "code", "op": "exact", "value": "A0000000-0000-0000-0000-000000000001"}}}),
    )
    .unwrap();
    assert!(
        serde_json::to_string(&uuid)
            .unwrap()
            .contains("a0000000-0000-0000-0000-000000000001")
    );
}

#[test]
fn integers_fit_their_width_and_literals_take_it() {
    let small = product::RANK.exact(7); // an i16 field: the literal is an i16
    assert!(
        Query::<Product>::all()
            .filter(small)
            .unwrap()
            .check()
            .is_ok()
    );
    let lookup = |value: Value| json!({"lookup": {"field": "rank", "op": "gt", "value": value}});
    assert!(validate::<Product>(lookup(json!(32767))).is_ok());
    assert!(
        validate::<Product>(lookup(json!(32768)))
            .unwrap_err()
            .contains("is not a Int { bits: 16 } value")
    );
    let stock = json!({"lookup": {"field": "stock", "op": "gt", "value": 2147483648_i64}});
    assert!(validate::<Product>(stock).is_err());
}

#[test]
fn geographic_lookups_need_metres_to_be_defined() {
    let point = Geometry::point(19.9, 50.0, 4326);
    assert!(
        Query::<Shop>::all()
            .filter(shop::LOCATION.dwithin(point.clone(), 10.0))
            .unwrap()
            .check()
            .is_ok()
    );
    // a projected field: metres are not defined there
    let projected = Query::<Shop>::all()
        .filter(shop::AREA.dwithin(point.clone(), 10.0))
        .unwrap();
    assert_eq!(
        projected.check().unwrap_err().to_string(),
        "shop.Shop.area: the field is projected (SRID 2180); a distance in metres is defined only on a \
         geography field or a geometry field in SRID 4326"
    );
    // a point in another SRID, a distance that is not finite
    let other = Geometry::point(1.0, 2.0, 2180);
    assert!(
        Query::<Shop>::all()
            .filter(shop::LOCATION.dwithin(other.clone(), 10.0))
            .unwrap()
            .check()
            .is_err()
    );
    assert!(
        Query::<Shop>::all()
            .filter(shop::LOCATION.dwithin(point.clone(), f64::INFINITY))
            .unwrap()
            .check()
            .is_err()
    );
    assert!(
        Query::<Shop>::all()
            .order_by([shop::LOCATION.distance_to(other).asc()])
            .unwrap()
            .check()
            .is_err()
    );
    assert!(
        Query::<Shop>::all()
            .order_by([shop::AREA.distance_to(point).asc()])
            .unwrap()
            .check()
            .is_err()
    );
}

#[test]
fn what_a_store_checks_first() {
    // a non-finite float is written as null: the typed query is refused when it is run
    let nan = Query::<Shop>::all()
        .filter(shop::RATING.gt(f64::NAN))
        .unwrap();
    assert!(
        nan.check()
            .unwrap_err()
            .to_string()
            .contains("is not a finite number")
    );
}

#[test]
fn json_null_is_asked_with_isnull() {
    assert_eq!(
        product::EXTRA.exact(Value::Null),
        product::EXTRA.isnull(true)
    );
    assert_eq!(
        product::EXTRA.is_in([Value::Null]),
        product::EXTRA.isnull(true)
    );
    assert_eq!(
        product::EXTRA.is_in([json!({"a": 1}), Value::Null]),
        product::EXTRA.is_in([json!({"a": 1})]) | product::EXTRA.isnull(true)
    );
    // so no builder writes what validate refuses
    let q = Query::<Product>::all()
        .filter(product::EXTRA.exact(Value::Null))
        .unwrap();
    assert!(q.check().is_ok());
}

#[test]
fn empty_lists_and_negated_relations_are_queries_too() {
    let none_in = Query::<Product>::all()
        .filter(product::STOCK.is_in(Vec::<i32>::new()))
        .unwrap();
    assert_eq!(
        none_in.raw().filter,
        Some(cond(
            json!({"lookup": {"field": "stock", "op": "in", "value": []}})
        ))
    );
    assert!(none_in.check().is_ok());
    let all_in = Query::<Product>::all()
        .exclude(product::STOCK.is_in(Vec::<i32>::new()))
        .unwrap();
    assert!(all_in.check().is_ok());
    let no_tea = Query::<Shop>::all()
        .exclude(shop::PRODUCTS.via(product::TITLE.icontains("tea")))
        .unwrap();
    assert!(
        matches!(&no_tea.raw().filter, Some(Cond::Not(inner)) if matches!(**inner, Cond::Via { .. }))
    );
    assert!(no_tea.check().is_ok());
}

#[test]
fn typed_expression_members() {
    use common::shop_expressions;

    let q = Query::<Shop>::all()
        .filter(shop_expressions::PRODUCT_COUNT.gte(2))
        .unwrap()
        .order_by([shop_expressions::PRODUCT_COUNT.desc()])
        .unwrap();
    assert_eq!(
        serde_json::to_value(&q).unwrap(),
        json!({"filter": {"member": {"name": "product_count", "op": "gte", "value": 2}},
               "order": [{"member": {"name": "product_count", "desc": true}}]})
    );
    assert!(q.check().is_ok());
}

#[test]
fn meta_ordering() {
    // shop.Shop is ordered by name; reverse() flips it; order_by() drops it
    let by_name = Order::Field {
        name: "name".into(),
        desc: false,
    };
    assert_eq!(
        Query::<Shop>::all().effective_order().unwrap(),
        vec![by_name.clone()]
    );
    assert!(Query::<Shop>::all().is_ordered());
    assert_eq!(
        Query::<Shop>::all()
            .reverse()
            .unwrap()
            .effective_order()
            .unwrap(),
        vec![by_name.flipped()]
    );
    assert!(
        Query::<Shop>::all()
            .order_by([])
            .unwrap()
            .effective_order()
            .unwrap()
            .is_empty()
    );
    // shop.Product's Meta.ordering is not carried: refused only where a query relies on it
    assert_eq!(
        Query::<Product>::all()
            .effective_order()
            .unwrap_err()
            .to_string(),
        "shop.Product: the query is ordered by Meta.ordering, which is not carried to Rust \
         (shop__name: a relation path); order it explicitly"
    );
    assert!(
        Query::<Product>::all()
            .order_by([product::ID.asc()])
            .unwrap()
            .effective_order()
            .is_ok()
    );
}

/// The guarantee the compile-fail cases check, checked on every toolchain: a text lookup exists
/// on a text handle only (the builders are bounded by these traits).
#[test]
fn text_lookups_exist_on_text_handles_only() {
    use std::marker::PhantomData;

    trait NotText {
        const TEXT: bool = false;
    }
    struct Probe<T>(PhantomData<T>);
    impl<T> NotText for Probe<T> {}
    impl<T: django_orm_bridge::TextValue> Probe<T> {
        const TEXT: bool = true;
    }
    // checked when the test compiles: a failure is a compile error on every toolchain
    const _: () = assert!(Probe::<String>::TEXT);
    const _: () = assert!(!Probe::<i32>::TEXT && !Probe::<i64>::TEXT && !Probe::<f64>::TEXT);
    const _: () =
        assert!(!Probe::<Uuid>::TEXT && !Probe::<Decimal>::TEXT && !Probe::<DateTime>::TEXT);
}
