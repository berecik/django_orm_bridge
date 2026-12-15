//! No database: the rows Django wrote (`manage.py orm_bridge parity --rows rows.json`) loaded
//! into a `MemoryStore`, then the Django-style calls of `library_app::tour`.
//!
//! `cargo run --bin offline [-- <rows.json>]` (default: `../rows.json`, next to the crate).

use django_orm_bridge::MemoryStore;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../rows.json").to_owned());
    let rows: Vec<serde_json::Value> = serde_json::from_str(&std::fs::read_to_string(&path)?)?;

    let store = MemoryStore::new(library_models::registry());
    let loaded = store.load_parity_rows(&rows)?;
    // It holds every row of every model, so relation steps may read them.
    store.mark_all_complete()?;
    println!("MemoryStore: {loaded} rows loaded");

    pollster::block_on(library_app::tour(&store))?;
    Ok(())
}
