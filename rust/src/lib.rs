//! Support crate of the Rust models that [django-orm-bridge] generates from Django models.
//!
//! The Django app (`manage.py orm_bridge generate --target rust`) writes a crate with one
//! serialisable `Model` struct per Django model; that crate depends on this one. Through it, each
//! model has Django's interface in Rust: `Model::objects(&store).filter(..).order_by(..)`, lazy
//! querysets, relation accessors, `DoesNotExist`, over a [`Store`] you choose. Django stays the
//! only schema authority: nothing here creates or alters a table.
//!
//! # Two builds
//!
//! - **Default** (no feature): no database crate; builds for `wasm32-unknown-unknown`. The model
//!   metadata ([`BridgeModel`]), queries ([`Query`], [`QuerySet`]), the [`Store`] trait and
//!   [`MemoryStore`] (rows in memory, every query evaluated in plain Rust), [`Geometry`], the
//!   field types ([`types`]), the JSON helpers that write values as Django does
//!   ([`serde_decimal`], [`serde_ip`], [`serde_datetime`], [`serde_time`]), and
//!   [`SchemaVersion`].
//! - **`seaorm`**: also `SeaOrmStore` (the store of a PostgreSQL database Django migrated),
//!   `ensure_schema`, the SeaORM column conversions of [`Geometry`], `db_error` and
//!   `BridgeError::Db`.
//!
//! The helpers generated code calls (the Python semantics of translated members, Django's
//! write-time values, the bookkeeping of a delete) are in a hidden module, `__private`: not
//! API for hand-written code.
//!
//! # Modules
//!
//! - [`model`]: what a generated model says about itself ([`BridgeModel`], [`FieldMeta`],
//!   [`RelationMeta`]) and the typed handles queries are built from ([`Field`], [`Rel`],
//!   [`Expression`]).
//! - [`query`]: a Django queryset as data ([`Query`], [`Cond`], [`RawQuery`] and its JSON form),
//!   and **the contract every store implements** (NULLs, text, values, ordering, relations,
//!   limits).
//! - [`store`]: the [`Store`] trait, what each write means in Django's terms, [`StoreError`] and
//!   [`Deleted`].
//! - [`secret`]: what a secret field (a password hash) is kept out of, and [`secret::with_secrets`]
//!   for a store that holds rows as JSON.
//! - [`types`], [`settings`] (`MEDIA_URL` for file URLs), [`serde_decimal`], [`serde_ip`].
//!
//! Everything a program names is also at the crate root (`django_orm_bridge::Query`).
//!
//! # Examples
//!
//! A generated model implements [`BridgeModel`] and has a handle per field; here they are
//! written by hand, for a model `library.Book`. A query is data: it can be checked, compared and
//! sent as JSON before any store runs it.
//!
//! ```
//! use django_orm_bridge::{BridgeModel, Field, FieldKind, FieldMeta, Query, RelationMeta};
//!
//! #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
//! struct Book {
//!     id: i64,
//!     title: String,
//!     pages: Option<i32>,
//! }
//!
//! impl BridgeModel for Book {
//!     type Pk = i64;
//!     type New = serde_json::Map<String, serde_json::Value>;
//!     type Changes = serde_json::Map<String, serde_json::Value>;
//!     const LABEL: &'static str = "library.Book";
//!     const TABLE: &'static str = "library_book";
//!     const PK: &'static str = "id";
//!     const FIELDS: &'static [FieldMeta] = &[
//!         FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
//!         FieldMeta::new("title", "title", FieldKind::Text, false),
//!         FieldMeta::new("pages", "pages", FieldKind::Int { bits: 32 }, true),
//!     ];
//!     const RELATIONS: &'static [RelationMeta] = &[];
//!     fn pk(&self) -> i64 {
//!         self.id
//!     }
//! }
//!
//! const TITLE: Field<Book, String> = Field::new("title");
//! const PAGES: Field<Book, Option<i32>> = Field::new("pages");
//!
//! # fn main() -> Result<(), django_orm_bridge::QueryError> {
//! // Book.objects.filter(title__icontains="sea").exclude(pages__lt=100).order_by("-pages")[:10]
//! let q = Query::<Book>::all()
//!     .filter(TITLE.icontains("sea"))?
//!     .exclude(PAGES.lt(100))?
//!     .order_by([PAGES.desc()])?
//!     .slice(0, Some(10));
//! let json = serde_json::to_string(&q).unwrap();
//! assert_eq!(
//!     json,
//!     r#"{"filter":{"and":[{"lookup":{"field":"title","op":"icontains","value":"sea"}},"#.to_owned()
//!         + r#"{"not":{"lookup":{"field":"pages","op":"lt","value":100}}}]},"#
//!         + r#""order":[{"field":{"name":"pages","desc":true}}],"limit":10}"#
//! );
//! // A server reads it back (deserialising validates it against the model's metadata).
//! let back: Query<Book> = serde_json::from_str(&json).unwrap();
//! assert_eq!(back, q);
//! // A name the model does not have is refused, never guessed.
//! let wrong = r#"{"filter":{"lookup":{"field":"isbn","op":"exact","value":"x"}}}"#;
//! assert!(serde_json::from_str::<Query<Book>>(wrong).is_err());
//! # Ok(())
//! # }
//! ```
//!
//! [`MemoryStore`] end to end: two rows from JSON (as `manage.py orm_bridge parity --rows`
//! writes them), a filter, an order, and `get` with Django's `DoesNotExist`. A generated crate
//! gives the registry as `<crate>::registry()` and the queryset as `Model::objects(&store)`, the
//! same as [`QuerySet::new`].
//!
//! ```
//! # use django_orm_bridge::{BridgeModel, Field, FieldKind, FieldMeta, RelationMeta};
//! # #[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
//! # struct Book { id: i64, title: String, pages: Option<i32> }
//! # impl BridgeModel for Book {
//! #     type Pk = i64;
//! #     type New = serde_json::Map<String, serde_json::Value>;
//! #     type Changes = serde_json::Map<String, serde_json::Value>;
//! #     const LABEL: &'static str = "library.Book";
//! #     const TABLE: &'static str = "library_book";
//! #     const PK: &'static str = "id";
//! #     const FIELDS: &'static [FieldMeta] = &[
//! #         FieldMeta::new("id", "id", FieldKind::Int { bits: 64 }, false),
//! #         FieldMeta::new("title", "title", FieldKind::Text, false),
//! #         FieldMeta::new("pages", "pages", FieldKind::Int { bits: 32 }, true),
//! #     ];
//! #     const RELATIONS: &'static [RelationMeta] = &[];
//! #     fn pk(&self) -> i64 { self.id }
//! # }
//! # const TITLE: Field<Book, String> = Field::new("title");
//! # const PAGES: Field<Book, Option<i32>> = Field::new("pages");
//! use django_orm_bridge::{MemoryStore, ModelMeta, QuerySet, StoreError};
//!
//! static REGISTRY: &[ModelMeta] = &[Book::META];
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! # tokio::runtime::Builder::new_current_thread().build()?.block_on(async {
//! let store = MemoryStore::new(REGISTRY);
//! let rows: Vec<serde_json::Value> = serde_json::from_str(r#"[
//!     {"model": "library.Book", "row": {"id": 1, "title": "A Wizard of Earthsea", "pages": 183}},
//!     {"model": "library.Book", "row": {"id": 2, "title": "The Dispossessed", "pages": null}}
//! ]"#)?;
//! store.load_parity_rows(&rows)?;
//! // It holds every row of the model: a query may answer from them (otherwise `NotCached`).
//! store.mark_all_complete()?;
//!
//! // Book.objects.filter(title__contains=" ").order_by("title")
//! let books: Vec<Book> = QuerySet::new(&store)
//!     .filter(TITLE.contains(" "))
//!     .order_by([TITLE.asc()])
//!     .to_vec()
//!     .await?;
//! assert_eq!(books.iter().map(|b| b.id).collect::<Vec<_>>(), [1, 2]);
//!
//! // Book.objects.get(pages__isnull=True), and a get that finds nothing
//! let open: Book = QuerySet::new(&store).get(PAGES.isnull(true)).await?;
//! assert_eq!(open.title, "The Dispossessed");
//! let missing = QuerySet::<Book, _>::new(&store).get(TITLE.exact("Dune")).await;
//! assert!(matches!(missing, Err(StoreError::DoesNotExist { .. })));
//! assert_eq!(missing.unwrap_err().to_string(), "library.Book matching query does not exist.");
//! # Ok(())
//! # })
//! # }
//! ```
//!
//! The documentation of the whole tool, one page per topic:
//! <https://github.com/berecik/django_orm_bridge/blob/main/docs/README.md>; a complete, tested
//! program: <https://github.com/berecik/django_orm_bridge/tree/main/examples/library>.
//!
//! [django-orm-bridge]: https://pypi.org/project/django-orm-bridge/

#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(missing_docs)]

mod error;
mod geometry;
pub mod model;
mod pyfmt;
mod pyops;
pub mod query;
mod queryset;
#[cfg(feature = "remote")]
#[cfg_attr(docsrs, doc(cfg(feature = "remote")))]
pub mod remote;
mod schema;
pub mod secret;
pub mod serde_decimal;
pub mod serde_ip;
mod serde_temporal;
pub mod settings;
pub mod store;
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
    ModelMeta, OnDelete, OrderMeta, Rel, RelationKind, RelationMeta, TargetRelations, Through,
};
pub use query::{
    Cond, Distance, ExactValue, FieldType, IntoValue, Join, Joined, Local, LookupValue, MAX_DEPTH,
    MAX_IN, MAX_NODES, MAX_ORDER, MAX_SLICE, Op, Order, OrderBy, OrderedValue, Q, Query,
    QueryError, RawQuery, TextValue, Value,
};
pub use queryset::QuerySet;
pub use schema::SchemaVersion;
#[cfg(feature = "seaorm")]
#[cfg_attr(docsrs, doc(cfg(feature = "seaorm")))]
pub use schema::ensure_schema;
pub use serde_temporal::{datetime_text, serde_datetime, serde_time};
pub use store::{AtomicUnit, Deleted, MaybeSend, MaybeSync, Store, StoreError};
pub use store_memory::MemoryStore;
#[cfg(feature = "seaorm")]
#[cfg_attr(docsrs, doc(cfg(feature = "seaorm")))]
pub use store_seaorm::{SeaOrmModel, SeaOrmOps, SeaOrmStore, db_error};

/// `pub mod remote;` where the support crate has its feature `remote`, nothing elsewhere: how a
/// generated crate's `lib.rs` pulls in its dispatcher (`src/remote.rs`), the generated crate's
/// own feature `remote` turning on this one's. A `#[cfg(feature = "remote")]` in the generated
/// crate would warn (`unexpected_cfgs`) in a crate whose `Cargo.toml`, created by an earlier
/// version, does not declare the feature. Not API for hand-written code.
#[cfg(feature = "remote")]
#[doc(hidden)]
#[macro_export]
macro_rules! remote_module {
    () => {
        pub mod remote;
    };
}

/// The items it is given where the support crate has its feature `remote`, nothing elsewhere: for
/// generated code (a generated test) that uses the data API without a `cfg` of its own crate. Not
/// API for hand-written code.
#[cfg(feature = "remote")]
#[doc(hidden)]
#[macro_export]
macro_rules! if_remote {
    ($($item:item)*) => {
        $($item)*
    };
}

/// See the other definition: without the feature `remote`, nothing.
#[cfg(not(feature = "remote"))]
#[doc(hidden)]
#[macro_export]
macro_rules! if_remote {
    ($($item:item)*) => {};
}

/// See the other definition: without the feature `remote`, nothing.
#[cfg(not(feature = "remote"))]
#[doc(hidden)]
#[macro_export]
macro_rules! remote_module {
    () => {};
}

/// What generated code calls: the Python semantics of translated members, Django's write-time
/// values and the bookkeeping of a delete. Not part of the documented API; within a minor version
/// (0.3.x) everything here that code generated by that minor version uses stays as it is.
#[doc(hidden)]
pub mod __private {
    pub use crate::pyfmt::py_float;
    pub use crate::pyops::{PyDivMod, py_floordiv, py_mod, py_strip};
    pub use crate::secret::{SecretDebug, secret_absent, secret_hidden};
    #[cfg(feature = "seaorm")]
    pub use crate::write::{
        CollectFuture, Deletion, WriteFuture, any_of, now, time_now, today, uuid4,
    };
}
