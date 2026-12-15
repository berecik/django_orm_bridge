use django_orm_bridge::types::Decimal;
use django_orm_bridge::{MemoryStore, StoreError};
use library_models::library::book::{self, BookLike, BookShared};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // the rows Django wrote with `python manage.py orm_bridge parity --rows rows.json`
    let rows: Vec<serde_json::Value> =
        serde_json::from_str(&std::fs::read_to_string("../rows.json")?)?;
    let store = MemoryStore::new(library_models::registry());
    store.load_parity_rows(&rows)?;
    store.mark_all_complete()?; // it holds every row, so queries may answer from them
    pollster::block_on(query(&store))?;
    Ok(())
}

async fn query(store: &MemoryStore) -> Result<(), StoreError> {
    // Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
    let cheap = book::Model::objects(store)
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
        cheap[0].author(store).await?.name
    );

    // Book.objects.get(title="Dune")
    match book::Model::objects(store)
        .get(book::fields::TITLE.exact("Dune"))
        .await
    {
        Err(StoreError::DoesNotExist { model }) => println!("Dune: DoesNotExist ({model})"),
        Err(other) => return Err(other),
        Ok(found) => println!("Dune: {}", found.id),
    }
    Ok(())
}
