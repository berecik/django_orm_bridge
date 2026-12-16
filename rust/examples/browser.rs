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

    /// The same, the caller named by a token that is neither in the URL nor a cookie: offered as a
    /// subprotocol beside the application's own (`app.v1`), which the service selects.
    pub async fn open_as(url: &str, token: &str, schema: &str) -> Result<RemoteStore, StoreError> {
        let offered = ["app.v1".to_owned(), format!("bearer.{token}")];
        let transport = django_orm_bridge::remote::web::connect_with_protocols(url, &offered)
            .await
            .map_err(|e| StoreError::Unavailable(e.to_string()))?;
        if transport.protocol().as_deref() != Some("app.v1") {
            return Err(StoreError::Unavailable(
                "not this application's service".into(),
            ));
        }
        let (store, driver) = RemoteStore::connect(transport, schema).await?;
        wasm_bindgen_futures::spawn_local(async move {
            let _ = driver.await;
        });
        Ok(store)
    }

    /// Why the store's calls fail with `Unavailable`: the service ended the session (its own close
    /// code, here 4401: sign in again), or the connection was lost (open a new store later).
    pub fn session_ended(store: &RemoteStore) -> bool {
        let closed = store.closed_with();
        closed.and_then(|closed| closed.close_code()) == Some(4401)
    }
}

fn main() {}
