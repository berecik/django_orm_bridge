//! The plain crates' types generated code names for Django's field types, never SeaORM's.

/// `DateTimeField` (with `USE_TZ = True`).
pub type DateTime = chrono::DateTime<chrono::FixedOffset>;
/// `DateField`.
pub type Date = chrono::NaiveDate;
/// `TimeField`.
pub type Time = chrono::NaiveTime;
/// `DecimalField`.
pub type Decimal = rust_decimal::Decimal;
/// `UUIDField`.
pub type Uuid = uuid::Uuid;
/// `JSONField`.
pub type Json = serde_json::Value;
/// `GenericIPAddressField`; its JSON form is the address alone, through [`crate::serde_ip`].
pub type IpNetwork = ipnetwork::IpNetwork;
