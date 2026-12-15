//! Runtime support for the models `django_orm_bridge` generates from Django models.
//!
//! [`BridgeModel`] is what every generated model says about itself (label, table, fields,
//! relations), with typed handles on its fields ([`Field`], [`Rel`]).
//!
//! The default build has no database and builds for `wasm32-unknown-unknown`. The `seaorm`
//! feature adds everything that names SeaORM: the `Geometry` column conversions, the write and
//! delete helpers, the schema check (`ensure_schema`) and `BridgeError::Db`.

mod error;
mod geometry;
mod model;
mod pyfmt;
mod pyops;
mod query;
mod queryset;
mod schema;
pub mod serde_decimal;
pub mod serde_ip;
mod serde_temporal;
pub mod settings;
mod store;
mod store_memory;
#[cfg(feature = "seaorm")]
mod store_seaorm;
pub mod types;
#[cfg(feature = "seaorm")]
mod write;

pub use error::BridgeError;
pub use geometry::Geometry;
pub use model::{
    BridgeModel, DefaultOrdering, Expression, ExpressionMeta, Field, FieldKind, FieldMeta,
    ModelMeta, OnDelete, OrderMeta, Rel, RelationKind, RelationMeta, Through,
};
pub use pyfmt::py_float;
pub use pyops::{PyDivMod, py_floordiv, py_mod, py_strip};
pub use query::{
    Cond, Distance, ExactValue, FieldType, IntoValue, Join, Joined, Local, LookupValue, MAX_DEPTH,
    MAX_IN, MAX_NODES, MAX_ORDER, MAX_SLICE, Op, Order, OrderBy, OrderedValue, Q, Query,
    QueryError, RawQuery, TextValue, Value,
};
pub use queryset::QuerySet;
pub use schema::SchemaVersion;
#[cfg(feature = "seaorm")]
pub use schema::ensure_schema;
pub use serde_temporal::{datetime_text, serde_datetime, serde_time};
pub use store::{Deleted, MaybeSend, MaybeSync, Store, StoreError};
pub use store_memory::MemoryStore;
#[cfg(feature = "seaorm")]
pub use store_seaorm::{SeaOrmModel, SeaOrmOps, SeaOrmStore, db_error};
#[cfg(feature = "seaorm")]
pub use write::{CollectFuture, Deletion, WriteFuture, any_of, now, time_now, today, uuid4};
