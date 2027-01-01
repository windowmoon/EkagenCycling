//! Loads the synthetic route files in `tests/data` from disk.

use std::path::PathBuf;

use ekagen_route::{ElevationSource, NormalizeSettings, Route, load};

fn load_data(name: &str) -> Route {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join(name);
    load(&path, &NormalizeSettings::default()).expect("the test file loads")
}

#[test]
fn loads_a_gpx_track_with_elevation() {
    let route = load_data("hill-loop.gpx");

    assert_eq!(route.name(), Some("Synthetic hill loop"));
    assert_eq!(route.elevation_source(), ElevationSource::File);
    assert!(
        (route.length_m() - 4000.0).abs() < 10.0,
        "{}",
        route.length_m()
    );
    // One climb from 100 m to 160 m.
    assert!(
        (route.total_ascent_m() - 60.0).abs() < 0.5,
        "{}",
        route.total_ascent_m()
    );
    let halfway = route.at(route.length_m() / 2.0);
    assert!((halfway.elevation_m - 160.0).abs() < 0.5);
    // Steepest a quarter of the way round: 30 m × 2π / 4000 m = 4.7%.
    let quarter = route.at(route.length_m() / 4.0);
    assert!(
        (quarter.gradient - 0.0471).abs() < 0.001,
        "{}",
        quarter.gradient
    );
    let three_quarters = route.at(route.length_m() * 0.75);
    assert!((three_quarters.gradient + 0.0471).abs() < 0.001);
    // A loop ends where it starts.
    let (start, end) = (route.at(0.0), route.at(route.length_m()));
    assert!(ekagen_geo::distance_m(start.position, end.position) < 1.0);
}

#[test]
fn loads_a_fit_course() {
    let route = load_data("hill-loop.fit");

    assert_eq!(route.name(), Some("Synthetic hill loop (FIT)"));
    assert_eq!(route.elevation_source(), ElevationSource::File);
    assert!(
        (route.length_m() - 4000.0).abs() < 10.0,
        "{}",
        route.length_m()
    );
    // The same hill as the GPX file: 100 m at the start, 160 m halfway.
    assert!(
        (route.total_ascent_m() - 60.0).abs() < 0.5,
        "{}",
        route.total_ascent_m()
    );
    assert!((route.at(0.0).elevation_m - 100.0).abs() < 0.5);
    let halfway = route.at(route.length_m() / 2.0);
    assert!((halfway.elevation_m - 160.0).abs() < 0.5);
    let quarter = route.at(route.length_m() / 4.0);
    // FIT stores altitude in steps of 0.2 m, so the gradient is a little
    // less exact than from the GPX file.
    assert!(
        (quarter.gradient - 0.0471).abs() < 0.003,
        "{}",
        quarter.gradient
    );
    let start = route.at(0.0).position;
    assert!((start.lat_deg() - 35.0).abs() < 1e-4 && (start.lon_deg() - 135.0).abs() < 1e-4);
}

#[test]
fn loads_a_gpx_route_without_elevation() {
    let route = load_data("no-elevation.gpx");

    assert_eq!(route.name(), Some("Synthetic flat loop"));
    assert_eq!(route.elevation_source(), ElevationSource::Missing);
    assert!(
        (route.length_m() - 2000.0).abs() < 10.0,
        "{}",
        route.length_m()
    );
    assert_eq!(route.total_ascent_m(), 0.0);
}

#[test]
fn loads_a_tcx_course_from_a_non_ascii_path() {
    let route = load_data("南半球の周回.tcx");

    assert_eq!(route.name(), Some("Synthetic southern loop"));
    assert_eq!(route.elevation_source(), ElevationSource::File);
    assert!(
        (route.length_m() - 3000.0).abs() < 10.0,
        "{}",
        route.length_m()
    );
    // Two bumps of 20 m each way: 20 up, 40 down, 40 up, 20 down... the
    // climbing adds up to 80 m.
    assert!(
        (route.total_ascent_m() - 80.0).abs() < 1.0,
        "{}",
        route.total_ascent_m()
    );
    let start = route.at(0.0).position;
    assert!(start.lat_deg() < 0.0 && start.lon_deg() < 0.0);
}

#[test]
fn a_missing_file_is_an_io_error() {
    let result = load(
        &PathBuf::from("no-such-folder").join("no-such-file.gpx"),
        &NormalizeSettings::default(),
    );
    assert!(matches!(result, Err(ekagen_route::RouteError::Io { .. })));
}
