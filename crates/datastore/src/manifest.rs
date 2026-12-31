//! The catalogue of downloaded data.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use ekagen_terrain::TileId;
use serde::{Deserialize, Serialize};

use crate::write_atomically;

/// The version of the catalogue's format. Increase it when the format
/// changes in a way older versions cannot read.
pub const FORMAT_VERSION: u32 = 1;

/// Why the catalogue could not be read or written.
#[derive(Debug)]
pub enum ManifestError {
    Io(std::io::Error),
    /// The file is not a catalogue this version understands.
    Invalid(String),
    /// The catalogue was written by a newer version of the application.
    TooNew {
        found: u32,
    },
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "could not access the data catalogue: {error}"),
            Self::Invalid(message) => write!(f, "the data catalogue is damaged: {message}"),
            Self::TooNew { found } => write!(
                f,
                "the data catalogue was written by a newer version of the application \
                 (format {found}, this version reads up to {FORMAT_VERSION})"
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

/// What is known about one elevation tile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ElevationStatus {
    /// The tile was downloaded and is in the elevation folder.
    Present,
    /// The provider has no tile here (open sea, for example). Recorded so
    /// that it is not asked for again (spec 4.5.3).
    NoData,
}

/// The catalogue's record of one elevation tile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElevationEntry {
    pub status: ElevationStatus,
    /// The base URL the tile was requested from.
    pub source: String,
    /// When it was fetched, in seconds since the Unix epoch (UTC).
    pub fetched_at_unix_s: u64,
}

/// The catalogue's record of one downloaded region file of map data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionEntry {
    /// The file's name in the regions folder.
    pub file: String,
    /// The URL it was downloaded from.
    pub source: String,
    /// The date of the data, as the server reported it (its
    /// `Last-Modified` header). World generation records this, to tell
    /// when the map data a world was built from has been replaced.
    pub data_date: Option<String>,
    /// The size of the file, in bytes.
    pub bytes: u64,
    /// When it was fetched, in seconds since the Unix epoch (UTC).
    pub fetched_at_unix_s: u64,
}

/// The catalogue.
///
/// Entries are kept in sorted maps so that the file's contents do not
/// depend on the order things happened to be inserted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    format_version: u32,
    /// Elevation tiles, keyed by tile name such as `N38E140`.
    #[serde(default)]
    elevation: BTreeMap<String, ElevationEntry>,
    /// Region files of map data, keyed by region identifier such as
    /// `tohoku`.
    #[serde(default)]
    regions: BTreeMap<String, RegionEntry>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            format_version: FORMAT_VERSION,
            elevation: BTreeMap::new(),
            regions: BTreeMap::new(),
        }
    }
}

impl Manifest {
    /// Reads the catalogue at `path`. A missing file is an empty catalogue.
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default());
            }
            Err(error) => return Err(ManifestError::Io(error)),
        };
        Self::from_json(&text)
    }

    /// Parses a catalogue from JSON text.
    pub fn from_json(text: &str) -> Result<Self, ManifestError> {
        // Check the version before the rest, so that a newer format is
        // reported as such rather than as damage.
        #[derive(Deserialize)]
        struct VersionOnly {
            format_version: u32,
        }
        let version: VersionOnly = serde_json::from_str(text)
            .map_err(|error| ManifestError::Invalid(error.to_string()))?;
        if version.format_version > FORMAT_VERSION {
            return Err(ManifestError::TooNew {
                found: version.format_version,
            });
        }
        serde_json::from_str(text).map_err(|error| ManifestError::Invalid(error.to_string()))
    }

    /// The catalogue as JSON text.
    pub fn to_json(&self) -> String {
        let mut text =
            serde_json::to_string_pretty(self).expect("the catalogue is always serializable");
        text.push('\n');
        text
    }

    /// Writes the catalogue to `path`.
    pub fn save(&self, path: &Path) -> Result<(), ManifestError> {
        write_atomically(path, self.to_json().as_bytes()).map_err(ManifestError::Io)
    }

    /// The record of an elevation tile, if there is one.
    pub fn elevation(&self, tile: TileId) -> Option<&ElevationEntry> {
        self.elevation.get(&tile.name())
    }

    /// Records an elevation tile, replacing any earlier record.
    pub fn set_elevation(&mut self, tile: TileId, entry: ElevationEntry) {
        self.elevation.insert(tile.name(), entry);
    }

    /// The record of a region file, if there is one.
    pub fn region(&self, id: &str) -> Option<&RegionEntry> {
        self.regions.get(id)
    }

    /// Records a region file, replacing any earlier record.
    pub fn set_region(&mut self, id: &str, entry: RegionEntry) {
        self.regions.insert(id.to_owned(), entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn tile(lat: i16, lon: i16) -> TileId {
        TileId::from_corner(lat, lon).expect("a valid tile")
    }

    fn entry(status: ElevationStatus) -> ElevationEntry {
        ElevationEntry {
            status,
            source: "https://example.invalid/skadi".to_owned(),
            fetched_at_unix_s: 1_798_675_200,
        }
    }

    #[test]
    fn a_missing_file_is_an_empty_catalogue() {
        let temp = TempDir::new("missing-manifest");
        let manifest = Manifest::load(&temp.0.join("manifest.json")).expect("no error");
        assert_eq!(manifest, Manifest::default());
        assert_eq!(manifest.elevation(tile(38, 140)), None);
    }

    #[test]
    fn round_trips_through_a_file() {
        let temp = TempDir::new("round-trip");
        let path = temp.0.join("manifest.json");
        let mut manifest = Manifest::default();
        manifest.set_elevation(tile(38, 140), entry(ElevationStatus::Present));
        manifest.set_elevation(tile(-60, -45), entry(ElevationStatus::NoData));

        manifest.save(&path).expect("the catalogue can be written");
        let loaded = Manifest::load(&path).expect("the catalogue can be read");

        assert_eq!(loaded, manifest);
        assert_eq!(
            loaded.elevation(tile(-60, -45)).map(|entry| entry.status),
            Some(ElevationStatus::NoData)
        );
    }

    #[test]
    fn regions_round_trip_and_old_files_without_them_still_load() {
        let mut manifest = Manifest::default();
        manifest.set_region(
            "us/california",
            RegionEntry {
                file: "us__california.osm.pbf".to_owned(),
                source: "https://example.invalid/california-latest.osm.pbf".to_owned(),
                data_date: Some("Thu, 31 Dec 2026 00:33:49 GMT".to_owned()),
                bytes: 1_234_567,
                fetched_at_unix_s: 1_798_675_200,
            },
        );

        let loaded = Manifest::from_json(&manifest.to_json()).expect("valid");
        assert_eq!(loaded, manifest);
        assert_eq!(
            loaded.region("us/california").map(|entry| entry.bytes),
            Some(1_234_567)
        );

        // A catalogue written before regions existed.
        let old = Manifest::from_json(r#"{"format_version": 1, "elevation": {}}"#).expect("valid");
        assert_eq!(old.region("us/california"), None);
    }

    #[test]
    fn the_file_is_stable_and_readable() {
        let mut manifest = Manifest::default();
        // Inserted out of order on purpose.
        manifest.set_elevation(tile(38, 140), entry(ElevationStatus::Present));
        manifest.set_elevation(tile(0, 0), entry(ElevationStatus::NoData));

        let json = manifest.to_json();

        assert!(json.contains("\"format_version\": 1"));
        assert!(json.contains("\"status\": \"no_data\""));
        let first = json.find("N00E000").expect("the tile is listed");
        let second = json.find("N38E140").expect("the tile is listed");
        assert!(first < second, "entries are sorted by name");
    }

    #[test]
    fn a_newer_format_is_reported_as_such() {
        let result = Manifest::from_json(r#"{"format_version": 99, "surprise": true}"#);
        assert!(matches!(result, Err(ManifestError::TooNew { found: 99 })));
    }

    #[test]
    fn damage_is_reported() {
        assert!(matches!(
            Manifest::from_json("not json"),
            Err(ManifestError::Invalid(_))
        ));
        assert!(matches!(
            Manifest::from_json(r#"{"elevation": {}}"#),
            Err(ManifestError::Invalid(_))
        ));
    }
}
