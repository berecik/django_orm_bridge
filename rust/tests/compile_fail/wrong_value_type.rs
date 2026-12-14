// A builder takes only the field's own value type: `stock` is an i32 field.
#[path = "../common/mod.rs"]
mod common;

use common::product_fields as product;

fn main() {
    let _ = product::STOCK.exact("3".to_string());
}
