//! Secret fields (`auth.User.password`, secret by default): never serialised, never printed by
//! `Debug`, marked in the metadata. In Rust a secret is `Option<T>`: `None` is a secret not read
//! (a JSON form leaves it out), never a value. The stores hold secrets, filter by them, write
//! one a caller sets (through `save` or `Changes`) and keep the stored one when a row comes with
//! `None`: one proof, run on `MemoryStore` (plain) and on `SeaOrmStore` (feature `seaorm`, in a
//! transaction rolled back).

use django_models::auth::user;
use django_orm_bridge::{BridgeModel, MemoryStore, Store, StoreError};
use serde_json::{Value, json};

const HASH: &str = "pbkdf2_sha256$870000$S3CR3TSALT$S3CR3THASH";
const OTHER: &str = "argon2$argon2id$v=19$OTHERSECRET";
const THIRD: &str = "argon2$argon2id$v=19$THIRDSECRET";

fn user_json(id: i32, username: &str, password: Option<&str>) -> Value {
    let mut row = json!({
        "id": id, "last_login": null, "is_superuser": false, "username": username, "first_name": "Ada",
        "last_name": "Lovelace", "email": "ada@example.com", "is_staff": false, "is_active": true,
        "date_joined": "2026-01-02T03:04:05+00:00",
    });
    if let Some(password) = password {
        row["password"] = json!(password);
    }
    row
}

fn new_user(username: &str, password: &str) -> user::New {
    let mut row = user_json(0, username, Some(password));
    row.as_object_mut().unwrap().remove("id");
    serde_json::from_value(row).expect("a New")
}

fn nowhere(text: &str) {
    assert!(!text.contains("S3CR3T") && !text.contains("OTHERSECRET"), "a secret in {text}");
}

#[test]
fn a_secret_is_never_serialised_nor_printed() {
    let model: user::Model = serde_json::from_value(user_json(1, "ada", Some(HASH))).unwrap();
    assert_eq!(model.password.as_deref(), Some(HASH));   // read when given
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
fn a_json_form_without_the_secret_reads_as_not_read() {
    let model: user::Model = serde_json::from_value(user_json(1, "ada", None)).unwrap();
    assert_eq!(model.password, None);
    assert_eq!(serde_json::to_value(&model).unwrap(), user_json(1, "ada", None));
}

#[test]
fn a_query_on_the_secret_shows_it_nowhere() {
    // the token looked up by its hash: Debug of the condition and the query, at every level
    let q = user::fields::PASSWORD.exact(HASH);
    let query = django_orm_bridge::Query::<user::Model>::all().filter(q.clone()).unwrap();
    let debug = format!("{q:?} {q:#?} {query:?} {query:#?}");
    nowhere(&debug);
    assert!(debug.contains("<secret>"), "{debug}");
    // no JSON form, no canonical form (no cache key); a query read from JSON cannot name it
    for error in [serde_json::to_string(&query).unwrap_err().to_string(), query.clone().canonical().unwrap_err().to_string()] {
        nowhere(&error);
        assert!(error.contains("password") && error.contains("secret"), "{error}");
    }
    let wire = serde_json::json!({"filter": {"lookup": {"field": "password", "op": "exact", "value": HASH}}});
    let error = serde_json::from_value::<django_orm_bridge::Query<user::Model>>(wire).unwrap_err().to_string();
    nowhere(&error);
    query.check().unwrap();   // what a store runs in this process
}

#[test]
fn a_new_row_without_its_secret_does_not_read() {
    // never an invented empty value: a New whose JSON form left the secret out is refused
    let mut row = user_json(0, "ada", None);
    row.as_object_mut().unwrap().remove("id");
    let error = serde_json::from_value::<user::New>(row).unwrap_err().to_string();
    assert!(error.contains("missing field `password`"), "{error}");
    // nor does a New written out (its secret withheld) and read back
    let written = serde_json::to_string(&new_user("ada", HASH)).unwrap();
    assert!(serde_json::from_str::<user::New>(&written).is_err());
}

#[test]
fn the_metadata_and_the_handle_say_secret() {
    let meta = user::Model::field_meta("password").unwrap();
    assert!(meta.secret && !meta.nullable);   // the column is NOT NULL; Rust's None is "not read"
    assert!(!user::Model::field_meta("username").unwrap().secret);
    assert!(user::fields::PASSWORD.is_secret());
    assert!(!user::fields::USERNAME.is_secret());
}

async fn by_hash<S: Store>(store: &S, hash: &str) -> Option<i32> {
    user::Model::objects(store).filter(user::fields::PASSWORD.exact(hash)).first().await.unwrap().map(|u| u.id)
}

/// The same on every store: what a secret write does.
async fn secrets_on<S: Store>(store: &S, name: &str) {
    let made = user::Model::objects(store).create(new_user(name, HASH)).await.unwrap();
    assert_eq!(made.password.as_deref(), Some(HASH));
    // a token is looked up by its hash
    assert_eq!(by_hash(store, HASH).await, Some(made.id));
    let hashes = user::Model::objects(store).filter(user::fields::ID.exact(made.id))
        .values_list(user::fields::PASSWORD).await.unwrap();
    assert_eq!(hashes, [Some(HASH.to_owned())]);

    // a row from JSON (the secret not read) saved: the stored secret stays
    let mut from_json: user::Model = serde_json::from_value(serde_json::to_value(&made).unwrap()).unwrap();
    assert_eq!(from_json.password, None);
    from_json.first_name = "Augusta".into();
    let saved = from_json.save(store).await.unwrap();
    assert_eq!(saved.password.as_deref(), Some(HASH));
    let stored = store.get::<user::Model>(made.id).await.unwrap().unwrap();
    assert_eq!((stored.first_name.as_str(), stored.password.as_deref()), ("Augusta", Some(HASH)));

    // a secret the caller sets is written: through save...
    let mut changed = stored.clone();
    changed.password = Some(OTHER.to_owned());
    changed.save(store).await.unwrap();
    assert_eq!(by_hash(store, OTHER).await, Some(made.id));
    assert_eq!(by_hash(store, HASH).await, None);
    // ... through update with Changes ...
    let changes = user::Changes { password: Some(THIRD.to_owned()), ..Default::default() };
    store.update::<user::Model>(made.id, changes).await.unwrap();
    assert_eq!(by_hash(store, THIRD).await, Some(made.id));
    // ... and through a queryset's update
    let changes = user::Changes { password: Some(HASH.to_owned()), ..Default::default() };
    let n = user::Model::objects(store).filter(user::fields::ID.exact(made.id)).update(changes).await.unwrap();
    assert_eq!((n, by_hash(store, HASH).await), (1, Some(made.id)));

    // a new row whose secret was not read is refused, never inserted without it
    let fresh: user::Model = serde_json::from_value(user_json(made.id + 1000, &format!("{name}-2"), None)).unwrap();
    match fresh.save(store).await {
        Err(StoreError::Refused(message)) => assert!(message.contains("auth.User.password"), "{message}"),
        other => panic!("a new row without its secret: {other:?}"),
    }
    // with its secret it is written
    let fresh: user::Model = serde_json::from_value(user_json(made.id + 1000, &format!("{name}-2"), Some(OTHER))).unwrap();
    fresh.save(store).await.unwrap();
    assert_eq!(by_hash(store, OTHER).await, Some(made.id + 1000));
}

#[tokio::test]
async fn memory_store_writes_filters_and_keeps_secrets() {
    let store = MemoryStore::new(django_models::registry());
    store.mark_all_complete().unwrap();
    secrets_on(&store, "ada").await;
    // what leaves the store as JSON has no secret
    for row in store.rows_json("auth.User").unwrap() {
        nowhere(&row.to_string());
    }
    // rows loaded from a parity file (no secret) read as not read
    let loaded = MemoryStore::new(django_models::registry());
    loaded.load_json("auth.User", [user_json(7, "bob", None)]).unwrap();
    loaded.mark_all_complete().unwrap();
    let bob = user::Model::objects(&loaded).get(user::fields::USERNAME.exact("bob")).await.unwrap();
    assert_eq!(bob.password, None);
}

#[cfg(feature = "seaorm")]
#[tokio::test]
async fn seaorm_store_writes_filters_and_keeps_secrets() {
    use django_orm_bridge::SeaOrmStore;

    let db = sea_orm::Database::connect(std::env::var("DATABASE_URL").expect("DATABASE_URL")).await.unwrap();
    let store = SeaOrmStore::new(db).begin().await.unwrap();
    secrets_on(&store, "secret-ada").await;
    store.rollback().await.unwrap();
}
