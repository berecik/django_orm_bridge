//! A PostGIS `geometry` or `geography` value usable as a SeaORM column type.
//!
//! The value travels as EWKB bytes. A column of this type is declared as
//! `#[sea_orm(column_type = "custom(\"geometry\")", select_as = "bytea", save_as = "geometry")]`
//! (`geography` in place of `geometry` for a geography column): PostGIS casts the column to
//! `bytea` (EWKB) on read and the bound `bytea` back to `geometry` or `geography` on write.
//! Geometries are 2D: generated code refuses columns with a Z or M coordinate.

use geozero::wkb::Ewkb;
use geozero::wkt::Wkt;
use geozero::{CoordDimensions, ToGeo, ToWkb};
use sea_orm::sea_query::{ArrayType, ColumnType, Nullable, ValueType, ValueTypeErr};
use sea_orm::{ColIdx, DbErr, QueryResult, TryGetError, TryGetable, Value};

use crate::BridgeError;

/// EWKB type-word flag that says an SRID follows the type word.
const EWKB_SRID_FLAG: u32 = 0x2000_0000;

/// A geometry with its spatial reference system id, as PostGIS stores it.
#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    pub srid: Option<i32>,
    pub geom: geo_types::Geometry<f64>,
}

impl Geometry {
    /// A 2D point in the given spatial reference system.
    pub fn point(x: f64, y: f64, srid: i32) -> Geometry {
        Geometry {
            srid: Some(srid),
            geom: geo_types::Point::new(x, y).into(),
        }
    }

    /// A 2D geometry of any kind from its WKT, in the given spatial reference system.
    pub fn from_wkt(wkt: &str, srid: i32) -> Result<Geometry, BridgeError> {
        Ok(Geometry {
            srid: Some(srid),
            geom: Wkt(wkt).to_geo().map_err(BridgeError::InvalidWkt)?,
        })
    }

    /// The x coordinate, when this geometry is a point.
    pub fn x(&self) -> Option<f64> {
        match &self.geom {
            geo_types::Geometry::Point(point) => Some(point.x()),
            _ => None,
        }
    }

    /// The y coordinate, when this geometry is a point.
    pub fn y(&self) -> Option<f64> {
        match &self.geom {
            geo_types::Geometry::Point(point) => Some(point.y()),
            _ => None,
        }
    }

    /// Decodes PostGIS EWKB (what `geometry::bytea` returns).
    pub fn from_ewkb(bytes: &[u8]) -> Result<Geometry, BridgeError> {
        let geom = Ewkb(bytes).to_geo()?;
        Ok(Geometry {
            srid: ewkb_srid(bytes),
            geom,
        })
    }

    /// Encodes as 2D EWKB, carrying the SRID when there is one.
    pub fn to_ewkb(&self) -> Result<Vec<u8>, BridgeError> {
        Ok(self.geom.to_ewkb(CoordDimensions::xy(), self.srid)?)
    }
}

/// Reads the SRID from an EWKB header; `None` when the header carries none.
fn ewkb_srid(bytes: &[u8]) -> Option<i32> {
    let little_endian = *bytes.first()? != 0;
    let word = |at: usize| -> Option<[u8; 4]> { bytes.get(at..at + 4)?.try_into().ok() };
    let (type_word, srid) = if little_endian {
        (u32::from_le_bytes(word(1)?), i32::from_le_bytes(word(5)?))
    } else {
        (u32::from_be_bytes(word(1)?), i32::from_be_bytes(word(5)?))
    };
    (type_word & EWKB_SRID_FLAG != 0).then_some(srid)
}

impl From<Geometry> for Value {
    fn from(geometry: Geometry) -> Value {
        let ewkb = geometry
            .to_ewkb()
            .expect("writing a geo-types geometry to an in-memory EWKB buffer cannot fail");
        Value::Bytes(Some(Box::new(ewkb)))
    }
}

impl Nullable for Geometry {
    fn null() -> Value {
        Value::Bytes(None)
    }
}

impl ValueType for Geometry {
    fn try_from(value: Value) -> Result<Geometry, ValueTypeErr> {
        match value {
            Value::Bytes(Some(bytes)) => Geometry::from_ewkb(&bytes).map_err(|_| ValueTypeErr),
            _ => Err(ValueTypeErr),
        }
    }

    fn type_name() -> String {
        "Geometry".to_owned()
    }

    fn array_type() -> ArrayType {
        ArrayType::Bytes
    }

    fn column_type() -> ColumnType {
        ColumnType::custom("geometry")
    }
}

impl TryGetable for Geometry {
    fn try_get_by<I: ColIdx>(res: &QueryResult, index: I) -> Result<Geometry, TryGetError> {
        let bytes = Vec::<u8>::try_get_by(res, index)?;
        Geometry::from_ewkb(&bytes).map_err(|e| TryGetError::DbErr(DbErr::Type(e.to_string())))
    }
}
