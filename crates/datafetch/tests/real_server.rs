//! A check against the real elevation server.
//!
//! Ignored by default, so that neither CI nor an ordinary `cargo test`
//! contacts the provider (spec 4.5.3). Run it by hand when the transport or
//! its TLS setup changes:
//!
//! ```sh
//! cargo test -p ekagen_datafetch --test real_server -- --ignored
//! ```

use std::sync::atomic::AtomicBool;

use ekagen_datafetch::{FetchSettings, TileOutcome, UreqTransport, fetch_elevation_tiles};
use ekagen_datastore::DataStore;
use ekagen_terrain::{ElevationSource, TileId, TileStore};

#[test]
#[ignore = "downloads about 14 MB from the real server"]
fn downloads_and_reads_one_real_tile() {
    let dir = std::env::temp_dir().join(format!("ekagen-real-server-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = DataStore::new(&dir);
    // The tile around Sendai, Japan, which the specification describes.
    let tile = TileId::from_corner(38, 140).expect("a valid tile");

    let report = fetch_elevation_tiles(
        &store,
        &UreqTransport::new(),
        &FetchSettings::default(),
        &[tile],
        &|_| {},
        &AtomicBool::new(false),
        &std::thread::sleep,
        0,
    );

    assert_eq!(report.outcomes, [(tile, TileOutcome::Downloaded)]);
    // Mount Zao's summit area is above 1500 m; Sendai Bay is not.
    let tiles = TileStore::new(store.elevation_dir());
    let position = |lat, lon| ekagen_geo::LatLon::new(lat, lon).expect("valid coordinate");
    let zao = tiles
        .elevation_m(position(38.1436, 140.4403))
        .expect("inside the tile");
    let bay = tiles
        .elevation_m(position(38.2, 140.99))
        .expect("inside the tile");
    assert!(zao > 1500.0, "Zao was {zao} m");
    assert!(bay < 50.0, "the bay was {bay} m");

    let _ = std::fs::remove_dir_all(&dir);
}
