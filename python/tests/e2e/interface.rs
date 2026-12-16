//! The interface of a model, its metadata and its field handles, in the plain build: no database,
//! no SeaORM.
//!
//! "The same member, a different `self`": the shared members of `shop.Product` and `shop.Shop` run
//! on types that are not `Model` (a row held as JSON, a struct storing its fields otherwise) by
//! implementing the models' interfaces, and give the values they give on `Model` for the same row.
//!
//! Copied into a generated crate's `tests/` by `tests/test_e2e.py`, which passes the rows Django
//! wrote (`manage.py orm_bridge parity --rows`) as `BRIDGE_ROWS_FILE`, and writes into the custom
//! file of `shop.Product` the override `fn tier(&self) -> String { "mine".into() }` and into that
//! of `shop.Shop` the native `fn score(&self) -> f64 { 1.0 }`.

use django_models::shapes::{child, defaults, profile, token};
use django_models::shop::category;
use django_models::shop::product::{self, ProductLike, ProductShared};
use django_models::shop::shop::{self, ShopLike, ShopShared};
use django_orm_bridge::types::{DateTime, Decimal, IpNetwork, Json, Uuid};
use django_orm_bridge::{BridgeModel, Field, FieldKind, Geometry, MemoryStore, Rel, RelationKind};
use serde_json::Value;

#[test]
fn the_metadata_of_a_model() {
    assert_eq!(product::Model::LABEL, "shop.Product");
    assert_eq!(product::Model::TABLE, "shop_product");
    assert_eq!(product::Model::PK, "id");
    let names: Vec<&str> = product::Model::FIELDS.iter().map(|f| f.name).collect();
    assert_eq!(names, ["id", "shop_id", "title", "price_cents", "note"]);
    assert_eq!(product::fields::NOTE.meta().kind, FieldKind::Text);
    assert!(product::fields::NOTE.meta().nullable);
    // Django's max_length, for a front's forms: CharField(max_length=64); a TextField has none
    assert_eq!(product::fields::TITLE.meta().max_length, Some(64));
    assert_eq!(product::fields::NOTE.meta().max_length, None);
    assert_eq!(shop::fields::LOGO_URL.meta().column, "logoUrl");
    assert_eq!(defaults::fields::PRICE.meta().kind, FieldKind::Decimal { scale: 2 });
    let categories = shop::fields::CATEGORIES.meta();
    assert_eq!((categories.kind, categories.target), (RelationKind::ManyToMany, category::Model::LABEL));
    assert_eq!(categories.through.map(|t| (t.table, t.target_field)), Some(("shop_shop_categories", "category_id")));
    assert_eq!(product::fields::SHOP.meta().kind, RelationKind::ForeignKey);
    assert_eq!(shop::fields::PRODUCTS.meta().target_field, "shop_id");
    assert_eq!(token::fields::PROFILE.meta().kind, RelationKind::ReverseOneToOne);
}

#[test]
fn field_handles_have_the_types_of_the_struct_fields() {
    let _: Field<defaults::Model, Decimal> = defaults::fields::PRICE;
    let _: Field<defaults::Model, Uuid> = defaults::fields::REF;
    let _: Field<shop::Model, Option<String>> = shop::fields::TYPE; // the keyword field `r#type`
    let _: Field<shop::Model, Geometry> = shop::fields::LOCATION;
    let _: Field<shop::Model, Json> = shop::fields::META;
    let _: Field<token::Model, String> = token::fields::MATCH;
    let _: Rel<product::Model, shop::Model> = product::fields::SHOP;
    let _: Rel<shop::Model, product::Model> = shop::fields::PRODUCTS;
    let _: Rel<shop::Model, category::Model> = shop::fields::CATEGORIES;
    let _: Rel<category::Model, shop::Model> = category::fields::SHOPS;
    let _: Rel<category::Model, category::Model> = category::fields::CHILDREN;
    assert_eq!(shop::fields::TYPE.name, "type");
}

#[test]
fn keys_that_are_not_an_integer_id() {
    fn key<M: BridgeModel>(row: Value) -> M::Pk {
        serde_json::from_value::<M>(row).expect("a row").pk()
    }
    let slug: String = key::<category::Model>(serde_json::json!({"slug": "tea", "parent_id": null}));
    assert_eq!(slug, "tea");
    let id = Uuid::from_u128(7);
    let token: Uuid = key::<token::Model>(serde_json::json!(
        {"id": id, "code": "c", "order": 0, "match": "a", "owner_id": null}));
    assert_eq!(token, id);
    let one_to_one: Uuid = key::<profile::Model>(serde_json::json!({"token_id": id, "bio": ""}));
    assert_eq!((one_to_one, profile::Model::PK), (id, "token_id"));
    let parent_link: i64 = key::<child::Model>(serde_json::json!({"base_ptr_id": 3, "extra": "x"}));
    assert_eq!((parent_link, child::Model::PK), (3, "base_ptr_id"));
}

/// A `shop.Product` that is not `Model`: the row as Django's JSON, read field by field.
struct ProductRow(Value);

impl ProductLike for ProductRow {
    fn id(&self) -> i64 {
        self.0["id"].as_i64().expect("id")
    }

    fn shop_id(&self) -> i64 {
        self.0["shop_id"].as_i64().expect("shop_id")
    }

    fn title(&self) -> &str {
        self.0["title"].as_str().expect("title")
    }

    fn price_cents(&self) -> i32 {
        i32::try_from(self.0["price_cents"].as_i64().expect("price_cents")).expect("an i32")
    }

    fn note(&self) -> Option<&str> {
        self.0["note"].as_str()
    }
}

impl ProductShared for ProductRow {}

/// A `shop.Shop` that is not `Model`: its own storage, the text fields in a map, the rest parsed.
struct ShopView {
    text: std::collections::HashMap<&'static str, Option<String>>,
    id: i64,
    location: Geometry,
    opened: DateTime,
    changed: DateTime,
    meta: Json,
    last_ip: Option<IpNetwork>,
    owner_id: Option<i32>,
}

impl ShopView {
    fn from_row(row: &Value) -> ShopView {
        let text = ["name", "type", "logo", "logo_url"].into_iter().map(|k| (k, row[k].as_str().map(str::to_owned)));
        let datetime = |k: &str| DateTime::parse_from_rfc3339(row[k].as_str().expect("a datetime")).expect(k);
        ShopView {
            text: text.collect(),
            id: row["id"].as_i64().expect("id"),
            location: serde_json::from_value(row["location"].clone()).expect("location"),
            opened: datetime("opened"),
            changed: datetime("changed"),
            meta: row["meta"].clone(),
            last_ip: row["last_ip"].as_str().map(|ip| ip.parse::<std::net::IpAddr>().expect("an address").into()),
            owner_id: row["owner_id"].as_i64().map(|id| i32::try_from(id).expect("an i32")),
        }
    }

    fn text(&self, name: &str) -> Option<&str> {
        self.text[name].as_deref()
    }
}

impl ShopLike for ShopView {
    fn id(&self) -> i64 {
        self.id
    }

    fn name(&self) -> &str {
        self.text("name").expect("name")
    }

    fn r#type(&self) -> Option<&str> {
        self.text("type")
    }

    fn location(&self) -> &Geometry {
        &self.location
    }

    fn opened(&self) -> DateTime {
        self.opened
    }

    fn changed(&self) -> DateTime {
        self.changed
    }

    fn meta(&self) -> &Json {
        &self.meta
    }

    fn last_ip(&self) -> Option<IpNetwork> {
        self.last_ip
    }

    fn logo(&self) -> Option<&str> {
        self.text("logo")
    }

    fn logo_url(&self) -> Option<&str> {
        self.text("logo_url")
    }

    fn owner_id(&self) -> Option<i32> {
        self.owner_id
    }
}

impl ShopShared for ShopView {
    // a native member, written for this implementation as the custom file writes it for `Model`
    fn score(&self) -> f64 {
        2.0
    }
}

/// The generated members of `shop.Product`, on any implementation: the same code, any `self`.
fn product_members<P: ProductShared>(p: &P) -> (String, String) {
    (p.label(), product::Generated(p).tier())
}

#[test]
fn the_same_members_on_a_different_self() {
    let Ok(path) = std::env::var("BRIDGE_ROWS_FILE") else {
        println!("interface: skipped (BRIDGE_ROWS_FILE is not set)");
        return;
    };
    let entries: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).expect("the rows file")).expect("JSON");
    let (mut products, mut shops) = (0, 0);
    for entry in &entries {
        let row = &entry["row"];
        match entry["model"].as_str() {
            Some("shop.Product") => {
                let model: product::Model = serde_json::from_value(row.clone()).expect("a product");
                let other = ProductRow(row.clone());
                assert_eq!(product_members(&other), product_members(&model), "{row}");
                assert_eq!(other.label(), model.label());
                // each implementation has its own impl: the custom file overrides `tier` for
                // `Model` only, and the generated body stays reachable for both
                assert_eq!(model.tier(), "mine");
                assert_eq!(other.tier(), product::Generated(&model).tier());
                assert_eq!(other.tier(), product::Generated(&other).tier());
                products += 1;
            }
            Some("shop.Shop") => {
                let model: shop::Model = serde_json::from_value(row.clone()).expect("a shop");
                let other = ShopView::from_row(row);
                assert_eq!((other.lon(), other.lat()), (model.lon(), model.lat()), "{row}");
                assert_eq!(other.picture(), model.picture(), "{row}");
                assert_eq!((other.r#type(), other.last_ip()), (model.r#type(), model.last_ip()), "{row}");
                // the native member is each implementation's own; `Generated` asks the one it wraps
                assert_eq!((model.score(), other.score()), (1.0, 2.0));
                assert_eq!(shop::Generated(&other).score(), 2.0);
                assert_eq!(shop::Generated(&other).picture(), model.picture());
                shops += 1;
            }
            _ => {}
        }
    }
    assert!(products > 0 && shops > 0, "no shop.Product or shop.Shop rows to compare");
    println!("interface: compared {products} products and {shops} shops");
}

/// Members that use the database run on a different `self` too, on any store: the `ShopView`
/// doubles and `Model` give the same answers from a `MemoryStore` holding the rows Django wrote
/// (the direction of a remote handle: another `self`, the same interface, another store).
#[tokio::test]
async fn members_that_use_the_database_on_a_different_self() {
    let Ok(path) = std::env::var("BRIDGE_ROWS_FILE") else {
        println!("interface: skipped (BRIDGE_ROWS_FILE is not set)");
        return;
    };
    let entries: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).expect("the rows file")).expect("JSON");
    let store = MemoryStore::new(django_models::registry());
    store.load_parity_rows(&entries).expect("the rows");
    store.mark_all_complete().expect("every row");
    let keys = |rows: Vec<product::Model>| rows.iter().map(BridgeModel::pk).collect::<Vec<i64>>();
    let mut shops = 0;
    for entry in entries.iter().filter(|e| e["model"] == "shop.Shop") {
        let model: shop::Model = serde_json::from_value(entry["row"].clone()).expect("a shop");
        let other = ShopView::from_row(&entry["row"]);
        let total = model.product_total(&store).await.expect("a count");
        assert_eq!(other.product_total(&store).await.expect("a count"), total);
        assert_eq!(other.busy(&store).await.expect("a bool"), total > 2);
        assert_eq!(keys(other.cheap_products(&store).to_vec().await.expect("rows")),
                   keys(model.cheap_products(&store).to_vec().await.expect("rows")));
        assert_eq!(other.first_title(&store).await.expect("a title"), model.first_title(&store).await.expect("a title"));
        shops += 1;
    }
    assert!(shops > 0, "no shop.Shop rows");
    println!("interface: database members compared on {shops} shops");
}

/// A query's values are the text of the model's own JSON: on every row Django wrote, the value
/// a builder writes for a field equals the field's value in the row.
#[test]
fn query_values_are_the_models_json() {
    use django_models::shapes::reading;
    use django_orm_bridge::Cond;

    fn value<M>(q: django_orm_bridge::Q<M>) -> Value {
        match q.into_cond() {
            Cond::Lookup { value, .. } => value,
            other => panic!("{other:?}"),
        }
    }
    let Ok(path) = std::env::var("BRIDGE_ROWS_FILE") else {
        println!("query values: skipped (BRIDGE_ROWS_FILE is not set)");
        return;
    };
    let entries: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).expect("the rows file")).expect("JSON");
    let mut compared = 0;
    for entry in &entries {
        let row = &entry["row"];
        match entry["model"].as_str() {
            Some("shop.Shop") => {
                let m: shop::Model = serde_json::from_value(row.clone()).expect("a shop");
                assert_eq!(value(shop::fields::OPENED.exact(m.opened)), row["opened"]);
                assert_eq!(value(shop::fields::NAME.exact(m.name.clone())), row["name"]);
                assert_eq!(value(shop::fields::META.exact(m.meta.clone())), row["meta"]);
                if let Some(ip) = m.last_ip {
                    assert_eq!(value(shop::fields::LAST_IP.exact(ip)), row["last_ip"]);
                }
                compared += 1;
            }
            Some("shapes.Defaults") => {
                let m: defaults::Model = serde_json::from_value(row.clone()).expect("a defaults row");
                assert_eq!(value(defaults::fields::PRICE.exact(m.price)), row["price"]);
                assert_eq!(value(defaults::fields::DAY.exact(m.day)), row["day"]);
                assert_eq!(value(defaults::fields::MOMENT.exact(m.moment)), row["moment"]);
                assert_eq!(value(defaults::fields::REF.exact(m.r#ref)), row["ref"]);
                compared += 1;
            }
            Some("shapes.Reading") => {
                let m: reading::Model = serde_json::from_value(row.clone()).expect("a reading");
                assert_eq!(value(reading::fields::VALUE.exact(m.value)), row["value"]);
                compared += 1;
            }
            _ => {}
        }
    }
    assert!(compared > 0);
    println!("query values: compared {compared} rows");
}

/// Queries on the generated handles: across each kind of relation, by distance, by an
/// `@expression` member; their JSON reads back as the same query, checked against the model.
#[test]
fn queries_on_the_generated_models() {
    use django_orm_bridge::{Query, RawQuery};

    let point = Geometry::point(19.9354, 50.054, 4326);
    let q = Query::<shop::Model>::all()
        .filter(shop::fields::PRODUCTS.via(product::fields::TITLE.icontains("tea") & product::fields::PRICE_CENTS.lt(500)))
        .and_then(|q| q.filter(shop::fields::CATEGORIES.via(category::fields::SLUG.startswith("t"))))
        .and_then(|q| q.exclude(shop::fields::OWNER.via(django_models::auth::user::fields::IS_ACTIVE.exact(false))))
        .and_then(|q| q.filter(shop::fields::LOCATION.dwithin(point.clone(), 5000.0) & shop::fields::TYPE.isnull(false)))
        .and_then(|q| q.order_by([shop::fields::LOCATION.distance_to(point).asc(), shop::fields::NAME.desc()]))
        .expect("a query")
        .slice(0, Some(20));
    let text = serde_json::to_string(&q).expect("JSON");
    let back: Query<shop::Model> = serde_json::from_str(&text).expect("the query reads back");
    assert_eq!(back, q);
    // an @expression member, by name
    let raw: RawQuery = serde_json::from_value(serde_json::json!({
        "filter": {"member": {"name": "product_count", "op": "gt", "value": 0}},
        "order": [{"member": {"name": "cheap_count", "desc": true}}],
        "default_ordering": true, "reversed": false, "offset": 0, "limit": null, "distinct": false, "empty": false,
    }))
    .expect("a raw query");
    assert!(raw.clone().validate::<shop::Model>().is_ok());
    assert_eq!(raw.validate::<product::Model>().unwrap_err().to_string(), "shop.Product has no expression member product_count");
}
