// `exact(None)` does not exist on a nullable field: Django's `price=None` is `price__isnull=True`.
#[path = "../common/mod.rs"]
mod common;

use common::product_fields as product;

fn main() {
    let _ = product::PRICE.exact(None);
}
