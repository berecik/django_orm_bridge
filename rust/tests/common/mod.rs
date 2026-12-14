//! Two models written as the generator writes them, for the query tests and the compile-fail
//! cases (`include!`d there).

#![allow(dead_code)]

use django_orm_bridge::types::{Date, DateTime, Decimal, IpNetwork, Time, Uuid};
use django_orm_bridge::{
    BridgeModel, ExpressionMeta, FieldKind, FieldMeta, Geometry, RelationKind, RelationMeta,
};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Shop {
    pub id: i64,
    pub name: String,
    pub location: Geometry,
    pub rating: Option<f64>,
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
}

const fn field(name: &'static str, kind: FieldKind, nullable: bool) -> FieldMeta {
    FieldMeta {
        name,
        column: name,
        kind,
        nullable,
    }
}

impl BridgeModel for Shop {
    type Pk = i64;
    const LABEL: &'static str = "shop.Shop";
    const TABLE: &'static str = "shop_shop";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        field("id", FieldKind::Int, false),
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
    ];
    const RELATIONS: &'static [RelationMeta] = &[RelationMeta {
        name: "products",
        kind: RelationKind::Reverse,
        target: "shop.Product",
        field: "id",
        column: "id",
        target_field: "shop_id",
        target_column: "shop_id",
        target_fields: <Product as BridgeModel>::FIELDS,
        through: None,
    }];
    const EXPRESSIONS: &'static [ExpressionMeta] = &[ExpressionMeta {
        name: "product_count",
        kind: FieldKind::Int,
        nullable: false,
    }];

    fn pk(&self) -> i64 {
        self.id
    }
}

impl BridgeModel for Product {
    type Pk = i64;
    const LABEL: &'static str = "shop.Product";
    const TABLE: &'static str = "shop_product";
    const PK: &'static str = "id";
    const FIELDS: &'static [FieldMeta] = &[
        field("id", FieldKind::Int, false),
        field("shop_id", FieldKind::Int, false),
        field("title", FieldKind::Text, false),
        field("price", FieldKind::Decimal { scale: 2 }, true),
        field("added", FieldKind::DateTime, false),
        field("day", FieldKind::Date, false),
        field("at", FieldKind::Time, false),
        field("code", FieldKind::Uuid, false),
        field("ip", FieldKind::Ip, true),
        field("stock", FieldKind::Int, false),
    ];
    const RELATIONS: &'static [RelationMeta] = &[RelationMeta {
        name: "shop",
        kind: RelationKind::ForeignKey,
        target: "shop.Shop",
        field: "shop_id",
        column: "shop_id",
        target_field: "id",
        target_column: "id",
        target_fields: <Shop as BridgeModel>::FIELDS,
        through: None,
    }];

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
    pub const PRODUCTS: Rel<Shop, Product> = Rel::new("products");
}

pub mod product_fields {
    use django_orm_bridge::types::{Date, DateTime, Decimal, IpNetwork, Time, Uuid};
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
    pub const SHOP: Rel<Product, Shop> = Rel::new("shop");
}
