//! Two models written as the generator writes them, for the query tests and the compile-fail
//! cases (`include!`d there).

#![allow(dead_code)]

use django_orm_bridge::types::{Date, DateTime, Decimal, IpNetwork, Json, Time, Uuid};
use django_orm_bridge::{
    BridgeModel, DefaultOrdering, ExpressionMeta, FieldKind, FieldMeta, Geometry, OrderMeta,
    RelationKind, RelationMeta,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Shop {
    pub id: i64,
    pub name: String,
    pub location: Geometry,
    pub rating: Option<f64>,
    pub area: Option<Geometry>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Product {
    pub id: i64,
    pub shop_id: i64,
    pub title: String,
    pub price: Option<Decimal>,
    pub added: DateTime,
    pub day: Date,
    pub at: Time,
    pub code: Uuid,
    pub ip: Option<IpNetwork>,
    pub stock: i32,
    pub rank: Option<i16>,
    pub extra: Option<Json>,
}

const fn field(name: &'static str, kind: FieldKind, nullable: bool) -> FieldMeta {
    FieldMeta::new(name, name, kind, nullable)
}

impl BridgeModel for Shop {
    type Pk = i64;
    type New = serde_json::Map<String, serde_json::Value>;
    type Changes = serde_json::Map<String, serde_json::Value>;
    const LABEL: &'static str = "shop.Shop";
    const TABLE: &'static str = "shop_shop";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        field("id", FieldKind::Int { bits: 64 }, false),
        field("name", FieldKind::Text, false),
        field(
            "location",
            FieldKind::Geometry {
                geography: true,
                srid: 4326,
            },
            false,
        ),
        field("rating", FieldKind::Float, true),
        field(
            "area",
            FieldKind::Geometry {
                geography: false,
                srid: 2180,
            },
            true,
        ),
    ];
    const ORDERING: DefaultOrdering = DefaultOrdering::Keys(&[OrderMeta::new("name", false)]);
    const RELATIONS: &'static [RelationMeta] = &[RelationMeta::new(
        "products",
        RelationKind::Reverse,
        "shop.Product",
        <Product as BridgeModel>::FIELDS,
    )
    .on("id", "id", "shop_id", "shop_id")];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[ExpressionMeta::new(
        "product_count",
        FieldKind::Int { bits: 64 },
        false,
    )];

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
        field("id", FieldKind::Int { bits: 64 }, false),
        field("shop_id", FieldKind::Int { bits: 64 }, false),
        field("title", FieldKind::Text, false),
        field("price", FieldKind::Decimal { scale: 2 }, true),
        field("added", FieldKind::DateTime, false),
        field("day", FieldKind::Date, false),
        field("at", FieldKind::Time, false),
        field("code", FieldKind::Uuid, false),
        field("ip", FieldKind::Ip, true),
        field("stock", FieldKind::Int { bits: 32 }, false),
        field("rank", FieldKind::Int { bits: 16 }, true),
        field("extra", FieldKind::Json, true),
    ];
    const ORDERING: DefaultOrdering = DefaultOrdering::NotCarried("shop__name: a relation path");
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

pub mod shop_fields {
    use django_orm_bridge::{Field, Geometry, Rel};

    use super::{Product, Shop};

    pub const ID: Field<Shop, i64> = Field::new("id");
    pub const NAME: Field<Shop, String> = Field::new("name");
    pub const LOCATION: Field<Shop, Geometry> = Field::new("location");
    pub const RATING: Field<Shop, Option<f64>> = Field::new("rating");
    pub const AREA: Field<Shop, Option<Geometry>> = Field::new("area");
    pub const PRODUCTS: Rel<Shop, Product> = Rel::new("products");
}

pub mod product_fields {
    use django_orm_bridge::types::{Date, DateTime, Decimal, IpNetwork, Json, Time, Uuid};
    use django_orm_bridge::{Field, Rel};

    use super::{Product, Shop};

    pub const ID: Field<Product, i64> = Field::new("id");
    pub const SHOP_ID: Field<Product, i64> = Field::new("shop_id");
    pub const TITLE: Field<Product, String> = Field::new("title");
    pub const PRICE: Field<Product, Option<Decimal>> = Field::new("price");
    pub const ADDED: Field<Product, DateTime> = Field::new("added");
    pub const DAY: Field<Product, Date> = Field::new("day");
    pub const AT: Field<Product, Time> = Field::new("at");
    pub const CODE: Field<Product, Uuid> = Field::new("code");
    pub const IP: Field<Product, Option<IpNetwork>> = Field::new("ip");
    pub const STOCK: Field<Product, i32> = Field::new("stock");
    pub const RANK: Field<Product, Option<i16>> = Field::new("rank");
    pub const EXTRA: Field<Product, Option<Json>> = Field::new("extra");
    pub const SHOP: Rel<Product, Shop> = Rel::new("shop");
}

pub mod shop_expressions {
    use django_orm_bridge::Expression;

    use super::Shop;

    pub const PRODUCT_COUNT: Expression<Shop, i64> = Expression::new("product_count");
}
