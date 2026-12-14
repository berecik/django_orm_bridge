// A condition across a relation cannot cross another one.
#[path = "../common/mod.rs"]
mod common;

use common::{product_fields as product, shop_fields as shop};

fn main() {
    let _ = shop::PRODUCTS.via(product::SHOP.via(shop::NAME.exact("x")));
}
