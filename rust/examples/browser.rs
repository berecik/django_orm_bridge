//! A front in the browser (feature `remote-web`, built for `wasm32-unknown-unknown`): the
//! browser's WebSocket as the transport of a `RemoteStore`, its driver spawned on the page's
//! event loop. The models are then used as on any store. `docs/remote.md` shows this file.
//!
//! `cargo check --target wasm32-unknown-unknown --features remote-web --example browser`

#[cfg(target_arch = "wasm32")]
pub mod front {
    use django_orm_bridge::StoreError;
    use django_orm_bridge::remote::RemoteStore;

    /// A store whose rows are in the service at `url` (`wss://example.org/data?token=...`), for
    /// models of the schema hash `schema` (a generated crate's `remote::SCHEMA`).
    pub async fn open(url: &str, schema: &str) -> Result<RemoteStore, StoreError> {
        // a browser sets no headers on a WebSocket: the caller is a cookie, or a token in the URL
        let transport = django_orm_bridge::remote::web::connect(url)
            .await
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        let (store, driver) = RemoteStore::connect(transport, schema).await?;
        // when the connection closes, every call of the store fails with `Unavailable`
        wasm_bindgen_futures::spawn_local(async move {
            let _ = driver.await;
        });
        Ok(store)
    }
}

fn main() {}
