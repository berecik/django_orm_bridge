//! The data API (feature `remote`): a front holds a store whose rows are in a service, and uses
//! the generated models on it exactly as the service does.
//!
//! - [`protocol`]: the messages, protocol 1, as JSON text, each with one fixed form.
//! - [`RemoteStore`]: a [`crate::Store`] whose rows are in a service, through a transport; the
//!   caller spawns its [`Driver`].
//! - [`Dispatch`], [`dispatch_model`]: the server's side of an operation, the typed call by the
//!   model's label (a generated crate's `remote` module implements it for its models).
//! - [`Policy`]: what a caller may do, nothing by default; [`Policy::apply`] narrows a request.
//! - [`transport`]: what carries them ([`transport::Transport`]: a WebSocket in practice) and
//!   [`transport::loopback`], two transports joined in this process.
//!
//! Plain Rust: no runtime, no SQL; it builds for `wasm32-unknown-unknown`.

mod client;
mod dispatch;
pub mod policy;
pub mod protocol;
pub mod transport;

pub use client::{DEFAULT_TIMEOUT, Driver, RemoteStore};
pub use dispatch::{Dispatch, dispatch_model, not_dispatched};
pub use policy::{Planned, Policy, ReadAnswer};
