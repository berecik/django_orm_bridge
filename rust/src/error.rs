/// Errors raised by the bridge's runtime support.
#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    /// Bytes read from the database are not a valid EWKB geometry.
    #[error("invalid EWKB geometry: {0}")]
    InvalidEwkb(#[from] geozero::error::GeozeroError),
}
