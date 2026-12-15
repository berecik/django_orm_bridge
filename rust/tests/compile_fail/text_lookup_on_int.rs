// Text lookups need a text field.
#[path = "../common/mod.rs"]
mod common;

use common::product_fields as product;

fn main() {
    let _ = product::STOCK.icontains(3);
}
