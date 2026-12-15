//! PostgreSQL: the database Django migrated (`DATABASE_URL`), checked with `ensure_schema`, then
//! the Django-style calls of `library_app::tour` on a `SeaOrmStore`, a `create` and a query on the
//! `@expression` member `book_count`, in a transaction that is rolled back.
//!
//! `DATABASE_URL=postgres://... cargo run --features postgres --bin postgres`

use django_orm_bridge::SeaOrmStore;
use django_orm_bridge::types::Decimal;
use library_models::library::author::{self, AuthorLike};
use library_models::library::book::{self, BookShared};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL").map_err(|_| "set DATABASE_URL")?;
    let db = sea_orm::Database::connect(url.as_str()).await?;
    // Refuses a database whose applied migrations are not those the crate was generated from.
    django_orm_bridge::ensure_schema(&db, &library_models::SCHEMA_VERSION).await?;
    println!("ensure_schema: the database has the crate's migrations");

    let store = SeaOrmStore::new(db);
    library_app::tour(&store).await?;

    // Several writes in one transaction: rolled back at the end, so the run can be repeated.
    let tx = store.begin().await?;
    let lem = author::Model::objects(&tx)
        .get(author::fields::NAME.startswith("Stanis"))
        .await?;
    // Book.objects.create(author=lem, title="The Cyberiad", price=Decimal("14.50"))
    let made = book::Model::objects(&tx)
        .create(book::New {
            id: None,
            author_id: lem.id,
            title: "The Cyberiad".into(),
            subtitle: Some("Fables for the Cybernetic Age".into()),
            price: Decimal::new(1450, 2),
            published: None,
        })
        .await?;
    println!("Created: {} | {}", made.display_title(), made.price);

    // Author.objects.filter(book_count__gte=2).order_by("-book_count", "name"), where
    // book_count is the @expression member Count("books")
    let busy = author::Model::objects(&tx)
        .filter(author::expressions::BOOK_COUNT.gte(2))
        .order_by([
            author::expressions::BOOK_COUNT.desc(),
            author::fields::NAME.asc(),
        ])
        .to_vec()
        .await?;
    for a in &busy {
        let n = a.books(&tx).count().await?;
        println!("{} has {n} books", a.name);
    }
    tx.rollback().await?;

    let n = book::Model::objects(&store).count().await?;
    println!("Rolled back: {n} books");
    Ok(())
}
