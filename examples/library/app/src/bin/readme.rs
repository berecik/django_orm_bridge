//! The Rust code of the repository's README ("In one page"), verbatim inside `run`: the test
//! suite checks that the README's block is this code and runs it.
//!
//! `cargo run --bin readme`

use django_orm_bridge::{MemoryStore, StoreError, types::Decimal};
use library_models::library::book::{self, BookLike, BookShared};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../rows.json");
    let rows: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(path)?)?;
    pollster::block_on(run(rows))
}

#[rustfmt::skip]
async fn run(rows: Vec<serde_json::Value>) -> Result<(), Box<dyn std::error::Error>> {
    // README: begin
    let store = MemoryStore::new(library_models::registry());
    store.load_parity_rows(&rows)?;          // the rows of rows.json
    store.mark_all_complete()?;
    // or: let store = SeaOrmStore::new(sea_orm::Database::connect(url).await?);

    // Book.objects.filter(price__lt=Decimal("20.00")).order_by("-published")
    let cheap = book::Model::objects(&store)
        .filter(book::fields::PRICE.lt(Decimal::new(2000, 2)))
        .order_by([book::fields::PUBLISHED.desc()])
        .to_vec()
        .await?;
    println!("{}", cheap[0].display_title());                 // The Dispossessed: An Ambiguous Utopia
    println!("{}", cheap[0].author(&store).await?.name);       // Ursula K. Le Guin

    // Book.objects.get(title="Dune")
    match book::Model::objects(&store).get(book::fields::TITLE.exact("Dune")).await {
        Err(StoreError::DoesNotExist { model }) => println!("DoesNotExist ({model})"),   // DoesNotExist (library.Book)
        Err(other) => return Err(other.into()),
        Ok(found) => println!("found {}", found.id),
    }
    // README: end
    Ok(())
}
