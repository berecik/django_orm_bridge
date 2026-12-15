//! The JSON form of an IP address column, for `#[serde(with = "django_orm_bridge::serde_ip")]`:
//! the address alone, as Django holds a `GenericIPAddressField` (`192.168.0.1`), where
//! `IpNetwork` itself writes `192.168.0.1/32`. A network that is not a single host keeps its
//! prefix. Reads either form.

use std::str::FromStr;

use ipnetwork::IpNetwork;
use serde::{Deserialize, Deserializer, Serializer};

fn text(network: &IpNetwork) -> String {
    let host = match network {
        IpNetwork::V4(_) => 32,
        IpNetwork::V6(_) => 128,
    };
    if network.prefix() == host {
        network.ip().to_string()
    } else {
        network.to_string()
    }
}

/// Writes the address alone (with its prefix when it is a network).
pub fn serialize<S: Serializer>(network: &IpNetwork, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&text(network))
}

/// Reads an address, with or without a prefix.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<IpNetwork, D::Error> {
    let text = String::deserialize(deserializer)?;
    IpNetwork::from_str(&text).map_err(serde::de::Error::custom)
}

/// The same for a nullable column: `null` for `None`.
pub mod option {
    use super::*;

    /// Writes the address, or `null`.
    pub fn serialize<S: Serializer>(
        network: &Option<IpNetwork>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match network {
            Some(network) => super::serialize(network, serializer),
            None => serializer.serialize_none(),
        }
    }

    /// Reads an address or `null`.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<IpNetwork>, D::Error> {
        Option::<String>::deserialize(deserializer)?
            .map(|text| IpNetwork::from_str(&text).map_err(serde::de::Error::custom))
            .transpose()
    }
}
