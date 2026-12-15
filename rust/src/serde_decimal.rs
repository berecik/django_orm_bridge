//! The JSON form of a `DecimalField`, for
//! `#[serde(serialize_with = "django_orm_bridge::serde_decimal::serialize::<PLACES, _>",
//! deserialize_with = "django_orm_bridge::serde_decimal::deserialize")]`: a string at the column's
//! `decimal_places`, as Django writes it (`"0.00"`, `"10.50"`), never a number and never an
//! exponent, whatever features other crates turn on in `rust_decimal`. A value read from the
//! database keeps its scale only when it is not zero (`0.00` comes back as `0`); writing at the
//! column's scale gives Django's text either way. Reading takes a string or a number.

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Visitor};
use serde::{Deserializer, Serializer};

use crate::types::Decimal;

/// The text of a decimal at `places` digits after the point.
pub fn decimal_text(value: &Decimal, places: u32) -> String {
    let mut value = *value;
    value.rescale(places);
    value.to_string()
}

/// Writes the decimal as a string at `PLACES` digits after the point.
pub fn serialize<const PLACES: u32, S: Serializer>(
    value: &Decimal,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&decimal_text(value, PLACES))
}

struct DecimalVisitor;

impl Visitor<'_> for DecimalVisitor {
    type Value = Decimal;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a decimal as a string or a number")
    }

    fn visit_str<E: de::Error>(self, text: &str) -> Result<Decimal, E> {
        Decimal::from_str(text).map_err(E::custom)
    }

    fn visit_i64<E: de::Error>(self, n: i64) -> Result<Decimal, E> {
        Ok(Decimal::from(n))
    }

    fn visit_u64<E: de::Error>(self, n: u64) -> Result<Decimal, E> {
        Ok(Decimal::from(n))
    }

    fn visit_f64<E: de::Error>(self, n: f64) -> Result<Decimal, E> {
        Decimal::try_from(n).map_err(E::custom)
    }
}

/// Reads a decimal from a string or a number.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    deserializer.deserialize_any(DecimalVisitor)
}

/// The same for a nullable column: `null` for `None`.
pub mod option {
    use super::*;

    /// Writes the decimal, or `null`, as `super::serialize` does.
    pub fn serialize<const PLACES: u32, S: Serializer>(
        value: &Option<Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(value) => super::serialize::<PLACES, S>(value, serializer),
            None => serializer.serialize_none(),
        }
    }

    struct OptionVisitor;

    impl<'de> Visitor<'de> for OptionVisitor {
        type Value = Option<Decimal>;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str("a decimal as a string or a number, or null")
        }

        fn visit_none<E: de::Error>(self) -> Result<Option<Decimal>, E> {
            Ok(None)
        }

        fn visit_unit<E: de::Error>(self) -> Result<Option<Decimal>, E> {
            Ok(None)
        }

        fn visit_some<D: Deserializer<'de>>(
            self,
            deserializer: D,
        ) -> Result<Option<Decimal>, D::Error> {
            super::deserialize(deserializer).map(Some)
        }
    }

    /// Reads a decimal or `null`.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Decimal>, D::Error> {
        deserializer.deserialize_option(OptionVisitor)
    }
}
