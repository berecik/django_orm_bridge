// A builder takes only the field's own value type: `stock` is an i32 field, and nothing
// converts into it, not a bool, not a String.
#[path = "../common/mod.rs"]
mod common;

use common::product_fields as product;

fn main() {
    let _ = product::STOCK.exact(true);
    let _ = product::STOCK.exact("3".to_string());
}
