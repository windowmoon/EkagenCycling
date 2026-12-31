//! The progress of a ride along a route.
//!
//! A [`Ride`] owns a route and moves a position along it as time passes.
//! How fast it moves is decided by a [`Propulsion`]: normally the physics
//! model driven by the rider's power, or a fixed speed for playback without
//! any device (spec 8.7). Everything else about a ride is the same whichever
//! is used.
//!
//! Time is whatever the caller passes to [`Ride::advance`]. Callers must
//! pass real elapsed time, not a per-frame constant, so that a slow frame
//! rate does not slow the ride down (spec 5.9).

use ekagen_physics::BikeParams;
use ekagen_route::{Route, RoutePoint};

/// Decides how the speed changes over a short time.
pub trait Propulsion: Send + Sync {
    /// The speed after `dt_s` seconds, in metres per second.
    ///
    /// `power_w` is the rider's power, or `None` if no reading is
    /// available. `gradient` is a ratio (0.05 is a 5% climb).
    fn speed_after(
        &mut self,
        speed_mps: f64,
        power_w: Option<f64>,
        gradient: f64,
        dt_s: f64,
    ) -> f64;
}

/// Speed from the rider's power through the physics model.
#[derive(Debug, Clone, PartialEq)]
pub struct PowerPropulsion {
    pub params: BikeParams,
}

impl Propulsion for PowerPropulsion {
    fn speed_after(
        &mut self,
        speed_mps: f64,
        power_w: Option<f64>,
        gradient: f64,
        dt_s: f64,
    ) -> f64 {
        // Without a power reading the bike coasts.
        self.params
            .step(speed_mps, power_w.unwrap_or(0.0), gradient, dt_s)
    }
}

/// A fixed speed, whatever the power and gradient.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConstantSpeed {
    pub speed_mps: f64,
}

impl Propulsion for ConstantSpeed {
    fn speed_after(&mut self, _: f64, _: Option<f64>, _: f64, _: f64) -> f64 {
        if self.speed_mps.is_finite() {
            self.speed_mps.max(0.0)
        } else {
            0.0
        }
    }
}

/// The longest stretch of time advanced in one go, in seconds. Longer
/// stretches are split up so that the gradient is re-read along the way.
const MAX_SLICE_S: f64 = 0.1;

/// A ride in progress.
pub struct Ride {
    route: Route,
    propulsion: Box<dyn Propulsion>,
    distance_m: f64,
    speed_mps: f64,
    elapsed_s: f64,
    finished: bool,
}

impl Ride {
    /// Starts a ride at the beginning of `route`, at a standstill.
    pub fn new(route: Route, propulsion: Box<dyn Propulsion>) -> Self {
        Self {
            route,
            propulsion,
            distance_m: 0.0,
            speed_mps: 0.0,
            elapsed_s: 0.0,
            finished: false,
        }
    }

    /// Moves the ride forward by `dt_s` seconds of real time.
    ///
    /// `power_w` is the rider's current power, or `None` if there is no
    /// reading. Does nothing once the end of the route has been reached.
    pub fn advance(&mut self, dt_s: f64, power_w: Option<f64>) {
        if self.finished || !(dt_s.is_finite() && dt_s > 0.0) {
            return;
        }
        let length_m = self.route.length_m();
        let mut remaining_s = dt_s;
        while remaining_s > 0.0 {
            let slice_s = remaining_s.min(MAX_SLICE_S);
            remaining_s -= slice_s;

            let gradient = self.route.at(self.distance_m).gradient;
            let new_speed = self
                .propulsion
                .speed_after(self.speed_mps, power_w, gradient, slice_s);
            // Travel at the average of the old and new speed.
            let travelled_m = (self.speed_mps + new_speed) / 2.0 * slice_s;
            self.speed_mps = new_speed;

            if self.distance_m + travelled_m >= length_m {
                // Count only the part of the slice needed to reach the end.
                let needed_m = length_m - self.distance_m;
                self.elapsed_s += slice_s * (needed_m / travelled_m);
                self.distance_m = length_m;
                self.speed_mps = 0.0;
                self.finished = true;
                return;
            }
            self.distance_m += travelled_m;
            self.elapsed_s += slice_s;
        }
    }

    /// Replaces what drives the ride, keeping the position, the speed and
    /// the clock. Used to change the speed of a constant-speed playback.
    pub fn set_propulsion(&mut self, propulsion: Box<dyn Propulsion>) {
        self.propulsion = propulsion;
    }

    /// Moves the rider to `distance_m` from the start, at a standstill,
    /// without changing the clock. A development aid for looking at a
    /// particular part of a route.
    pub fn jump_to(&mut self, distance_m: f64) {
        if !distance_m.is_finite() {
            return;
        }
        let length_m = self.route.length_m();
        self.distance_m = distance_m.clamp(0.0, length_m);
        self.speed_mps = 0.0;
        self.finished = self.distance_m >= length_m;
    }

    /// The route being ridden.
    pub fn route(&self) -> &Route {
        &self.route
    }

    /// Distance ridden from the start, in metres.
    pub fn distance_m(&self) -> f64 {
        self.distance_m
    }

    /// Distance left to the end, in metres.
    pub fn remaining_m(&self) -> f64 {
        (self.route.length_m() - self.distance_m).max(0.0)
    }

    /// Current speed, in metres per second.
    pub fn speed_mps(&self) -> f64 {
        self.speed_mps
    }

    /// Time since the start, in seconds. Includes time spent stopped
    /// (spec D-26). Stops counting at the end of the route.
    pub fn elapsed_s(&self) -> f64 {
        self.elapsed_s
    }

    /// Climbing done so far, in metres.
    pub fn ascent_m(&self) -> f64 {
        self.route.ascent_at(self.distance_m)
    }

    /// The route at the current position: location, elevation, gradient and
    /// heading.
    pub fn position(&self) -> RoutePoint {
        self.route.at(self.distance_m)
    }

    /// Whether the end of the route has been reached.
    pub fn is_finished(&self) -> bool {
        self.finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ekagen_geo::LatLon;
    use ekagen_route::{NormalizeSettings, RawPoint, RawRoute, RouteFormat};

    /// A straight route heading north, about `length_m` long, with the
    /// given constant gradient.
    fn route(length_m: f64, gradient: f64) -> Route {
        let count = (length_m / 10.0) as usize + 1;
        let points = (0..count)
            .map(|index| {
                let distance = index as f64 * 10.0;
                RawPoint {
                    position: LatLon::new(38.0 + distance / 111_000.0, 140.0)
                        .expect("valid coordinate"),
                    elevation_m: Some(100.0 + gradient * distance),
                }
            })
            .collect();
        let raw = RawRoute {
            format: RouteFormat::Gpx,
            name: None,
            points,
            elevation_from_terrain: false,
        };
        Route::from_raw(&raw, &NormalizeSettings::default()).expect("a rideable route")
    }

    fn power_ride(route: Route) -> Ride {
        let params = BikeParams {
            max_speed_mps: None,
            ..BikeParams::default()
        };
        Ride::new(route, Box::new(PowerPropulsion { params }))
    }

    #[test]
    fn a_ride_starts_at_rest_at_the_beginning() {
        let ride = power_ride(route(1000.0, 0.0));
        assert_eq!(ride.distance_m(), 0.0);
        assert_eq!(ride.speed_mps(), 0.0);
        assert_eq!(ride.elapsed_s(), 0.0);
        assert!(!ride.is_finished());
    }

    #[test]
    fn power_moves_the_rider_along_the_route() {
        let mut ride = power_ride(route(5000.0, 0.0));
        for _ in 0..600 {
            ride.advance(0.1, Some(200.0));
        }
        // After a minute at 200 W on the flat: up to speed, several hundred
        // metres in.
        assert!((ride.elapsed_s() - 60.0).abs() < 1e-6);
        assert!(
            ride.speed_mps() * 3.6 > 28.0,
            "{} km/h",
            ride.speed_mps() * 3.6
        );
        assert!(
            (350.0..560.0).contains(&ride.distance_m()),
            "{}",
            ride.distance_m()
        );
        assert!((ride.remaining_m() + ride.distance_m() - ride.route().length_m()).abs() < 1e-6);
    }

    #[test]
    fn the_gradient_at_the_rider_follows_the_route() {
        let mut ride = power_ride(route(2000.0, 0.04));
        ride.advance(30.0, Some(250.0));
        // The test route places points with a rounded metres-per-degree
        // figure, so its gradient is 4% only to a few parts in 100,000.
        assert!((ride.position().gradient - 0.04).abs() < 1e-4);
        assert!((ride.ascent_m() - 0.04 * ride.distance_m()).abs() < 0.01);
    }

    #[test]
    fn time_passes_while_stopped() {
        let mut ride = power_ride(route(1000.0, 0.0));
        ride.advance(12.5, None);
        assert_eq!(ride.distance_m(), 0.0);
        assert!((ride.elapsed_s() - 12.5).abs() < 1e-9);
    }

    #[test]
    fn the_ride_ends_at_the_end_of_the_route() {
        let length = 500.0;
        let mut ride = Ride::new(
            route(length, 0.0),
            Box::new(ConstantSpeed { speed_mps: 10.0 }),
        );
        let total = ride.route().length_m();

        ride.advance(1000.0, None);

        assert!(ride.is_finished());
        assert_eq!(ride.distance_m(), total);
        assert_eq!(ride.remaining_m(), 0.0);
        assert_eq!(ride.speed_mps(), 0.0);
        // The clock stops when the end is reached, not when the call ends.
        // (The first slice averages the standing start with 10 m/s.)
        assert!(
            (ride.elapsed_s() - (total / 10.0 + 0.05)).abs() < 1e-6,
            "{}",
            ride.elapsed_s()
        );

        // Further time changes nothing.
        let elapsed = ride.elapsed_s();
        ride.advance(10.0, Some(300.0));
        assert_eq!(ride.elapsed_s(), elapsed);
        assert_eq!(ride.distance_m(), total);
    }

    #[test]
    fn constant_speed_ignores_power_and_gradient() {
        let mut climb = Ride::new(
            route(3000.0, 0.08),
            Box::new(ConstantSpeed { speed_mps: 8.0 }),
        );
        let mut flat = Ride::new(
            route(3000.0, 0.0),
            Box::new(ConstantSpeed { speed_mps: 8.0 }),
        );
        climb.advance(60.0, None);
        flat.advance(60.0, Some(400.0));
        assert_eq!(climb.speed_mps(), 8.0);
        assert!((climb.distance_m() - flat.distance_m()).abs() < 1e-6);
    }

    #[test]
    fn progress_does_not_depend_on_the_frame_rate() {
        let mut smooth = power_ride(route(5000.0, 0.02));
        let mut choppy = power_ride(route(5000.0, 0.02));
        for _ in 0..6000 {
            smooth.advance(0.01, Some(220.0));
        }
        for _ in 0..30 {
            choppy.advance(2.0, Some(220.0));
        }
        assert!((smooth.elapsed_s() - choppy.elapsed_s()).abs() < 1e-6);
        assert!(
            (smooth.distance_m() - choppy.distance_m()).abs() < 1.0,
            "{} vs {}",
            smooth.distance_m(),
            choppy.distance_m()
        );
    }

    #[test]
    fn the_propulsion_can_be_replaced_mid_ride() {
        let mut ride = Ride::new(
            route(5000.0, 0.0),
            Box::new(ConstantSpeed { speed_mps: 5.0 }),
        );
        ride.advance(10.0, None);
        let before = ride.distance_m();

        ride.set_propulsion(Box::new(ConstantSpeed { speed_mps: 10.0 }));
        ride.advance(10.0, None);

        assert_eq!(ride.speed_mps(), 10.0);
        assert!((ride.elapsed_s() - 20.0).abs() < 1e-9);
        // The first slice after the change averages the old and new speed.
        assert!((ride.distance_m() - before - 100.0).abs() < 0.5);
    }

    #[test]
    fn jumping_moves_the_rider_without_moving_the_clock() {
        let mut ride = power_ride(route(5000.0, 0.0));
        ride.advance(5.0, Some(200.0));
        let elapsed = ride.elapsed_s();

        ride.jump_to(3000.0);
        assert_eq!(ride.distance_m(), 3000.0);
        assert_eq!(ride.speed_mps(), 0.0);
        assert_eq!(ride.elapsed_s(), elapsed);
        assert!(!ride.is_finished());

        ride.jump_to(1e9);
        assert!(ride.is_finished());
        ride.jump_to(f64::NAN);
        assert_eq!(ride.distance_m(), ride.route().length_m());
    }

    #[test]
    fn unusable_time_steps_are_ignored() {
        let mut ride = power_ride(route(1000.0, 0.0));
        ride.advance(0.0, Some(200.0));
        ride.advance(-1.0, Some(200.0));
        ride.advance(f64::NAN, Some(200.0));
        assert_eq!(ride.elapsed_s(), 0.0);
        assert_eq!(ride.distance_m(), 0.0);
    }
}
