//! Runtime support for the models `django_orm_bridge` generates from Django models.
//!
//! The default build has no database and builds for `wasm32-unknown-unknown`. The `seaorm`
//! feature adds everything that names SeaORM: the `Geometry` column conversions, the write and
//! delete helpers, the schema check and `BridgeError::Db`.

mod error;
mod geometry;
mod pyfmt;
mod pyops;
#[cfg(feature = "seaorm")]
mod schema;
pub mod settings;
pub mod types;
#[cfg(feature = "seaorm")]
mod write;

pub use error::BridgeError;
pub use geometry::Geometry;
pub use pyfmt::py_float;
pub use pyops::{PyDivMod, py_floordiv, py_mod, py_strip};
#[cfg(feature = "seaorm")]
pub use schema::{SchemaVersion, ensure_schema};
#[cfg(feature = "seaorm")]
pub use write::{CollectFuture, Deletion, WriteFuture, now, time_now, today, uuid4};
