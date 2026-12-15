//! `BridgeModel`, its metadata and the typed handles, on a model written as the generator writes
//! one. Plain: runs with `--no-default-features` as well as with `seaorm`.

use django_orm_bridge::{
    BridgeModel, Field, FieldKind, FieldMeta, Rel, RelationKind, RelationMeta, Through,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Shop {
    id: i64,
    name: String,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Product {
    id: i64,
    shop_id: i64,
    title: String,
    price: Option<rust_decimal::Decimal>,
}

impl BridgeModel for Shop {
    type Pk = i64;
    type New = serde_json::Map<String, serde_json::Value>;
    type Changes = serde_json::Map<String, serde_json::Value>;
    const LABEL: &'static str = "shop.Shop";
    const TABLE: &'static str = "shop_shop";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("name", "name", FieldKind::Text, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[
        RelationMeta::new(
            "products",
            RelationKind::Reverse,
            "shop.Product",
            <Product as BridgeModel>::FIELDS,
        )
        .on("id", "id", "shop_id", "shop_id"),
        RelationMeta::new("categories", RelationKind::ManyToMany, "shop.Category", &[])
            .on("id", "id", "slug", "slug")
            .through(Through::new(
                "shop.Shop_categories",
                "shop_shop_categories",
                ("shop_id", "shop_id"),
                ("category_id", "category_id"),
            )),
    ];

    fn pk(&self) -> i64 {
        self.id
    }
}

impl BridgeModel for Product {
    type Pk = i64;
    type New = serde_json::Map<String, serde_json::Value>;
    type Changes = serde_json::Map<String, serde_json::Value>;
    const LABEL: &'static str = "shop.Product";
    const TABLE: &'static str = "shop_product";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("shop_id", "shop_id", FieldKind::Int { bits: 64 }, false),
        FieldMeta::new("title", "title", FieldKind::Text, false),
        FieldMeta::new("price", "price", FieldKind::Decimal { scale: 2 }, true),
    ];
    const RELATIONS: &'static [RelationMeta] = &[RelationMeta::new(
        "shop",
        RelationKind::ForeignKey,
        "shop.Shop",
        <Shop as BridgeModel>::FIELDS,
    )
    .on("shop_id", "shop_id", "id", "id")];

    fn pk(&self) -> i64 {
        self.id
    }
}

mod product_fields {
    use super::*;

    pub const TITLE: Field<Product, String> = Field::new("title");
    pub const PRICE: Field<Product, Option<rust_decimal::Decimal>> = Field::new("price");
    pub const SHOP: Rel<Product, Shop> = Rel::new("shop");
}

/// The handles are values of their own: copied, compared and sent without the model being so.
fn assert_copy_send_sync<T: Copy + Send + Sync + 'static>(_: T) {}

#[test]
fn the_metadata_of_a_model() {
    assert_eq!(Product::LABEL, "shop.Product");
    assert_eq!(Product::TABLE, "shop_product");
    assert_eq!(Product::PK, "id");
    let names: Vec<&str> = Product::FIELDS.iter().map(|f| f.name).collect();
    assert_eq!(names, ["id", "shop_id", "title", "price"]);
    assert_eq!(
        Product::field_meta("price").map(|f| f.kind),
        Some(FieldKind::Decimal { scale: 2 })
    );
    assert!(Product::field_meta("gone").is_none());
    assert_eq!(
        Shop::relation_meta("categories")
            .and_then(|r| r.through)
            .map(|t| t.table),
        Some("shop_shop_categories")
    );
    assert!(Shop::relation_meta("shop").is_none());
}

#[test]
fn the_key_of_a_row() {
    let product = Product {
        id: 7,
        shop_id: 1,
        title: "Tea".into(),
        price: None,
    };
    assert_eq!(product.pk(), 7);
    // the key's field is named by PK and described in FIELDS
    assert!(Product::field_meta(Product::PK).is_some_and(|f| !f.nullable));
}

#[test]
fn field_handles_carry_their_name_and_type() {
    const T: Field<Product, String> = product_fields::TITLE;
    assert_eq!(T.name, "title");
    assert_eq!(T, Field::new("title"));
    assert_eq!(T.meta().column, "title");
    assert_eq!(
        product_fields::PRICE.meta().kind,
        FieldKind::Decimal { scale: 2 }
    );
    assert_eq!(product_fields::SHOP.name, "shop");
    assert_eq!(product_fields::SHOP.meta().target, Shop::LABEL);
    assert_eq!(product_fields::SHOP.meta().kind, RelationKind::ForeignKey);
    assert_copy_send_sync(product_fields::PRICE);
    assert_copy_send_sync(product_fields::SHOP);
    assert_eq!(
        format!("{:?}", product_fields::TITLE),
        "Field(shop.Product.title)"
    );
    assert_eq!(
        format!("{:?}", product_fields::SHOP),
        "Rel(shop.Product.shop -> shop.Shop)"
    );
}

#[test]
#[should_panic(expected = "shop.Product has no field gone")]
fn a_handle_of_a_field_the_model_does_not_describe_panics_on_meta() {
    let gone: Field<Product, i64> = Field::new("gone");
    let _ = gone.meta();
}

#[test]
fn a_field_carries_its_max_length_when_django_gives_one() {
    // a form on a front can know the limit Django validates (CharField(max_length=200))
    let title = FieldMeta::new("title", "title", FieldKind::Text, false).max_length(200);
    assert_eq!(title.max_length, Some(200));
    assert!(!title.secret);
    let hash = FieldMeta::new("password", "password", FieldKind::Text, false)
        .max_length(128)
        .secret();
    assert_eq!((hash.max_length, hash.secret), (Some(128), true));
    assert_eq!(
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false).max_length,
        None
    );
}

#[test]
fn metadata_reads_as_debug_and_compares() {
    let first = Product::FIELDS[0];
    assert_eq!(
        first,
        FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false)
    );
    assert!(format!("{first:?}").contains("Int"));
}

#[test]
fn kinds_have_stable_names() {
    use django_orm_bridge::FieldKind as K;
    let names: Vec<String> = [
        K::Int { bits: 16 },
        K::Int { bits: 64 },
        K::Float,
        K::Bool,
        K::Text,
        K::Decimal { scale: 2 },
        K::DateTime,
        K::Date,
        K::Time,
        K::Uuid,
        K::Json,
        K::Bytes,
        K::Geometry {
            geography: false,
            srid: 4326,
        },
        K::Geometry {
            geography: true,
            srid: 4326,
        },
        K::Ip,
        K::File,
        K::Other,
    ]
    .iter()
    .map(ToString::to_string)
    .collect();
    assert_eq!(
        names,
        [
            "int16",
            "int64",
            "float",
            "bool",
            "text",
            "decimal(2)",
            "datetime",
            "date",
            "time",
            "uuid",
            "json",
            "bytes",
            "geometry(4326)",
            "geography(4326)",
            "ip",
            "file",
            "other"
        ]
    );
}
