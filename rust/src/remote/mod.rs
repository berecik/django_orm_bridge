//! The data API (feature `remote`): a front holds a store whose rows are in a service, and uses
//! the generated models on it exactly as the service does.
//!
//! - [`protocol`]: the messages, protocol 1, as JSON text, each with one fixed form.
//! - [`RemoteStore`]: a [`crate::Store`] whose rows are in a service, through a transport; the
//!   caller spawns its [`Driver`].
//! - [`Dispatch`], [`dispatch_model`]: the server's side of an operation, the typed call by the
//!   model's label (a generated crate's `remote` module implements it for its models).
//! - [`Policy`]: what a caller may do, nothing by default; [`Policy::apply`] narrows a request.
//! - [`serve`]: the server's side of a connection, under a [`Policy`], with [`Limits`].
//! - `tokio` (feature `remote-tokio`): WebSocket transports on Tokio; `web` (feature
//!   `remote-web`, on wasm32): the browser's WebSocket.
//! - [`transport`]: what carries them ([`transport::Transport`]: a WebSocket in practice) and
//!   [`transport::loopback`], two transports joined in this process.
//!
//! Plain Rust: no runtime, no SQL; it builds for `wasm32-unknown-unknown`.

pub(crate) mod client;
mod dispatch;
pub mod policy;
pub mod protocol;
pub(crate) mod server;
#[cfg(feature = "remote-tokio")]
#[cfg_attr(docsrs, doc(cfg(feature = "remote-tokio")))]
pub mod tokio;
pub mod transport;
#[cfg(all(feature = "remote-web", target_arch = "wasm32"))]
#[cfg_attr(docsrs, doc(cfg(feature = "remote-web")))]
pub mod web;

pub use client::{DEFAULT_TIMEOUT, Driver, RemoteStore};
pub use dispatch::{BoxFuture, Dispatch, ModelVisitor, dispatch_model, not_dispatched};
pub use policy::{Cascade, Planned, Policy, ReadAnswer};
pub use server::{ErrorEvent, ErrorHook, Limits, ServeError, serve};
