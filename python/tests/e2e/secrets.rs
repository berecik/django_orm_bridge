//! Secret fields (`auth.User.password`, secret by default): never serialised, never printed by
//! `Debug`, marked in the metadata; the stores still hold them, filter by them and keep them when
//! a row read from JSON (without the secret) is saved. Plain on a `MemoryStore`; with the feature
//! `seaorm`, the same on `SeaOrmStore` in a transaction rolled back.

use django_models::auth::user;
use django_orm_bridge::{BridgeModel, MemoryStore, Store};
use serde_json::{Value, json};

const HASH: &str = "pbkdf2_sha256$870000$S3CR3TSALT$S3CR3THASH";
const OTHER: &str = "argon2$argon2id$v=19$OTHERSECRET";

fn user_json(username: &str, password: Option<&str>) -> Value {
    let mut row = json!({
        "id": 1, "last_login": null, "is_superuser": false, "username": username, "first_name": "Ada",
        "last_name": "Lovelace", "email": "ada@example.com", "is_staff": false, "is_active": true,
        "date_joined": "2026-01-02T03:04:05+00:00",
    });
    if let Some(password) = password {
        row["password"] = json!(password);
    }
    row
}

fn new_user(username: &str, password: &str) -> user::New {
    let mut row = user_json(username, Some(password));
    row.as_object_mut().unwrap().remove("id");
    serde_json::from_value(row).expect("a New")
}

fn nowhere(text: &str) {
    assert!(!text.contains("S3CR3T") && !text.contains("OTHERSECRET"), "a secret in {text}");
}

#[test]
fn a_secret_is_never_serialised_nor_printed() {
    let model: user::Model = serde_json::from_value(user_json("ada", Some(HASH))).unwrap();
    assert_eq!(model.password, HASH);   // read when given
    nowhere(&serde_json::to_string(&model).unwrap());
    nowhere(&serde_json::to_string_pretty(&model).unwrap());
    let debug = format!("{model:?}");
    nowhere(&debug);
    assert!(debug.contains("password: <secret>") && debug.contains("username: \"ada\""), "{debug}");
    nowhere(&format!("{model:#?}"));
    assert!(serde_json::to_value(&model).unwrap().get("password").is_none());

    let new = new_user("ada", HASH);
    nowhere(&serde_json::to_string(&new).unwrap());
    nowhere(&format!("{new:?} {new:#?}"));
    let changes = user::Changes { password: Some(OTHER.to_owned()), ..Default::default() };
    nowhere(&serde_json::to_string(&changes).unwrap());
    let debug = format!("{changes:?} {changes:#?}");
    nowhere(&debug);
    assert!(debug.contains("password: Some(<secret>)"), "{debug}");
}

#[test]
fn a_json_form_without_the_secret_reads_as_empty() {
    let model: user::Model = serde_json::from_value(user_json("ada", None)).unwrap();
    assert_eq!(model.password, "");
    let back = serde_json::to_value(&model).unwrap();
    assert_eq!(back, user_json("ada", None));   // the JSON form round-trips without it
}

#[test]
fn the_metadata_and_the_handle_say_secret() {
    let meta = user::Model::field_meta("password").unwrap();
    assert!(meta.secret);
    assert!(!user::Model::field_meta("username").unwrap().secret);
    assert!(user::fields::PASSWORD.is_secret());
    assert!(!user::fields::USERNAME.is_secret());
}

#[tokio::test]
async fn memory_store_holds_filters_and_keeps_a_secret() {
    let store = MemoryStore::new(django_models::registry());
    store.mark_all_complete().unwrap();
    let made = user::Model::objects(&store).create(new_user("ada", HASH)).await.unwrap();
    assert_eq!(made.password, HASH);
    // a token is looked up by its hash
    let found = user::Model::objects(&store).get(user::fields::PASSWORD.exact(HASH)).await.unwrap();
    assert_eq!(found.id, made.id);
    let hashes = user::Model::objects(&store).values_list(user::fields::PASSWORD).await.unwrap();
    assert_eq!(hashes, [HASH]);
    // what leaves the store as JSON has no secret
    for row in store.rows_json("auth.User").unwrap() {
        nowhere(&row.to_string());
    }
    // a row from JSON (no secret) saved: the stored secret stays
    let mut from_json: user::Model = serde_json::from_value(serde_json::to_value(&found).unwrap()).unwrap();
    assert_eq!(from_json.password, "");
    from_json.first_name = "Augusta".into();
    from_json.save(&store).await.unwrap();
    let stored = store.get::<user::Model>(made.id).await.unwrap().unwrap();
    assert_eq!((stored.first_name.as_str(), stored.password.as_str()), ("Augusta", HASH));
    // an explicit write changes it
    let changes = user::Changes { password: Some(OTHER.to_owned()), ..Default::default() };
    store.update::<user::Model>(made.id, changes.clone()).await.unwrap();
    assert!(user::Model::objects(&store).filter(user::fields::PASSWORD.exact(OTHER)).exists().await.unwrap());
    let changes = user::Changes { password: Some(HASH.to_owned()), ..Default::default() };
    assert_eq!(user::Model::objects(&store).filter(user::fields::ID.exact(made.id)).update(changes).await.unwrap(), 1);
    assert_eq!(store.get::<user::Model>(made.id).await.unwrap().unwrap().password, HASH);
    // rows loaded from a parity file (no secret) read as empty
    let loaded = MemoryStore::new(django_models::registry());
    loaded.load_json("auth.User", [user_json("bob", None)]).unwrap();
    loaded.mark_all_complete().unwrap();
    assert_eq!(user::Model::objects(&loaded).get(user::fields::USERNAME.exact("bob")).await.unwrap().password, "");
}

#[cfg(feature = "seaorm")]
#[tokio::test]
async fn seaorm_store_holds_filters_and_keeps_a_secret() {
    use django_orm_bridge::SeaOrmStore;

    let db = sea_orm::Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL")).await.unwrap();
    let store = SeaOrmStore::new(db).begin().await.unwrap();
    let made = user::Model::objects(&store).create(new_user("secret-ada", HASH)).await.unwrap();
    let found = user::Model::objects(&store).get(user::fields::PASSWORD.exact(HASH)).await.unwrap();
    assert_eq!((found.id, found.password.as_str()), (made.id, HASH));
    let mut from_json: user::Model = serde_json::from_value(serde_json::to_value(&found).unwrap()).unwrap();
    from_json.first_name = "Augusta".into();
    from_json.save(&store).await.unwrap();
    let stored = store.get::<user::Model>(made.id).await.unwrap().unwrap();
    assert_eq!((stored.first_name.as_str(), stored.password.as_str()), ("Augusta", HASH));
    let changes = user::Changes { password: Some(OTHER.to_owned()), ..Default::default() };
    store.update::<user::Model>(made.id, changes).await.unwrap();
    assert_eq!(store.get::<user::Model>(made.id).await.unwrap().unwrap().password, OTHER);
    // save of a new row writes the secret it holds
    let mut fresh: user::Model = serde_json::from_value(user_json("secret-bob", Some(HASH))).unwrap();
    fresh.id = made.id + 1000;
    fresh.save(&store).await.unwrap();
    assert_eq!(store.get::<user::Model>(fresh.id).await.unwrap().unwrap().password, HASH);
    store.rollback().await.unwrap();
}
