//! Where downloaded data is kept, and the catalogue of what is there.
//!
//! The application and the data tool share one data folder and must lay
//! files out identically, so both go through this crate (spec 4.5.3, D-33).
//!
//! ```text
//! <data folder>/
//! ├── manifest.json            the catalogue
//! ├── elevation/               elevation tiles, such as N38E140.hgt
//! └── osm/
//!     ├── geofabrik-index.json a copy of the provider's list of regions
//!     ├── regions/             region files as downloaded, such as tohoku.osm.pbf
//!     └── areas/               the map data cut out for each route
//! ```
//!
//! Generated worlds and the data tool's files will be added here as later
//! milestones need them.
//!
//! Not handled yet: the application and the data tool running at the same
//! time. Until the data tool exists there is only one writer.

mod manifest;

use std::io::Write;
use std::path::{Path, PathBuf};

use ekagen_terrain::{TileId, TileStore};

pub use manifest::{ElevationEntry, ElevationStatus, Manifest, ManifestError, RegionEntry};

/// The name of the catalogue file.
pub const MANIFEST_FILE_NAME: &str = "manifest.json";

/// The data folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataStore {
    root: PathBuf,
}

impl DataStore {
    /// A data store rooted at `root`. Nothing is created until something is
    /// written.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The data folder itself.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder elevation tiles are kept in.
    pub fn elevation_dir(&self) -> PathBuf {
        self.root.join("elevation")
    }

    /// The path of one elevation tile's file.
    pub fn elevation_tile_path(&self, tile: TileId) -> PathBuf {
        TileStore::tile_path(&self.elevation_dir(), tile)
    }

    /// The folder region files of map data are kept in, as downloaded.
    pub fn regions_dir(&self) -> PathBuf {
        self.root.join("osm").join("regions")
    }

    /// The folder the map data cut out for each route is kept in.
    pub fn areas_dir(&self) -> PathBuf {
        self.root.join("osm").join("areas")
    }

    /// The path of the saved copy of the provider's list of regions.
    pub fn region_index_path(&self) -> PathBuf {
        self.root.join("osm").join("geofabrik-index.json")
    }

    /// The path of the catalogue.
    pub fn manifest_path(&self) -> PathBuf {
        self.root.join(MANIFEST_FILE_NAME)
    }

    /// Reads the catalogue. A missing catalogue is an empty one.
    pub fn load_manifest(&self) -> Result<Manifest, ManifestError> {
        Manifest::load(&self.manifest_path())
    }

    /// Writes the catalogue.
    pub fn save_manifest(&self, manifest: &Manifest) -> Result<(), ManifestError> {
        manifest.save(&self.manifest_path())
    }

    /// Writes an elevation tile's uncompressed contents to its place.
    pub fn write_elevation_tile(&self, tile: TileId, hgt_bytes: &[u8]) -> std::io::Result<()> {
        write_atomically(&self.elevation_tile_path(tile), hgt_bytes)
    }
}

/// Writes `bytes` to `path` so that a reader never sees a partial file.
///
/// The data goes to a temporary file next to the target, which is renamed
/// into place once it is complete. If the write is interrupted, the target
/// is left as it was (spec 4.5.3).
pub fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "the path has no parent")
    })?;
    std::fs::create_dir_all(parent)?;

    let mut temp_name = path
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the path has no file name",
            )
        })?
        .to_owned();
    temp_name.push(format!(".{}.tmp", std::process::id()));
    let temp_path = parent.join(temp_name);

    let result = (|| {
        let mut file = std::fs::File::create(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&temp_path, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::path::PathBuf;

    /// A folder under the system temp directory that is removed on drop.
    pub struct TempDir(pub PathBuf);

    impl TempDir {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "ekagen-datastore-test-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::TempDir;
    use super::*;

    fn tile(lat: i16, lon: i16) -> TileId {
        TileId::from_corner(lat, lon).expect("a valid tile")
    }

    #[test]
    fn files_are_laid_out_as_documented() {
        let store = DataStore::new("data");
        assert_eq!(
            store.manifest_path(),
            Path::new("data").join("manifest.json")
        );
        assert_eq!(
            store.elevation_tile_path(tile(38, 140)),
            Path::new("data").join("elevation").join("N38E140.hgt")
        );
    }

    #[test]
    fn writing_creates_folders_and_leaves_no_temporary_files() {
        let temp = TempDir::new("write");
        let store = DataStore::new(temp.0.join("日本語のフォルダー"));

        store
            .write_elevation_tile(tile(-34, 151), b"contents")
            .expect("the tile can be written");

        let path = store.elevation_tile_path(tile(-34, 151));
        assert_eq!(std::fs::read(&path).expect("the tile exists"), b"contents");
        let names: Vec<_> = std::fs::read_dir(store.elevation_dir())
            .expect("the folder exists")
            .map(|entry| entry.expect("a readable entry").file_name())
            .collect();
        assert_eq!(names, ["S34E151.hgt"]);
    }

    #[test]
    fn writing_replaces_an_existing_file() {
        let temp = TempDir::new("replace");
        let path = temp.0.join("file.bin");
        write_atomically(&path, b"old").expect("the first write succeeds");
        write_atomically(&path, b"new").expect("the second write succeeds");
        assert_eq!(std::fs::read(&path).expect("the file exists"), b"new");
    }
}
