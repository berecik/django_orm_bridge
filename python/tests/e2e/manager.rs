//! The Django-like API of the generated models on a store: `objects`, the relation accessors of
//! the interface, `New` and `Changes`, `save`, `delete` and `refresh_from_db`. Plain, on a
//! `MemoryStore` filled with the rows Django wrote (`BRIDGE_ROWS_FILE`).

use django_models::shapes::person::{self, PersonLike};
use django_models::shop::product::{self, ProductLike};
use django_models::shop::shop::{self, ShopLike};
use django_models::shop::category::{self, CategoryLike};
use django_orm_bridge::{MemoryStore, Store, StoreError};
use serde_json::Value;

fn store() -> Option<MemoryStore> {
    let path = std::env::var("BRIDGE_ROWS_FILE").ok()?;
    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(path).expect("the rows")).expect("JSON");
    let store = MemoryStore::new(django_models::registry());
    store.load_parity_rows(&rows).expect("the rows load");
    store.mark_all_complete().expect("every row is loaded");
    Some(store)
}

#[tokio::test]
async fn relations_through_the_interface() {
    let Some(store) = store() else {
        println!("manager: skipped (BRIDGE_ROWS_FILE is not set)");
        return;
    };
    // the first shop of tests/e2e/rows.py, the only one with an address (the rows' keys are given in a
    // scrambled order, so it is not the one of the lowest key)
    let shops = shop::Model::objects(&store).filter(shop::fields::LAST_IP.isnull(false)).to_vec().await.unwrap();
    let first = &shops[0];
    // reverse: a queryset of the products pointing here
    let products = first.products(&store).to_vec().await.unwrap();
    assert!(!products.is_empty() && products.iter().all(|p| p.shop_id == first.id));
    // forward: the row a key points to
    assert_eq!(products[0].shop(&store).await.unwrap(), *first);
    // a nullable forward relation that is NULL
    assert_eq!(first.owner(&store).await.unwrap(), None);
    // many-to-many, both ways
    let slugs: Vec<String> = first.categories(&store).order_by([category::fields::SLUG.asc()]).values_list(category::fields::SLUG).await.unwrap();
    assert_eq!(slugs, ["drinks", "food"]);
    let food = category::Model::objects(&store).get(category::fields::SLUG.exact("food")).await.unwrap();
    assert_eq!(food.shops(&store).count().await.unwrap(), 2);
    // a forward relation to a char key, and the reverse of a relation to the same model
    assert_eq!(food.parent(&store).await.unwrap().map(|c| c.slug), Some("drinks".to_owned()));
    // a symmetrical many-to-many to itself (no rows): an empty queryset, not an error
    let nobody = person::Model { id: 4, name: "x".into() };
    assert_eq!(nobody.friends(&store).count().await.unwrap(), 0);
}

#[tokio::test]
async fn new_changes_save_delete_refresh() {
    let Some(store) = store() else { return };
    let shop_id = shop::Model::objects(&store).first().await.unwrap().unwrap().id;
    let new = product::New { id: None, shop_id, title: "made in Rust".into(), price_cents: Some(5), note: None };
    // the fields not given are left out of the JSON form
    assert!(serde_json::to_value(&new).unwrap().get("note").is_none());
    let mut made = product::Model::objects(&store).create(new).await.unwrap();
    assert_eq!((made.title.as_str(), made.price_cents, made.note.as_deref()), ("made in Rust", 5, None));
    // Changes: None leaves a field, Some(None) sets a nullable one NULL
    let note = product::Changes { note: Some(Some("noted".into())), ..Default::default() };
    assert_eq!(serde_json::to_value(&note).unwrap(), serde_json::json!({"note": "noted"}));
    let only_this = product::fields::ID.exact(made.id);
    assert_eq!(product::Model::objects(&store).filter(only_this.clone()).update(note).await.unwrap(), 1);
    made.refresh_from_db(&store).await.unwrap();
    assert_eq!(made.note.as_deref(), Some("noted"));
    let clear = product::Changes { note: Some(None), ..Default::default() };
    assert_eq!(serde_json::to_value(&clear).unwrap(), serde_json::json!({"note": null}));
    let back: product::Changes = serde_json::from_value(serde_json::json!({"note": null})).unwrap();
    assert_eq!(back, clear);
    store.update::<product::Model>(made.id, clear).await.unwrap();
    made.refresh_from_db(&store).await.unwrap();
    assert_eq!(made.note, None);
    // save writes the whole row
    made.title = "saved".into();
    made.save(&store).await.unwrap();
    assert_eq!(product::Model::objects(&store).get(only_this.clone()).await.unwrap().title, "saved");
    // delete, then the row is gone
    let id = made.id;
    assert_eq!(made.clone().delete(&store).await.unwrap().total, 1);
    assert_eq!(
        made.refresh_from_db(&store).await.unwrap_err(),
        StoreError::DoesNotExist { model: "shop.Product".into() }
    );
    assert_eq!(store.get::<product::Model>(id).await.unwrap(), None);
}
