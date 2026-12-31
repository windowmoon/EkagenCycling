//! Elevation tiles in a folder on disk.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ekagen_geo::LatLon;

use crate::{ElevationSource, Tile, TileId};

/// Elevation from the tiles in a folder.
///
/// Tiles are uncompressed `.hgt` files named after the tile, such as
/// `N38E140.hgt`. Each is read the first time a position inside it is asked
/// for and then kept in memory (about 26 MB per tile). A tile that is
/// missing or unreadable counts as "no data", and is not looked for again.
pub struct TileStore {
    dir: PathBuf,
    /// `None` records a tile that could not be loaded.
    loaded: Mutex<HashMap<TileId, Option<Arc<Tile>>>>,
}

impl TileStore {
    /// A store reading from `dir`. Nothing is read until it is needed.
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            loaded: Mutex::new(HashMap::new()),
        }
    }

    /// The path a tile's file has in a store rooted at `dir`.
    pub fn tile_path(dir: &Path, tile: TileId) -> PathBuf {
        dir.join(format!("{}.hgt", tile.name()))
    }

    /// Whether the tile's file exists in the store's folder.
    pub fn has_file(&self, tile: TileId) -> bool {
        Self::tile_path(&self.dir, tile).is_file()
    }

    fn tile(&self, id: TileId) -> Option<Arc<Tile>> {
        let mut loaded = self
            .loaded
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loaded
            .entry(id)
            .or_insert_with(|| {
                let bytes = std::fs::read(Self::tile_path(&self.dir, id)).ok()?;
                Tile::from_hgt_bytes(id, &bytes).ok().map(Arc::new)
            })
            .clone()
    }
}

impl ElevationSource for TileStore {
    fn elevation_m(&self, position: LatLon) -> Option<f64> {
        self.tile(TileId::containing(position))?
            .elevation_m(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tile::TILE_FILE_BYTES;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    /// A folder under the system temp directory that is removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("ekagen-terrain-test-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("the temp folder can be created");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Writes a tile that is `elevation` metres everywhere.
    fn write_flat_tile(dir: &Path, tile: TileId, elevation: i16) {
        let bytes: Vec<u8> = elevation
            .to_be_bytes()
            .iter()
            .copied()
            .cycle()
            .take(TILE_FILE_BYTES)
            .collect();
        std::fs::write(TileStore::tile_path(dir, tile), bytes).expect("the tile can be written");
    }

    #[test]
    fn reads_the_tile_that_contains_the_position() {
        let temp = TempDir::new("read");
        write_flat_tile(&temp.0, TileId::containing(p(38.5, 140.5)), 321);
        write_flat_tile(&temp.0, TileId::containing(p(-33.5, -70.5)), 1500);
        let store = TileStore::new(&temp.0);

        assert_eq!(store.elevation_m(p(38.26, 140.87)), Some(321.0));
        assert_eq!(store.elevation_m(p(-33.4, -70.6)), Some(1500.0));
        assert!(store.has_file(TileId::containing(p(38.5, 140.5))));
    }

    #[test]
    fn missing_tiles_have_no_elevation() {
        let temp = TempDir::new("missing");
        let store = TileStore::new(&temp.0);

        assert_eq!(store.elevation_m(p(10.5, 10.5)), None);
        assert!(!store.has_file(TileId::containing(p(10.5, 10.5))));
        // Asking again gives the same answer.
        assert_eq!(store.elevation_m(p(10.5, 10.5)), None);
    }

    #[test]
    fn damaged_tiles_have_no_elevation() {
        let temp = TempDir::new("damaged");
        let tile = TileId::containing(p(1.5, 1.5));
        std::fs::write(TileStore::tile_path(&temp.0, tile), b"too short")
            .expect("the file can be written");
        let store = TileStore::new(&temp.0);

        assert_eq!(store.elevation_m(p(1.5, 1.5)), None);
    }
}
