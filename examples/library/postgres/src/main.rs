use django_orm_bridge::types::Decimal;
use django_orm_bridge::{SeaOrmStore, StoreError};
use library_models::library::author;
use library_models::library::book::{self, BookLike, BookShared};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let url = std::env::var("DATABASE_URL")?;
    let db = sea_orm::Database::connect(url.as_str()).await?;
    // refuses a database whose applied migrations are not those the crate was generated from
    django_orm_bridge::ensure_schema(&db, &library_models::SCHEMA_VERSION).await?;
    let store = SeaOrmStore::new(db);

    // Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
    let cheap = book::Model::objects(&store)
        .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
        .order_by([book::fields::PUBLISHED.desc()])
        .to_vec()
        .await?;
    for b in &cheap {
        println!("{} | {}", b.display_title(), b.price); // display_title is the @shared member
    }
    println!(
        "{} is by {}",
        cheap[0].title,
        cheap[0].author(&store).await?.name
    );

    // Book.objects.get(title="Dune")
    match book::Model::objects(&store)
        .get(book::fields::TITLE.exact("Dune"))
        .await
    {
        Err(StoreError::DoesNotExist { model }) => println!("Dune: DoesNotExist ({model})"),
        Err(other) => return Err(other.into()),
        Ok(found) => println!("Dune: {}", found.id),
    }

    // Author.objects.filter(book_count__gte=2).order_by("name"): the @expression member, in SQL
    let busy = author::Model::objects(&store)
        .filter(author::expressions::BOOK_COUNT.gte(2))
        .order_by([author::fields::NAME.asc()])
        .values_list(author::fields::NAME)
        .await?;
    println!("Authors with two books or more: {}", busy.join(", "));
    Ok(())
}
