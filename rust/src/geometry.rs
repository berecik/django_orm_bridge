use geozero::wkb::Ewkb;
use geozero::wkt::Wkt;
use geozero::{CoordDimensions, ToGeo, ToWkb};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::BridgeError;

/// EWKB type-word flag that says an SRID follows the type word.
const EWKB_SRID_FLAG: u32 = 0x2000_0000;

/// A geometry with its spatial reference system id, as PostGIS stores it.
///
/// A PostGIS `geometry` or `geography` value. Always available: WKT in and out, and the JSON form
/// `{"srid": 4326, "wkt": "POINT (19.9354 50.054)"}`. With the `seaorm` feature it is also a
/// SeaORM column type.
///
/// As a column the value travels as EWKB bytes. A column of this type is declared as
/// `#[sea_orm(column_type = "custom(\"geometry\")", select_as = "bytea", save_as = "geometry")]`
/// (`geography` in place of `geometry` for a geography column): PostGIS casts the column to
/// `bytea` (EWKB) on read and the bound `bytea` back to `geometry` or `geography` on write.
/// Geometries are 2D: generated code refuses columns with a Z or M coordinate.
#[derive(Clone, Debug, PartialEq)]
pub struct Geometry {
    /// The spatial reference system id; None when the value carries none.
    pub srid: Option<i32>,
    /// The 2D geometry itself.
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

    /// The WKT of the geometry, as `from_wkt` reads it: `POINT (19.9354 50.054)`.
    pub fn to_wkt(&self) -> String {
        let mut out = String::new();
        write_wkt(&self.geom, &mut out);
        out
    }

    /// The spatial reference system id; 0 (PostGIS's "unknown") when there is none, while the JSON
    /// form writes `"srid": null`.
    pub fn srid(&self) -> i32 {
        self.srid.unwrap_or(0)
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

fn coord(c: &geo_types::Coord<f64>) -> String {
    format!("{} {}", c.x, c.y)
}

/// A member of a multi-geometry: `EMPTY` when it has no coordinates, as WKT writes an empty member.
fn member(c: &[geo_types::Coord<f64>]) -> String {
    if c.is_empty() {
        "EMPTY".to_owned()
    } else {
        format!("({})", coords(c))
    }
}

fn coords<'a>(cs: impl IntoIterator<Item = &'a geo_types::Coord<f64>>) -> String {
    cs.into_iter().map(coord).collect::<Vec<_>>().join(", ")
}

fn polygon(p: &geo_types::Polygon<f64>) -> String {
    if p.exterior().0.is_empty() {
        return "EMPTY".to_owned();
    }
    let rings = std::iter::once(p.exterior()).chain(p.interiors());
    let rings: Vec<_> = rings.map(|r| format!("({})", coords(&r.0))).collect();
    format!("({})", rings.join(", "))
}

/// Writes standard WKT: the type, a space, then the parenthesised coordinates separated by `, `.
fn write_wkt(geom: &geo_types::Geometry<f64>, out: &mut String) {
    use geo_types::Geometry as G;
    let (name, body) = match geom {
        G::Point(p) => ("POINT", Some(format!("({})", coord(&p.0)))),
        G::Line(l) => (
            "LINESTRING",
            Some(format!("({})", coords([&l.start, &l.end]))),
        ),
        G::LineString(l) => (
            "LINESTRING",
            (!l.0.is_empty()).then(|| format!("({})", coords(&l.0))),
        ),
        G::Polygon(p) => ("POLYGON", (!p.exterior().0.is_empty()).then(|| polygon(p))),
        G::Rect(r) => ("POLYGON", Some(polygon(&r.to_polygon()))),
        G::Triangle(t) => ("POLYGON", Some(polygon(&t.to_polygon()))),
        G::MultiPoint(m) => {
            let points: Vec<_> = m.0.iter().map(|p| format!("({})", coord(&p.0))).collect();
            (
                "MULTIPOINT",
                (!points.is_empty()).then(|| format!("({})", points.join(", "))),
            )
        }
        G::MultiLineString(m) => {
            let lines: Vec<_> = m.0.iter().map(|l| member(&l.0)).collect();
            (
                "MULTILINESTRING",
                (!lines.is_empty()).then(|| format!("({})", lines.join(", "))),
            )
        }
        G::MultiPolygon(m) => {
            let polygons: Vec<_> = m.0.iter().map(polygon).collect();
            (
                "MULTIPOLYGON",
                (!polygons.is_empty()).then(|| format!("({})", polygons.join(", "))),
            )
        }
        G::GeometryCollection(c) => {
            out.push_str("GEOMETRYCOLLECTION");
            if c.0.is_empty() {
                out.push_str(" EMPTY");
                return;
            }
            out.push_str(" (");
            for (i, g) in c.0.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_wkt(g, out);
            }
            out.push(')');
            return;
        }
    };
    out.push_str(name);
    match body {
        Some(body) => {
            out.push(' ');
            out.push_str(&body);
        }
        None => out.push_str(" EMPTY"),
    }
}

/// The JSON form of a `Geometry`.
#[derive(Serialize, Deserialize)]
struct GeometryJson {
    srid: Option<i32>,
    wkt: String,
}

impl Serialize for Geometry {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        GeometryJson {
            srid: self.srid,
            wkt: self.to_wkt(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Geometry {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Geometry, D::Error> {
        let json = GeometryJson::deserialize(deserializer)?;
        let geom = Wkt(json.wkt.as_str())
            .to_geo()
            .map_err(serde::de::Error::custom)?;
        Ok(Geometry {
            srid: json.srid,
            geom,
        })
    }
}

#[cfg(feature = "seaorm")]
mod column {
    use sea_orm::sea_query::{ArrayType, ColumnType, Nullable, ValueType, ValueTypeErr};
    use sea_orm::{ColIdx, DbErr, QueryResult, TryGetError, TryGetable, Value};

    use super::Geometry;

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
}
