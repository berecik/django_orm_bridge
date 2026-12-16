//! The data API's client: the Django-style calls of `library_app::tour` and a few writes, on a
//! `RemoteStore` connected to the server (`src/bin/server.rs`) over a WebSocket. The rows stay in
//! the server's database; the client holds no database and no SQL.
//!
//! `cargo run --features remote --bin client [-- ws://127.0.0.1:8765]`

use django_orm_bridge::StoreError;
use django_orm_bridge::remote::RemoteStore;
use django_orm_bridge::remote::tokio::connect;
use django_orm_bridge::types::Decimal;
use library_models::library::{author, book};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "ws://127.0.0.1:8765".to_owned());

    // the server refuses the upgrade of a caller it does not know
    match connect(&url, [("Authorization", "Bearer nobody")]).await {
        Err(error) if error.message().contains("401") => {
            println!("A wrong token: refused at the upgrade ({error})")
        }
        Err(error) => return Err(error.into()),
        Ok(_) => return Err("the server accepted a wrong token".into()),
    }

    // the handshake compares the schema hash of the models on both sides
    let transport = connect(&url, [("Authorization", "Bearer lem")]).await?;
    let (store, driver) = RemoteStore::connect(transport, library_models::remote::SCHEMA).await?;
    tokio::spawn(driver);
    println!("RemoteStore: connected as Stanisław Lem");

    // the same calls as on MemoryStore and SeaOrmStore
    library_app::tour(&store).await?;

    writes(&store).await?;
    after_the_squat(&url).await?;
    Ok(())
}

/// Lem's keys ahead of the sequence were refused: Ursula K. Le Guin's next insert takes the next
/// key, as it would have without him.
async fn after_the_squat(url: &str) -> Result<(), Box<dyn std::error::Error>> {
    let transport = connect(url, [("Authorization", "Bearer le-guin")]).await?;
    let (store, driver) = RemoteStore::connect(transport, library_models::remote::SCHEMA).await?;
    tokio::spawn(driver);
    let me = author::Model::objects(&store)
        .get(author::fields::NAME.startswith("Ursula"))
        .await?;
    let made = book::Model::objects(&store)
        .create(book::New {
            id: None,
            author_id: me.id,
            title: "The Lathe of Heaven".into(),
            subtitle: None,
            price: Decimal::new(1200, 2),
            published: None,
        })
        .await?;
    println!("Ursula K. Le Guin's next insert: {}", made.title);
    made.delete(&store).await?;
    Ok(())
}

/// The policy lets an author write their own books, and only those.
async fn writes(store: &RemoteStore) -> Result<(), StoreError> {
    let lem = author::Model::objects(store)
        .get(author::fields::NAME.startswith("Stanis"))
        .await?;
    let le_guin = author::Model::objects(store)
        .get(author::fields::NAME.startswith("Ursula"))
        .await?;

    // Book.objects.create(author=lem, title="The Cyberiad", price=Decimal("14.50"))
    let made = book::Model::objects(store)
        .create(book::New {
            id: None,
            author_id: lem.id,
            title: "The Cyberiad".into(),
            subtitle: None,
            price: Decimal::new(1450, 2),
            published: None,
        })
        .await?;
    println!("Created: {} | {}", made.title, made.price);

    // the key is the database's: one chosen ahead of the sequence would make another author's
    // next insert fail, so the policy refuses it (`Policy::client_keys` allows it per model)
    for ahead in 1..=3 {
        let squat = book::Model::objects(store)
            .create(book::New {
                id: Some(made.id + ahead),
                author_id: lem.id,
                title: "Squatting".into(),
                subtitle: None,
                price: Decimal::new(100, 2),
                published: None,
            })
            .await;
        match squat {
            Err(StoreError::Refused(why)) if ahead == 1 => {
                println!("Choosing the next key: refused ({why})")
            }
            Err(StoreError::Refused(_)) => {}
            other => {
                return Err(StoreError::Backend(format!(
                    "expected a refusal: {other:?}"
                )));
            }
        }
    }

    // Book.objects.filter(id=made.id).update(price=Decimal("15.00"))
    let mine = || book::Model::objects(store).filter(book::fields::ID.exact(made.id));
    let n = mine()
        .update(book::Changes {
            price: Some(Decimal::new(1500, 2)),
            ..Default::default()
        })
        .await?;
    println!("Updated the price of {n} book");

    // moving the book to another author leaves the caller's rows: refused, nothing changed
    let moved = mine()
        .update(book::Changes {
            author_id: Some(le_guin.id),
            ..Default::default()
        })
        .await;
    match moved {
        Err(StoreError::Refused(why)) => println!("Moving it to {}: refused ({why})", le_guin.name),
        other => {
            return Err(StoreError::Backend(format!(
                "expected a refusal: {other:?}"
            )));
        }
    }
    let kept = book::Model::objects(store)
        .get(book::fields::ID.exact(made.id))
        .await?;
    println!(
        "It is still by author {}, at {}",
        kept.author_id, kept.price
    );

    // another author's book is not among the rows the caller may change
    let n = book::Model::objects(store)
        .filter(book::fields::TITLE.exact("The Dispossessed"))
        .update(book::Changes {
            price: Some(Decimal::new(100, 2)),
            ..Default::default()
        })
        .await?;
    println!("Changing The Dispossessed: {n} books updated");

    // the policy has no delete rule for authors
    let gone = author::Model::objects(store)
        .filter(author::fields::NAME.exact("Anonymous"))
        .delete()
        .await;
    match gone {
        Err(StoreError::Refused(why)) => println!("Deleting an author: refused ({why})"),
        other => {
            return Err(StoreError::Backend(format!(
                "expected a refusal: {other:?}"
            )));
        }
    }

    // Author.objects.filter(book_count__gte=3): an @expression member the policy names
    let busy = author::Model::objects(store)
        .filter(author::expressions::BOOK_COUNT.gte(3))
        .values_list(author::fields::NAME)
        .await?;
    println!("Authors with 3 books or more: {}", busy.join(", "));

    let deleted = made.delete(store).await?;
    println!("Deleted: {} row", deleted.total);
    let n = book::Model::objects(store).count().await?;
    println!("Books now: {n}");
    Ok(())
}
