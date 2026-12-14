// A condition goes only to a query of its own model.
#[path = "../common/mod.rs"]
mod common;

use common::{Shop, product_fields as product};
use django_orm_bridge::Query;

fn main() {
    let _ = Query::<Shop>::all().filter(product::TITLE.exact("x"));
}
