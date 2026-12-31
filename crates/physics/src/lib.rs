//! The virtual speed model: how fast the bike goes for a given power on a
//! given gradient (spec 7).
//!
//! The model is the usual balance of forces on a bicycle:
//!
//! ```text
//! drive force   = power × drivetrain efficiency ÷ speed
//! gravity       = mass × g × sin(slope angle)
//! rolling       = mass × g × cos(slope angle) × rolling resistance coefficient
//! aerodynamic   = ½ × air density × CdA × speed²
//!
//! acceleration  = (drive force − gravity − rolling − aerodynamic) ÷ mass
//! ```
//!
//! Everything is in SI units. Gradients are ratios (0.05 is a 5% climb).
//!
//! Consequences of the model that callers should know:
//!
//! - On a descent the bike rolls without pedalling, and speeds up until air
//!   resistance balances gravity.
//! - The bike never rolls backwards. On a climb with no power it slows to a
//!   stop and stays there.
//! - There are no brakes, so nothing but [`BikeParams::max_speed_mps`]
//!   limits the speed on a long steep descent.

/// The physical constants of the rider, the bike and the air.
///
/// The defaults are provisional (spec Q-03) and describe a typical rider on
/// a road bike. In the application the masses come from the user's
/// settings.
#[derive(Debug, Clone, PartialEq)]
pub struct BikeParams {
    /// Rider plus bike, in kilograms.
    pub total_mass_kg: f64,
    /// Rolling resistance coefficient (dimensionless).
    pub rolling_resistance: f64,
    /// Drag coefficient times frontal area, in square metres.
    pub drag_area_m2: f64,
    /// Air density, in kilograms per cubic metre.
    pub air_density_kg_m3: f64,
    /// The fraction of the rider's power that reaches the wheel.
    pub drivetrain_efficiency: f64,
    /// Gravitational acceleration, in metres per second squared.
    pub gravity_m_s2: f64,
    /// The speed below which the drive force stops growing, in metres per
    /// second. Power divided by speed is unbounded at a standstill; using
    /// at least this speed in the division keeps the starting force finite.
    pub min_drive_speed_mps: f64,
    /// An optional upper limit on speed, in metres per second. Stands in
    /// for the braking a real rider would do on a long steep descent.
    pub max_speed_mps: Option<f64>,
}

impl Default for BikeParams {
    fn default() -> Self {
        Self {
            // 70 kg rider on a 9 kg bike.
            total_mass_kg: 79.0,
            rolling_resistance: 0.004,
            drag_area_m2: 0.32,
            air_density_kg_m3: 1.225,
            drivetrain_efficiency: 0.975,
            gravity_m_s2: 9.806_65,
            min_drive_speed_mps: 1.0,
            max_speed_mps: Some(100.0 / 3.6),
        }
    }
}

/// The longest time step integrated in one go, in seconds. Longer steps are
/// split up, so the result does not depend on the frame rate.
const MAX_SUBSTEP_S: f64 = 0.05;

impl BikeParams {
    /// The net force along the road at `speed_mps`, in newtons. Positive
    /// accelerates the bike forwards.
    fn net_force_n(&self, speed_mps: f64, power_w: f64, gradient: f64) -> f64 {
        // sin and cos of the slope angle, from the gradient (its tangent).
        let hypotenuse = gradient.hypot(1.0);
        let (sin, cos) = (gradient / hypotenuse, 1.0 / hypotenuse);
        let weight = self.total_mass_kg * self.gravity_m_s2;

        let drive = power_w * self.drivetrain_efficiency / speed_mps.max(self.min_drive_speed_mps);
        let gravity = weight * sin;
        let aerodynamic = 0.5 * self.air_density_kg_m3 * self.drag_area_m2 * speed_mps * speed_mps;
        let rolling = weight * cos * self.rolling_resistance;

        let without_rolling = drive - gravity - aerodynamic;
        if speed_mps > 0.0 {
            without_rolling - rolling
        } else {
            // At a standstill, rolling resistance only holds the bike back;
            // it cannot push it. The bike moves off only if the other
            // forces overcome it, and it never moves off backwards.
            (without_rolling - rolling).max(0.0)
        }
    }

    /// Advances the speed by `dt_s` seconds and returns the new speed, in
    /// metres per second.
    ///
    /// `power_w` is the rider's power; negative and non-finite values count
    /// as zero. `gradient` is a ratio. The result is never negative.
    pub fn step(&self, speed_mps: f64, power_w: f64, gradient: f64, dt_s: f64) -> f64 {
        let power_w = if power_w.is_finite() {
            power_w.max(0.0)
        } else {
            0.0
        };
        let gradient = if gradient.is_finite() { gradient } else { 0.0 };
        let mut speed = if speed_mps.is_finite() {
            speed_mps.max(0.0)
        } else {
            0.0
        };
        if !(dt_s.is_finite() && dt_s > 0.0) {
            return self.limit(speed);
        }

        let substeps = (dt_s / MAX_SUBSTEP_S).ceil().max(1.0);
        let substep_s = dt_s / substeps;
        for _ in 0..substeps as u64 {
            let acceleration = self.net_force_n(speed, power_w, gradient) / self.total_mass_kg;
            speed = (speed + acceleration * substep_s).max(0.0);
        }
        self.limit(speed)
    }

    fn limit(&self, speed_mps: f64) -> f64 {
        match self.max_speed_mps {
            Some(max) => speed_mps.min(max),
            None => speed_mps,
        }
    }

    /// The speed the bike settles at for a constant power and gradient, in
    /// metres per second. Zero if the power cannot keep the bike moving.
    pub fn steady_speed_mps(&self, power_w: f64, gradient: f64) -> f64 {
        // The net force at a given speed falls as the speed rises, so the
        // balance point can be found by bisection.
        let power_w = power_w.max(0.0);
        // Just above zero, to ask whether a moving bike would keep moving.
        let crawl = 1e-6;
        if self.net_force_n(crawl, power_w, gradient) <= 0.0 {
            return 0.0;
        }
        let (mut low, mut high) = (crawl, 200.0);
        for _ in 0..100 {
            let middle = (low + high) / 2.0;
            if self.net_force_n(middle, power_w, gradient) > 0.0 {
                low = middle;
            } else {
                high = middle;
            }
        }
        self.limit(low)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unlimited() -> BikeParams {
        BikeParams {
            max_speed_mps: None,
            ..BikeParams::default()
        }
    }

    /// Runs the model for `seconds` at a fixed power and gradient.
    fn settle(
        params: &BikeParams,
        start_mps: f64,
        power_w: f64,
        gradient: f64,
        seconds: u32,
    ) -> f64 {
        (0..seconds * 10).fold(start_mps, |speed, _| {
            params.step(speed, power_w, gradient, 0.1)
        })
    }

    #[test]
    fn flat_road_speed_is_realistic() {
        // 200 W on the flat is about 33 km/h for a typical road cyclist.
        let kmh = unlimited().steady_speed_mps(200.0, 0.0) * 3.6;
        assert!((31.0..36.0).contains(&kmh), "{kmh} km/h");
    }

    #[test]
    fn stepping_converges_to_the_steady_speed() {
        let params = unlimited();
        for (power, gradient) in [(200.0, 0.0), (250.0, 0.06), (100.0, -0.02), (0.0, -0.05)] {
            let expected = params.steady_speed_mps(power, gradient);
            let from_rest = settle(&params, 0.0, power, gradient, 600);
            let from_fast = settle(&params, 25.0, power, gradient, 600);
            assert!((from_rest - expected).abs() < 0.01, "{power} W, {gradient}");
            assert!((from_fast - expected).abs() < 0.01, "{power} W, {gradient}");
        }
    }

    #[test]
    fn steady_speed_balances_power_and_resistance() {
        let params = unlimited();
        let (power, gradient) = (220.0, 0.03);
        let speed = params.steady_speed_mps(power, gradient);

        // Power at the wheel equals the power lost to gravity, rolling
        // resistance and drag.
        let angle = f64::atan(gradient);
        let weight = params.total_mass_kg * params.gravity_m_s2;
        let resistance = weight * angle.sin()
            + weight * angle.cos() * params.rolling_resistance
            + 0.5 * params.air_density_kg_m3 * params.drag_area_m2 * speed * speed;
        let wheel_power = power * params.drivetrain_efficiency;
        assert!((resistance * speed - wheel_power).abs() < 0.01);
    }

    #[test]
    fn climbing_is_slower_and_descending_is_faster() {
        let params = unlimited();
        let flat = params.steady_speed_mps(200.0, 0.0);
        assert!(params.steady_speed_mps(200.0, 0.05) < flat);
        assert!(params.steady_speed_mps(200.0, -0.05) > flat);
        assert!(params.steady_speed_mps(300.0, 0.0) > flat);
    }

    #[test]
    fn the_bike_rolls_downhill_without_pedalling() {
        let params = unlimited();
        let speed = settle(&params, 0.0, 0.0, -0.05, 300);
        assert!(speed * 3.6 > 40.0, "{} km/h", speed * 3.6);
    }

    #[test]
    fn the_bike_stays_put_on_a_slope_too_gentle_to_roll() {
        // A 0.2% descent does not overcome rolling resistance (0.4%).
        let params = unlimited();
        assert_eq!(settle(&params, 0.0, 0.0, -0.002, 60), 0.0);
        assert_eq!(params.steady_speed_mps(0.0, -0.002), 0.0);
    }

    #[test]
    fn the_bike_stops_on_a_climb_and_never_rolls_back() {
        let params = unlimited();
        let speed = settle(&params, 10.0, 0.0, 0.08, 120);
        assert_eq!(speed, 0.0);
        assert_eq!(params.step(0.0, 0.0, 0.2, 5.0), 0.0);
    }

    #[test]
    fn coasting_on_the_flat_slows_down_gradually() {
        let params = unlimited();
        let after_ten_seconds = settle(&params, 10.0, 0.0, 0.0, 10);
        assert!(after_ten_seconds < 10.0);
        assert!(after_ten_seconds > 5.0, "{after_ten_seconds}");
    }

    #[test]
    fn the_result_does_not_depend_on_the_step_length() {
        let params = unlimited();
        let fine = (0..1000).fold(0.0, |speed, _| params.step(speed, 250.0, 0.02, 0.01));
        let coarse = (0..10).fold(0.0, |speed, _| params.step(speed, 250.0, 0.02, 1.0));
        let single = params.step(0.0, 250.0, 0.02, 10.0);
        assert!((fine - coarse).abs() < 0.05, "{fine} vs {coarse}");
        assert!((fine - single).abs() < 0.05, "{fine} vs {single}");
    }

    #[test]
    fn the_speed_limit_applies() {
        // Without a limit, a 15% descent settles at about 86 km/h.
        let limit = 15.0;
        let params = BikeParams {
            max_speed_mps: Some(limit),
            ..BikeParams::default()
        };
        assert!(unlimited().steady_speed_mps(0.0, -0.15) > limit);
        assert_eq!(settle(&params, 0.0, 0.0, -0.15, 600), limit);
        assert_eq!(params.steady_speed_mps(0.0, -0.15), limit);
    }

    #[test]
    fn unusable_inputs_are_harmless() {
        let params = unlimited();
        assert_eq!(params.step(5.0, 100.0, 0.0, 0.0), 5.0);
        assert_eq!(params.step(5.0, 100.0, 0.0, -1.0), 5.0);
        assert_eq!(params.step(5.0, 100.0, 0.0, f64::NAN), 5.0);
        assert_eq!(params.step(f64::NAN, 0.0, 0.0, 1.0), 0.0);
        // Negative and non-finite power count as no power.
        let coasting = params.step(5.0, 0.0, 0.0, 1.0);
        assert_eq!(params.step(5.0, -50.0, 0.0, 1.0), coasting);
        assert_eq!(params.step(5.0, f64::NAN, 0.0, 1.0), coasting);
        assert_eq!(params.step(5.0, 0.0, f64::NAN, 1.0), coasting);
    }
}
