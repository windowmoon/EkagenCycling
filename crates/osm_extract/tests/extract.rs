//! Extracts map data from the synthetic region file in `tests/data`.
//!
//! The fixture and what each feature in it is for are described in
//! `tests/data/make_fixture.py`.

use std::path::PathBuf;

use ekagen_geo::LatLon;
use ekagen_osm_extract::{
    AreaKind, Band, BuildingClass, LineKind, MapData, PointKind, RoadClass, extract,
};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join("fixture.osm.pbf")
}

/// The test route: north along 140°E from 38.00 to 38.05.
fn band() -> Band {
    let route = [
        LatLon::new(38.0, 140.0).expect("valid"),
        LatLon::new(38.05, 140.0).expect("valid"),
    ];
    Band::new(&route, 500.0, 3000.0)
}

fn extracted() -> MapData {
    extract(&[fixture()], &band(), &|_| {}).expect("the fixture is readable")
}

fn area(data: &MapData, id: i64) -> &ekagen_osm_extract::Area {
    data.areas
        .iter()
        .find(|area| area.id == id)
        .unwrap_or_else(|| panic!("area {id} was kept"))
}

#[test]
fn keeps_what_is_near_and_drops_what_is_not() {
    let data = extracted();

    let mut area_ids: Vec<i64> = data.areas.iter().map(|area| area.id).collect();
    area_ids.sort_unstable();
    // The forest, the house, the farmland, and the lake (a relation, so
    // its identifier is negated). Not the distant house or forest, nor the
    // car park.
    assert_eq!(area_ids, [-500, 100, 101, 104]);

    let mut line_ids: Vec<i64> = data.lines.iter().map(|line| line.id).collect();
    line_ids.sort_unstable();
    // The nearby street, the primary road and the river. Not the distant
    // street, nor the untagged ways of the lake's outline.
    assert_eq!(line_ids, [300, 302, 303]);

    assert_eq!(data.points.len(), 1, "only the tree beside the route");
    assert_eq!(data.points[0].kind, PointKind::Tree);
}

#[test]
fn features_are_classified_with_their_details() {
    let data = extracted();

    assert_eq!(area(&data, 100).kind, AreaKind::Forest);
    assert_eq!(area(&data, 104).kind, AreaKind::Farmland);
    assert_eq!(area(&data, -500).kind, AreaKind::Water);

    let house = area(&data, 101);
    assert_eq!(house.kind, AreaKind::Building);
    let details = house.building.expect("a building has details");
    assert_eq!(details.class, BuildingClass::House);
    assert_eq!(details.levels, Some(2.0));
    assert!((details.height_m.expect("tagged in feet") - 6.096).abs() < 1e-3);

    let line = |id: i64| data.lines.iter().find(|line| line.id == id).expect("kept");
    assert_eq!(line(300).kind, LineKind::Road(RoadClass::Minor));
    assert_eq!(line(300).width_m, Some(5.5));
    assert!(!line(300).bridge);
    assert_eq!(line(302).kind, LineKind::Road(RoadClass::Primary));
    assert!(line(302).bridge);
    assert_eq!(line(303).kind, LineKind::River);
}

#[test]
fn a_multipolygon_is_assembled_from_its_ways() {
    let data = extracted();
    let lake = area(&data, -500);

    assert_eq!(lake.outer.len(), 1, "two ways joined into one ring");
    let ring = &lake.outer[0];
    assert_eq!(ring.first(), ring.last());
    assert_eq!(ring.len(), 5, "four corners, closed");
    assert_eq!(lake.inner.len(), 1, "the island");
    assert_eq!(lake.inner[0].len(), 5);
}

#[test]
fn an_area_larger_than_the_band_is_cut_to_it() {
    let data = extracted();
    let farmland = area(&data, 104);
    let [south, west, north, east] = band().bounds();

    let ring = &farmland.outer[0];
    assert_eq!(ring.first(), ring.last());
    for point in ring {
        assert!(point.lat_deg() >= south - 1e-6 && point.lat_deg() <= north + 1e-6);
        assert!(point.lon_deg() >= west - 1e-6 && point.lon_deg() <= east + 1e-6);
    }
    // The original is 0.6° across; what is left is the band's box.
    let lats = ring.iter().map(|point| point.lat_deg());
    let span = lats.clone().fold(f64::MIN, f64::max) - lats.fold(f64::MAX, f64::min);
    assert!((span - (north - south)).abs() < 1e-5, "{span}");
}

#[test]
fn extraction_is_repeatable() {
    // The file is read on several threads; the result must not depend on
    // which finishes first.
    let first = extracted().to_bytes();
    for _ in 0..5 {
        assert_eq!(extracted().to_bytes(), first);
    }
}

#[test]
fn reading_the_same_region_twice_does_not_duplicate_features() {
    let once = extracted();
    let twice = extract(&[fixture(), fixture()], &band(), &|_| {}).expect("readable");
    assert_eq!(twice, once);
}

#[test]
fn progress_is_reported_for_each_read_of_each_file() {
    let steps = std::sync::Mutex::new(Vec::new());
    extract(&[fixture(), fixture()], &band(), &|progress| {
        steps
            .lock()
            .expect("not poisoned")
            .push((progress.file, progress.pass));
    })
    .expect("readable");
    assert_eq!(
        *steps.lock().expect("not poisoned"),
        [(0, 0), (0, 1), (0, 2), (1, 0), (1, 1), (1, 2)]
    );
}

#[test]
fn a_missing_file_is_an_error() {
    let result = extract(&[PathBuf::from("no-such-file.osm.pbf")], &band(), &|_| {});
    assert!(result.is_err());
}
