//! Django-style calls on the example library's models, written once for any store: the
//! `offline` binary runs them on a `MemoryStore`, the `postgres` binary on a `SeaOrmStore`.

use django_orm_bridge::types::Decimal;
use django_orm_bridge::{Store, StoreError};
use library_models::library::author::{self, AuthorLike, AuthorShared};
use library_models::library::book::{self, BookLike, BookShared};
use library_models::library::tag;

/// The Django query of each step is in the comment above it.
pub async fn tour<S: Store>(store: &S) -> Result<(), StoreError> {
    // Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
    let cheap = book::Model::objects(store)
        .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
        .order_by([book::fields::PUBLISHED.desc()])
        .to_vec()
        .await?;
    println!("Books under 20.00, newest first:");
    for b in &cheap {
        // display_title is the @shared property, translated from Python
        println!("  {} | {}", b.display_title(), b.price);
    }

    // Book.objects.filter(tags__name="sf").order_by("title").values_list("title", flat=True)
    let sf = book::Model::objects(store)
        .filter(book::fields::TAGS.via(tag::fields::NAME.exact("sf")))
        .order_by([book::fields::TITLE.asc()])
        .values_list(book::fields::TITLE)
        .await?;
    println!("Tagged sf: {}", sf.join(", "));

    // lem = Author.objects.get(name__startswith="Stanis"); lem.books.order_by("title")
    let lem = author::Model::objects(store)
        .get(author::fields::NAME.startswith("Stanis"))
        .await?;
    let titles = lem
        .books(store)
        .order_by([book::fields::TITLE.asc()])
        .values_list(book::fields::TITLE)
        .await?;
    println!("Books by {}: {}", lem.name, titles.join(", "));

    // lem.latest_title: a @shared member that uses the database, translated from Python
    // (self.books.filter(published__isnull=False).order_by("-published").first())
    let latest = lem.latest_title(store).await?;
    println!(
        "Latest of {}: {}",
        lem.name,
        latest.as_deref().unwrap_or("none")
    );

    // book.author, and book.tags.order_by("name")
    let first = &cheap[0];
    let writer = first.author(store).await?;
    let tags = first
        .tags(store)
        .order_by([tag::fields::NAME.asc()])
        .values_list(tag::fields::NAME)
        .await?;
    println!(
        "{} is by {}, tagged {}",
        first.title,
        writer.name,
        tags.join(", ")
    );

    // Author.objects.filter(books__isnull=True).values_list("name", flat=True)
    let idle = author::Model::objects(store)
        .filter(author::fields::BOOKS.is_empty())
        .values_list(author::fields::NAME)
        .await?;
    println!("Authors without books: {}", idle.join(", "));

    // Author.objects.filter(books__price__gt=Decimal("10.00")).distinct().count()
    let n = author::Model::objects(store)
        .filter(author::fields::BOOKS.via(book::fields::PRICE.gt(Decimal::new(1000, 2))))
        .count()
        .await?;
    println!("Authors with a book over 10.00: {n}");

    // Book.objects.get(title="Dune")
    match book::Model::objects(store)
        .get(book::fields::TITLE.exact("Dune"))
        .await
    {
        Err(StoreError::DoesNotExist { model }) => println!("Dune: DoesNotExist ({model})"),
        Err(other) => return Err(other),
        Ok(found) => println!("Dune: found {}", found.id),
    }
    Ok(())
}
