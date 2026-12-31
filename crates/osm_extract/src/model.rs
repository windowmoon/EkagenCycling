//! The map data kept for a route, and its file format.

use std::fmt;
use std::path::Path;

use ekagen_geo::LatLon;
use serde::{Deserialize, Serialize};

/// The version of the file format. Increase it whenever the types in this
/// module change, or when the extraction keeps different things. Files with
/// another version are extracted again from the region file.
pub const FORMAT_VERSION: u32 = 1;

/// The bytes every file starts with.
const MAGIC: &[u8; 6] = b"EKMAP\n";

/// A position as OpenStreetMap stores it: degrees times ten million, which
/// is about a centimetre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Coord {
    pub lat_e7: i32,
    pub lon_e7: i32,
}

impl Coord {
    pub fn from_degrees(lat_deg: f64, lon_deg: f64) -> Self {
        Self {
            lat_e7: (lat_deg * 1e7).round() as i32,
            lon_e7: (lon_deg * 1e7).round() as i32,
        }
    }

    pub fn lat_deg(self) -> f64 {
        f64::from(self.lat_e7) / 1e7
    }

    pub fn lon_deg(self) -> f64 {
        f64::from(self.lon_e7) / 1e7
    }

    /// The position as a [`LatLon`], or `None` if it is not on Earth.
    pub fn to_latlon(self) -> Option<LatLon> {
        LatLon::new(self.lat_deg(), self.lon_deg()).ok()
    }
}

/// What an area is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AreaKind {
    Forest,
    Farmland,
    Orchard,
    Vineyard,
    Grass,
    Scrub,
    Sand,
    Rock,
    Wetland,
    Glacier,
    Water,
    Residential,
    Commercial,
    Industrial,
    Building,
}

/// What kind of building an area is, as far as the tags say.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BuildingClass {
    House,
    Apartments,
    Shop,
    Office,
    Industrial,
    /// `building=yes` or a value that is not understood.
    Unknown,
}

/// What the tags say about a building.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Building {
    pub class: BuildingClass,
    /// The number of floors above ground (`building:levels`).
    pub levels: Option<f32>,
    /// The height in metres (`height`).
    pub height_m: Option<f32>,
}

/// An area: one or more outer rings, with holes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Area {
    pub kind: AreaKind,
    /// The OpenStreetMap identifier of the way, or the negated identifier
    /// of the relation. Stable across extractions of the same data, so it
    /// can seed anything random about the area.
    pub id: i64,
    /// Closed rings. The first and last position of a ring are the same.
    pub outer: Vec<Vec<Coord>>,
    /// Closed rings cut out of the outer ones.
    pub inner: Vec<Vec<Coord>>,
    /// Details, if the area is a building.
    pub building: Option<Building>,
}

/// How important a road is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RoadClass {
    Motorway,
    Trunk,
    Primary,
    Secondary,
    Tertiary,
    /// `unclassified`, `residential`, `living_street`, `road`.
    Minor,
    Service,
    Track,
    Cycleway,
    /// `path`, `footway`, `pedestrian`, `bridleway`, `steps`.
    Path,
}

/// What a line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LineKind {
    Road(RoadClass),
    Railway,
    River,
    /// `stream`, `canal`, `drain`, `ditch`.
    Stream,
    TreeRow,
}

/// A line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Line {
    pub kind: LineKind,
    /// The OpenStreetMap identifier of the way.
    pub id: i64,
    pub points: Vec<Coord>,
    pub bridge: bool,
    pub tunnel: bool,
    /// The width in metres (`width`), if tagged.
    pub width_m: Option<f32>,
}

/// What a point is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PointKind {
    Tree,
}

/// A point.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Point {
    pub kind: PointKind,
    /// The OpenStreetMap identifier of the node.
    pub id: i64,
    pub position: Coord,
}

/// Everything kept for one route.
///
/// Features are sorted by kind and then by identifier, so that the same
/// input always gives the same file, whatever order the reader's threads
/// happened to finish in.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct MapData {
    pub areas: Vec<Area>,
    pub lines: Vec<Line>,
    pub points: Vec<Point>,
}

/// Why a map data file could not be read or written.
#[derive(Debug)]
pub enum MapDataError {
    Io(std::io::Error),
    /// The file is not a map data file at all.
    NotMapData,
    /// The file was written with another version of the format. It should
    /// be extracted again.
    WrongVersion {
        found: u32,
    },
    /// The file is damaged.
    Corrupt(String),
}

impl fmt::Display for MapDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not access the map data: {error}"),
            Self::NotMapData => write!(f, "the file is not map data"),
            Self::WrongVersion { found } => write!(
                f,
                "the map data has format version {found}, not {FORMAT_VERSION}"
            ),
            Self::Corrupt(message) => write!(f, "the map data is damaged: {message}"),
        }
    }
}

impl std::error::Error for MapDataError {}

impl MapData {
    /// Puts the features in their canonical order.
    pub(crate) fn sort(&mut self) {
        self.areas.sort_by_key(|area| (area.kind as u8, area.id));
        self.lines
            .sort_by_key(|line| (line_order(line.kind), line.id));
        self.points
            .sort_by_key(|point| (point.kind as u8, point.id));
    }

    /// The contents of a map data file.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        let body = postcard::to_stdvec(self).expect("map data is always serializable");
        bytes.extend_from_slice(&body);
        bytes
    }

    /// Reads the contents of a map data file.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, MapDataError> {
        let header = MAGIC.len() + 4;
        if bytes.len() < header || &bytes[..MAGIC.len()] != MAGIC {
            return Err(MapDataError::NotMapData);
        }
        let version = u32::from_le_bytes(
            bytes[MAGIC.len()..header]
                .try_into()
                .expect("four bytes were checked for"),
        );
        if version != FORMAT_VERSION {
            return Err(MapDataError::WrongVersion { found: version });
        }
        postcard::from_bytes(&bytes[header..])
            .map_err(|error| MapDataError::Corrupt(error.to_string()))
    }

    /// Reads a map data file.
    pub fn load(path: &Path) -> Result<Self, MapDataError> {
        Self::from_bytes(&std::fs::read(path).map_err(MapDataError::Io)?)
    }
}

fn line_order(kind: LineKind) -> (u8, u8) {
    match kind {
        LineKind::Road(class) => (0, class as u8),
        LineKind::Railway => (1, 0),
        LineKind::River => (2, 0),
        LineKind::Stream => (3, 0),
        LineKind::TreeRow => (4, 0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MapData {
        let ring = vec![
            Coord::from_degrees(38.0, 140.0),
            Coord::from_degrees(38.0, 140.001),
            Coord::from_degrees(38.001, 140.001),
            Coord::from_degrees(38.0, 140.0),
        ];
        MapData {
            areas: vec![
                Area {
                    kind: AreaKind::Forest,
                    id: -77,
                    outer: vec![ring.clone()],
                    inner: vec![],
                    building: None,
                },
                Area {
                    kind: AreaKind::Building,
                    id: 12,
                    outer: vec![ring.clone()],
                    inner: vec![],
                    building: Some(Building {
                        class: BuildingClass::House,
                        levels: Some(2.0),
                        height_m: None,
                    }),
                },
            ],
            lines: vec![Line {
                kind: LineKind::Road(RoadClass::Tertiary),
                id: 5,
                points: ring.clone(),
                bridge: true,
                tunnel: false,
                width_m: Some(5.5),
            }],
            points: vec![Point {
                kind: PointKind::Tree,
                id: 9,
                position: ring[0],
            }],
        }
    }

    #[test]
    fn coordinates_keep_centimetre_precision() {
        let coord = Coord::from_degrees(-33.856_784_3, 151.215_296_7);
        assert_eq!(coord.lat_e7, -338_567_843);
        assert_eq!(coord.lon_e7, 1_512_152_967);
        assert!((coord.lat_deg() + 33.856_784_3).abs() < 1e-9);
        assert!(coord.to_latlon().is_some());
        assert!(
            Coord {
                lat_e7: 950_000_000,
                lon_e7: 0
            }
            .to_latlon()
            .is_none()
        );
    }

    #[test]
    fn round_trips_through_bytes() {
        let data = sample();
        assert_eq!(MapData::from_bytes(&data.to_bytes()).expect("valid"), data);
    }

    #[test]
    fn rejects_files_that_are_not_map_data() {
        assert!(matches!(
            MapData::from_bytes(b"not a map"),
            Err(MapDataError::NotMapData)
        ));
        assert!(matches!(
            MapData::from_bytes(b""),
            Err(MapDataError::NotMapData)
        ));
    }

    #[test]
    fn reports_another_format_version_so_the_file_can_be_rebuilt() {
        let mut bytes = sample().to_bytes();
        bytes[MAGIC.len()..MAGIC.len() + 4].copy_from_slice(&(FORMAT_VERSION + 1).to_le_bytes());
        assert!(matches!(
            MapData::from_bytes(&bytes),
            Err(MapDataError::WrongVersion { found }) if found == FORMAT_VERSION + 1
        ));
    }

    #[test]
    fn reports_damage() {
        let mut bytes = sample().to_bytes();
        bytes.truncate(bytes.len() - 5);
        assert!(matches!(
            MapData::from_bytes(&bytes),
            Err(MapDataError::Corrupt(_))
        ));
    }

    #[test]
    fn sorting_gives_a_canonical_order() {
        let mut data = sample();
        data.areas.swap(0, 1);
        let mut other = sample();
        data.sort();
        other.sort();
        assert_eq!(data.to_bytes(), other.to_bytes());
        assert_eq!(data.areas[0].kind, AreaKind::Forest);
    }
}
