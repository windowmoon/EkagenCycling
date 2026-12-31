//! Rides a route file from start to finish: route loading, the physics
//! model and ride progress working together.

use std::path::PathBuf;

use ekagen_physics::BikeParams;
use ekagen_ride::{ConstantSpeed, PowerPropulsion, Ride};
use ekagen_route::{NormalizeSettings, load};

fn hill_loop() -> ekagen_route::Route {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("route")
        .join("tests")
        .join("data")
        .join("hill-loop.gpx");
    load(&path, &NormalizeSettings::default()).expect("the test file loads")
}

#[test]
fn rides_the_hill_loop_at_constant_power() {
    let propulsion = PowerPropulsion {
        params: BikeParams::default(),
    };
    let mut ride = Ride::new(hill_loop(), Box::new(propulsion));

    let mut slowest_climbing_mps = f64::MAX;
    let mut fastest_mps: f64 = 0.0;
    let mut steepest: f64 = 0.0;
    // 60 frames per second, for at most half an hour.
    for _ in 0..60 * 1800 {
        ride.advance(1.0 / 60.0, Some(200.0));
        if ride.is_finished() {
            break;
        }
        let gradient = ride.position().gradient;
        steepest = steepest.max(gradient);
        fastest_mps = fastest_mps.max(ride.speed_mps());
        if gradient > 0.04 {
            slowest_climbing_mps = slowest_climbing_mps.min(ride.speed_mps());
        }
    }

    assert!(ride.is_finished());
    assert!((ride.distance_m() - 4000.0).abs() < 10.0);
    assert!((ride.ascent_m() - 60.0).abs() < 0.5);
    assert!((steepest - 0.047).abs() < 0.002, "steepest was {steepest}");
    // 200 W: around 15 km/h on the 4.7% climb, much faster going down.
    assert!(
        (11.0..20.0).contains(&(slowest_climbing_mps * 3.6)),
        "{} km/h on the climb",
        slowest_climbing_mps * 3.6
    );
    assert!(
        fastest_mps * 3.6 > 50.0,
        "{} km/h at most",
        fastest_mps * 3.6
    );
    // 4 km with a hill takes somewhere between 6 and 12 minutes.
    assert!(
        (360.0..720.0).contains(&ride.elapsed_s()),
        "took {} s",
        ride.elapsed_s()
    );
}

#[test]
fn plays_the_hill_loop_back_at_constant_speed() {
    let speed_mps = 30.0 / 3.6;
    let mut ride = Ride::new(hill_loop(), Box::new(ConstantSpeed { speed_mps }));
    let length_m = ride.route().length_m();

    for _ in 0..30 * 1800 {
        ride.advance(1.0 / 30.0, None);
    }

    assert!(ride.is_finished());
    assert!((ride.elapsed_s() - length_m / speed_mps).abs() < 0.1);
    assert!((ride.ascent_m() - 60.0).abs() < 0.5);
}
