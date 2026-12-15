//! `SeaOrmStore` against Django: the cases of `tests/e2e/queries.py` asked of the database Django
//! filled (each in a transaction rolled back), the writes (`create`, `save`, a queryset's `update`
//! as one statement, `delete` with CASCADE / PROTECT / SET_NULL), atomicity, the errors, and the
//! models used as Django's.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`; needs the crate's `seaorm`
//! feature and `DATABASE_URL`. The proof runs only when `BRIDGE_QUERIES_FILE` is given, on rows
//! nothing else has written to; the other tests write only inside transactions they roll back.

#![cfg(feature = "seaorm")]

mod proof;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use django_models::auth::user;
use django_models::shapes::{defaults, place};
use django_models::shop::category::{self, CategoryLike};
use django_models::shop::product::{self, ProductLike};
use django_models::shop::shop::{self, ShopLike};
use django_orm_bridge::{Geometry, Query, SeaOrmStore, Store, StoreError};
use proof::{ask, failure, read, same};
use sea_orm::{ConnectionTrait, Database, DatabaseConnection, DatabaseTransaction};

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn connect() -> DatabaseConnection {
    Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL names the migrated database"))
        .await
        .expect("the database")
}

/// A store on a transaction that the test rolls back.
async fn scratch() -> SeaOrmStore<DatabaseTransaction> {
    SeaOrmStore::new(connect().await).begin().await.expect("a transaction")
}

fn new_shop() -> shop::New {
    shop::New {
        id: None,
        name: None,
        r#type: None,
        location: Geometry::point(1.0, 2.0, 4326),
        opened: None,
        changed: None,
        meta: None,
        last_ip: None,
        logo: None,
        logo_url: None,
        owner_id: None,
    }
}

fn new_product(shop_id: i64, title: &str) -> product::New {
    product::New { id: None, shop_id, title: title.into(), price_cents: None, note: None }
}

#[tokio::test]
async fn the_sql_store_answers_as_django() {
    let Some(queries) = read("BRIDGE_QUERIES_FILE") else {
        println!("queryset: skipped (BRIDGE_QUERIES_FILE is not set)");
        return;
    };
    let base = SeaOrmStore::new(connect().await);
    let mut failures = Vec::new();
    for case in &queries {
        let store = base.begin().await.expect("a transaction");
        let found = ask(&store, case).await;
        store.rollback().await.expect("rolled back");
        if !same(case, &found) {
            failures.push(failure(case, &found));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    println!("queryset: {} queries answered as Django by SeaOrmStore", queries.len());
}

/// The SQL of a few queries, for the eye (`--show-output`) and for its shape.
#[tokio::test]
async fn the_sql_of_a_query() {
    let store = SeaOrmStore::new(connect().await);
    let show = |name: &str, sql: String| {
        println!("sql: {name}: {sql}");
        sql
    };
    let q = Query::<shop::Model>::all()
        .exclude(shop::fields::PRODUCTS.via(product::fields::TITLE.icontains("50%_\\")))
        .unwrap()
        .filter(shop::fields::TYPE.isnull(false) | shop::fields::PRODUCTS.is_empty())
        .unwrap()
        .order_by([shop::fields::TYPE.desc()])
        .unwrap()
        .slice(1, Some(3));
    let statement = store.select_sql(q).unwrap().expect("a statement");
    let sql = show("exclude across a relation, Or, order, slice", statement.to_string());
    assert!(sql.contains("(NOT (EXISTS(SELECT 1 FROM \"shop_product\" AS \"orm_bridge_v1\""), "{sql}");
    assert!(sql.contains("UPPER(\"orm_bridge_v1\".\"title\") LIKE UPPER(E'%50\\\\%\\\\_\\\\\\\\%') ESCAPE '\\'"), "{sql}");
    assert!(sql.contains("ORDER BY \"shop_shop\".\"type\" DESC NULLS FIRST, \"shop_shop\".\"id\" ASC NULLS LAST"), "{sql}");
    assert!(!sql.contains(" JOIN "), "{sql}");
    let values = statement.values.expect("bound values").0;
    assert!(values.iter().any(|v| format!("{v:?}").contains(r"%50\\%\\_\\\\%")), "{values:?}");
    let q = Query::<shop::Model>::all()
        .exclude(shop::fields::TYPE.exact("café"))
        .unwrap()
        .filter(shop::fields::CATEGORIES.via(category::fields::SLUG.exact("food")))
        .unwrap()
        .filter(shop::fields::LOCATION.distance_lte(Geometry::point(21.0, 52.0, 4326), 1000.0))
        .unwrap()
        .filter(shop::expressions::TOP_PRICE.gt(5))
        .unwrap()
        .order_by([shop::expressions::PRODUCT_COUNT.desc()])
        .unwrap();
    let sql = show("negated nullable field, many-to-many, sphere, member", store.select_sql(q).unwrap().unwrap().to_string());
    assert!(sql.contains("(NOT ((\"shop_shop\".\"type\" = 'café' AND \"shop_shop\".\"type\" IS NOT NULL)))"), "{sql}");
    assert!(sql.contains("INNER JOIN \"shop_shop_categories\" AS \"orm_bridge_t"), "{sql}");
    assert!(sql.contains("ST_DistanceSphere(\"shop_shop\".\"location\""), "{sql}");
    let q = Query::<place::Model>::all()
        .filter(place::fields::LOCATION.dwithin(Geometry::point(21.0, 52.0, 4326), 1000.0))
        .unwrap()
        .filter(place::fields::ID.is_in(Vec::<i64>::new()))
        .unwrap();
    let sql = show("geography, in []", store.select_sql(q).unwrap().unwrap().to_string());
    assert!(sql.contains("ST_DWithin(\"shapes_place\".\"location\", CAST(ST_GeomFromText("), "{sql}");
    assert!(sql.contains("FALSE"), "{sql}");
    assert!(store.select_sql(Query::<place::Model>::all().none()).unwrap().is_none());
    // an `in` list is one array parameter, whatever its length
    let q = Query::<product::Model>::all().filter(product::fields::ID.is_in(1..=70_000)).unwrap();
    let statement = store.select_sql(q).unwrap().unwrap();
    assert_eq!(statement.values.as_ref().map(|v| v.0.len()), Some(1));
    assert!(statement.sql.contains("\"shop_product\".\"id\" = ANY(CAST($1 AS bigint[]))"), "{}", statement.sql);
}

/// The SQL at the limits of a query (`MAX_NODES`, `MAX_DEPTH`) builds and renders on the default
/// stack of a test thread in a debug build, and runs.
#[tokio::test]
async fn the_sql_at_the_limits() {
    use django_orm_bridge::{MAX_DEPTH, MAX_NODES, RawQuery};
    let store = scratch().await;
    let parts: Vec<serde_json::Value> = (0..MAX_NODES - 1)
        .map(|i| serde_json::json!({"lookup": {"field": "id", "op": "exact", "value": i}}))
        .collect();
    let wide: RawQuery = serde_json::from_value(serde_json::json!({"filter": {"or": parts}})).unwrap();
    let mut cond = serde_json::json!({"lookup": {"field": "type", "op": "exact", "value": "x"}});
    for _ in 1..MAX_DEPTH {
        cond = serde_json::json!({"not": cond});
    }
    let deep: RawQuery = serde_json::from_value(serde_json::json!({"filter": cond})).unwrap();
    for raw in [wide, deep] {
        let query = raw.validate::<shop::Model>().unwrap();
        store.list(query).await.unwrap();
    }
    store.rollback().await.unwrap();
}

#[tokio::test]
async fn keys_are_not_changed_and_update_sets_auto_now() -> TestResult {
    let store = scratch().await;
    let s = shop::Model::objects(&store).create(new_shop()).await?;
    // `Changes` has no key field; JSON naming one is refused when it is read
    assert!(serde_json::from_value::<shop::Changes>(serde_json::json!({"id": 5})).is_err());
    // update(pk) is Django's save(update_fields=...): auto_now set
    let renamed = store.update::<shop::Model>(s.id, shop::Changes { name: Some("x".into()), ..Default::default() }).await?;
    assert!(renamed.changed > s.changed);
    // no changes: nothing written
    let same = store.update::<shop::Model>(s.id, shop::Changes::default()).await?;
    assert_eq!(same.changed, renamed.changed);
    store.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn create_applies_djangos_defaults() -> TestResult {
    let store = scratch().await;
    // as `Defaults.objects.create()` and `Place.objects.create(title=...)` wrote them (rows.py)
    let django_defaults = defaults::Model::objects(&store).first().await?.expect("Django's row");
    let mine = defaults::Model::objects(&store)
        .create(defaults::New { id: None, price: None, day: None, moment: None, r#ref: None, spot: None })
        .await?;
    assert_ne!(mine.id, django_defaults.id);
    assert_eq!(defaults::Model { id: django_defaults.id, ..mine.clone() }, django_defaults);
    let start = django_orm_bridge::__private::now();
    let new = place::New { id: None, title: "rust defaults".into(), location: None, r#type: None, image_file: None, created_date: None };
    let made = place::Model::objects(&store).create(new).await?;
    let django_place = place::Model::objects(&store).get(place::fields::TITLE.exact("django defaults")).await?;
    assert_eq!((&made.location, &made.r#type, &made.image_file), (&django_place.location, &django_place.r#type, &django_place.image_file));
    assert!(made.created_date.expect("auto_now_add").timestamp_micros() >= start.timestamp_micros());
    // what the store returned is what the database holds
    assert_eq!(store.get::<place::Model>(made.id).await?, Some(made));
    store.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn save_writes_the_row_and_auto_now() -> TestResult {
    let store = scratch().await;
    let mut s = shop::Model::objects(&store).create(new_shop()).await?;
    let changed = s.changed;
    s.name = "saved".into();
    let saved = s.save(&store).await?;
    assert!(saved.changed > changed); // auto_now on save
    assert_eq!(saved.opened, s.opened); // auto_now_add on insert only
    s.refresh_from_db(&store).await?;
    assert_eq!(s.name, "saved");
    // a row whose key is not there yet is inserted
    let mut copy = s.clone();
    copy.id = s.id + 1_000_000;
    copy.save(&store).await?;
    assert_eq!(store.get::<shop::Model>(copy.id).await?.map(|c| c.name), Some("saved".into()));
    store.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn a_querysets_update_is_one_statement_without_auto_now() -> TestResult {
    let mut db = connect().await;
    let updates = Arc::new(AtomicUsize::new(0));
    let seen = updates.clone();
    db.set_metric_callback(move |info| {
        if info.statement.sql.trim_start().starts_with("UPDATE") {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });
    let store = SeaOrmStore::new(db).begin().await?;
    let s = shop::Model::objects(&store).create(new_shop()).await?;
    for title in ["a", "b", "c"] {
        product::Model::objects(&store).create(new_product(s.id, title)).await?;
    }
    let before = updates.load(Ordering::SeqCst);
    let note = product::Changes { note: Some(Some("bulk".into())), ..Default::default() };
    let n = s.products(&store).update(note).await?;
    assert_eq!((n, updates.load(Ordering::SeqCst) - before), (3, 1));
    assert_eq!(s.products(&store).filter(product::fields::NOTE.exact("bulk")).count().await?, 3);
    // Django's QuerySet.update() leaves auto_now alone
    let rename = shop::Changes { name: Some("renamed".into()), ..Default::default() };
    shop::Model::objects(&store).filter(shop::fields::ID.exact(s.id)).update(rename).await?;
    let stored = store.get::<shop::Model>(s.id).await?.expect("the shop");
    assert_eq!((stored.name.as_str(), stored.changed), ("renamed", s.changed));
    store.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn delete_follows_on_delete() -> TestResult {
    let store = scratch().await;
    // CASCADE: the shop's products and its category links go with it
    let s = shop::Model::objects(&store).create(new_shop()).await?;
    product::Model::objects(&store).create(new_product(s.id, "x")).await?;
    let link = django_models::shop::shop_categories::New { id: None, shop_id: s.id, category_id: "food".into() };
    django_models::shop::shop_categories::Model::objects(&store).create(link).await?;
    assert_eq!(s.clone().delete(&store).await?.total, 3);
    assert_eq!(product::Model::objects(&store).filter(product::fields::SHOP_ID.exact(s.id)).count().await?, 0);
    // SET_NULL: a child category loses its parent
    let parent = category::Model::objects(&store).create(category::New { slug: "p".into(), parent_id: None }).await?;
    let child = category::Model::objects(&store).create(category::New { slug: "c".into(), parent_id: Some("p".into()) }).await?;
    assert_eq!(child.parent(&store).await?.map(|p| p.slug), Some("p".into()));
    assert_eq!(parent.delete(&store).await?.total, 1);
    assert_eq!(store.get::<category::Model>("c".into()).await?.expect("the child").parent_id, None);
    // PROTECT: a user who owns a shop cannot go, and nothing is deleted
    let owner = user::Model::objects(&store)
        .create(user::New {
            id: None, password: "!".into(), last_login: None, is_superuser: None, username: "owner".into(),
            first_name: String::new(), last_name: String::new(), email: String::new(), is_staff: None,
            is_active: None, date_joined: None,
        })
        .await?;
    let owned = shop::Model::objects(&store).create(shop::New { owner_id: Some(owner.id), ..new_shop() }).await?;
    let refused = owner.clone().delete(&store).await.unwrap_err();
    assert!(matches!(&refused, StoreError::Refused(m) if m.contains("shop.Shop.owner")), "{refused}");
    assert_eq!(owned.owner(&store).await?.map(|u| u.id), Some(owner.id));
    store.rollback().await?;
    Ok(())
}

#[tokio::test]
async fn a_transaction_is_atomic() -> TestResult {
    let base = SeaOrmStore::new(connect().await);
    let tx = base.begin().await?;
    let s = shop::Model::objects(&tx).create(new_shop()).await?;
    product::Model::objects(&tx).create(new_product(s.id, "in the transaction")).await?;
    assert!(tx.get::<shop::Model>(s.id).await?.is_some());
    tx.rollback().await?;
    assert_eq!(base.get::<shop::Model>(s.id).await?, None);
    assert_eq!(product::Model::objects(&base).filter(product::fields::TITLE.exact("in the transaction")).count().await?, 0);
    Ok(())
}

#[tokio::test]
async fn conflicts_and_dangling_keys_are_told_apart() -> TestResult {
    let store = scratch().await;
    let twice = category::Model::objects(&store).create(category::New { slug: "drinks".into(), parent_id: None }).await;
    assert!(matches!(twice, Err(StoreError::Conflict(_))), "{twice:?}");
    store.rollback().await?;
    // Django's foreign keys are deferred: the dangling key is refused when the write commits
    let base = SeaOrmStore::new(connect().await);
    let dangling = product::Model::objects(&base).create(new_product(i64::MAX, "nowhere")).await;
    assert!(matches!(dangling, Err(StoreError::ForeignKey(_))), "{dangling:?}");
    Ok(())
}

#[tokio::test]
async fn the_models_as_django() -> TestResult {
    let store = SeaOrmStore::new(connect().await);
    let tx = store.begin().await?;
    tx.connection().execute_unprepared("SET CONSTRAINTS ALL IMMEDIATE").await?;
    let shops = shop::Model::objects(&tx)
        .filter(shop::fields::PRODUCTS.exists())
        .order_by([shop::fields::ID.asc()])
        .to_vec()
        .await?;
    assert!(!shops.is_empty());
    // reverse: a queryset; forward: the row the key points to
    let products = shops[0].products(&tx).order_by([product::fields::TITLE.asc()]).to_vec().await?;
    assert!(!products.is_empty() && products.iter().all(|p| p.shop_id == shops[0].id));
    assert_eq!(products[0].shop(&tx).await?, shops[0]);
    // many-to-many
    assert!(shops[0].categories(&tx).exists().await?);
    // get: none, more than one
    let none = product::Model::objects(&tx).get(product::fields::TITLE.exact("nope")).await;
    assert_eq!(none, Err(StoreError::DoesNotExist { model: "shop.Product".into() }));
    let many = product::Model::objects(&tx).get(product::fields::PRICE_CENTS.gt(0)).await;
    assert!(matches!(many, Err(StoreError::MultipleObjectsReturned { at_least: 2, .. })), "{many:?}");
    // the expression members, in one query
    let pks = shops.iter().map(|s| s.id).collect::<Vec<_>>();
    let counts = tx.expression_values::<shop::Model>("product_count", pks.clone()).await?;
    assert_eq!(counts.len(), pks.len());
    assert!(counts.iter().all(|(_, n)| n.as_i64().is_some_and(|n| n > 0)));
    tx.rollback().await?;
    Ok(())
}
