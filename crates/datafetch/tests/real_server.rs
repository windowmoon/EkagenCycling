//! Checks against the real servers.
//!
//! Ignored by default, so that neither CI nor an ordinary `cargo test`
//! contacts a provider (spec 4.5.3). Run them by hand when the transport,
//! its TLS setup or the handling of a provider's files changes:
//!
//! ```sh
//! cargo test -p ekagen_datafetch --test real_server -- --ignored
//! ```

use std::sync::atomic::AtomicBool;

use ekagen_datafetch::{
    FetchSettings, RegionOutcome, TileOutcome, UreqTransport, fetch_elevation_tiles,
    fetch_region_file, fetch_region_index, region_file_size,
};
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

#[test]
#[ignore = "downloads about 7 MB from the real server"]
fn downloads_and_extracts_one_real_region() {
    use ekagen_osm_extract::{AreaKind, Band, LineKind, extract};

    let dir = std::env::temp_dir().join(format!("ekagen-real-region-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = DataStore::new(&dir);
    let transport = UreqTransport::new();
    let settings = FetchSettings::default();

    // The list of regions.
    let index = fetch_region_index(
        &store.region_index_path(),
        &transport,
        &settings,
        std::time::SystemTime::now(),
    )
    .expect("the list of regions can be fetched");
    assert!(index.len() > 400, "only {} regions", index.len());
    let position = |lat, lon| ekagen_geo::LatLon::new(lat, lon).expect("valid coordinate");
    // Sendai is in Tōhoku, not just in Japan.
    let sendai = index
        .smallest_containing(position(38.26, 140.87))
        .expect("covered");
    assert_eq!(sendai.id, "tohoku");

    // Andorra: one of the smallest region files, and mostly mountain
    // forest.
    let andorra_la_vella = position(42.5063, 1.5218);
    let region = index
        .smallest_containing(andorra_la_vella)
        .expect("covered")
        .clone();
    assert_eq!(region.id, "andorra");
    let size = region_file_size(&transport, &region).expect("the server reports a size");
    assert!((1_000_000..50_000_000).contains(&size), "{size} bytes");

    let outcome = fetch_region_file(
        &store,
        &transport,
        &settings,
        &region,
        &|_| {},
        &AtomicBool::new(false),
        &std::thread::sleep,
        0,
    );
    assert_eq!(outcome, RegionOutcome::Downloaded { bytes: size });
    let manifest = store.load_manifest().expect("readable");
    let entry = manifest.region("andorra").expect("recorded");
    assert!(entry.data_date.is_some());

    // A route of about 6 km up the valley from the capital.
    let route = [andorra_la_vella, position(42.5440, 1.5148)];
    let band = Band::new(&route, 500.0, 3000.0);
    let data = extract(&[store.regions_dir().join(&entry.file)], &band, &|_| {})
        .expect("the region file is readable");
    let count = |kind: AreaKind| data.areas.iter().filter(|area| area.kind == kind).count();
    let roads = data
        .lines
        .iter()
        .filter(|line| matches!(line.kind, LineKind::Road(_)))
        .count();
    println!(
        "andorra: {} areas ({} forest, {} buildings, {} water), {} lines ({roads} roads), {} points, {} bytes",
        data.areas.len(),
        count(AreaKind::Forest),
        count(AreaKind::Building),
        count(AreaKind::Water),
        data.lines.len(),
        data.points.len(),
        data.to_bytes().len()
    );
    assert!(count(AreaKind::Forest) > 0, "the valley sides are forested");
    assert!(count(AreaKind::Building) > 100, "the capital has buildings");
    assert!(roads > 50, "the valley has roads");
    // Every ring is closed, and nothing lies far outside the band's box.
    let [south, west, north, east] = band.bounds();
    for area in &data.areas {
        for ring in area.outer.iter().chain(&area.inner) {
            assert_eq!(ring.first(), ring.last());
            assert!(ring.len() >= 4);
            for point in ring {
                assert!(point.lat_deg() >= south - 1e-6 && point.lat_deg() <= north + 1e-6);
                assert!(point.lon_deg() >= west - 1e-6 && point.lon_deg() <= east + 1e-6);
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
}

/// Times the extraction on a region file of realistic size. Not a
/// correctness test: it is here to notice if extraction becomes slow.
#[test]
#[ignore = "downloads about 280 MB from the real server"]
fn times_the_extraction_from_a_large_real_region() {
    use ekagen_osm_extract::{AreaKind, Band, extract};
    use std::time::Instant;

    // Kept between runs, because the download is large.
    let dir = std::env::temp_dir().join("ekagen-real-region-large");
    let store = DataStore::new(&dir);
    let transport = UreqTransport::new();
    let settings = FetchSettings::default();
    let index = fetch_region_index(
        &store.region_index_path(),
        &transport,
        &settings,
        std::time::SystemTime::now(),
    )
    .expect("the list of regions can be fetched");
    let region = index.get("tohoku").expect("listed").clone();
    let file = store.regions_dir().join(region.file_name());
    if !file.is_file() {
        let started = Instant::now();
        let outcome = fetch_region_file(
            &store,
            &transport,
            &settings,
            &region,
            &|_| {},
            &AtomicBool::new(false),
            &std::thread::sleep,
            0,
        );
        assert!(
            matches!(outcome, RegionOutcome::Downloaded { .. }),
            "{outcome:?}"
        );
        println!("downloaded in {:.0} s", started.elapsed().as_secs_f64());
    }

    // About 60 km from Sendai west over the mountains to Yamagata.
    let position = |lat, lon| ekagen_geo::LatLon::new(lat, lon).expect("valid coordinate");
    let route: Vec<_> = (0..=60)
        .map(|step| {
            position(
                38.26 - 0.0002 * f64::from(step),
                140.87 - 0.009 * f64::from(step),
            )
        })
        .collect();
    let started = Instant::now();
    let band = Band::new(&route, 500.0, 4000.0);
    println!("band built in {:.1} s", started.elapsed().as_secs_f64());

    let started = Instant::now();
    let data = extract(&[file], &band, &|progress| {
        println!(
            "  step {} at {:.1} s",
            progress.pass + 1,
            started.elapsed().as_secs_f64()
        );
    })
    .expect("the region file is readable");
    let count = |kind: AreaKind| data.areas.iter().filter(|area| area.kind == kind).count();
    println!(
        "extracted in {:.1} s: {} areas ({} forest, {} farmland, {} water, {} buildings), {} lines, {} points, {:.1} MB",
        started.elapsed().as_secs_f64(),
        data.areas.len(),
        count(AreaKind::Forest),
        count(AreaKind::Farmland),
        count(AreaKind::Water),
        count(AreaKind::Building),
        data.lines.len(),
        data.points.len(),
        data.to_bytes().len() as f64 / 1e6
    );
    assert!(count(AreaKind::Forest) > 0);
}
