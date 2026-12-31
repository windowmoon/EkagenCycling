//! Simulated input: power, cadence and heart rate set by hand.
//!
//! This stands in for real devices during development and testing, so that
//! the rest of the application can be exercised without a trainer
//! (spec 6.1). It is not meant for end users.

use crate::Readings;

/// Hand-set sensor values.
///
/// Values are kept within plausible ranges, so that holding a key down
/// cannot produce nonsense.
#[derive(Debug, Clone, PartialEq)]
pub struct SimulatedInput {
    power_w: f64,
    cadence_rpm: f64,
    heart_rate_bpm: f64,
}

impl SimulatedInput {
    /// The highest power that can be set, in watts.
    pub const MAX_POWER_W: f64 = 2000.0;
    /// The highest cadence that can be set, in revolutions per minute.
    pub const MAX_CADENCE_RPM: f64 = 200.0;
    /// The range of heart rates that can be set, in beats per minute.
    pub const HEART_RATE_RANGE_BPM: (f64, f64) = (30.0, 220.0);

    /// Starts with the rider at rest: no power, no cadence, and a resting
    /// heart rate.
    pub fn new() -> Self {
        Self {
            power_w: 0.0,
            cadence_rpm: 0.0,
            heart_rate_bpm: 60.0,
        }
    }

    /// Changes the power by `delta_w` watts.
    pub fn adjust_power(&mut self, delta_w: f64) {
        self.set_power(self.power_w + delta_w);
    }

    /// Sets the power, in watts.
    pub fn set_power(&mut self, power_w: f64) {
        if power_w.is_finite() {
            self.power_w = power_w.clamp(0.0, Self::MAX_POWER_W);
        }
    }

    /// Changes the cadence by `delta_rpm` revolutions per minute.
    pub fn adjust_cadence(&mut self, delta_rpm: f64) {
        let cadence = self.cadence_rpm + delta_rpm;
        if cadence.is_finite() {
            self.cadence_rpm = cadence.clamp(0.0, Self::MAX_CADENCE_RPM);
        }
    }

    /// Changes the heart rate by `delta_bpm` beats per minute.
    pub fn adjust_heart_rate(&mut self, delta_bpm: f64) {
        let heart_rate = self.heart_rate_bpm + delta_bpm;
        if heart_rate.is_finite() {
            let (min, max) = Self::HEART_RATE_RANGE_BPM;
            self.heart_rate_bpm = heart_rate.clamp(min, max);
        }
    }

    /// The current values, as a device would report them.
    pub fn readings(&self) -> Readings {
        Readings {
            power_w: Some(self.power_w),
            cadence_rpm: Some(self.cadence_rpm),
            heart_rate_bpm: Some(self.heart_rate_bpm),
            speed_mps: None,
        }
    }
}

impl Default for SimulatedInput {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_at_rest() {
        let readings = SimulatedInput::new().readings();
        assert_eq!(readings.power_w, Some(0.0));
        assert_eq!(readings.cadence_rpm, Some(0.0));
        assert_eq!(readings.heart_rate_bpm, Some(60.0));
        assert_eq!(readings.speed_mps, None);
    }

    #[test]
    fn adjustments_accumulate() {
        let mut input = SimulatedInput::new();
        input.adjust_power(150.0);
        input.adjust_power(-20.0);
        input.adjust_cadence(85.0);
        input.adjust_heart_rate(70.0);
        let readings = input.readings();
        assert_eq!(readings.power_w, Some(130.0));
        assert_eq!(readings.cadence_rpm, Some(85.0));
        assert_eq!(readings.heart_rate_bpm, Some(130.0));
    }

    #[test]
    fn values_stay_within_range() {
        let mut input = SimulatedInput::new();
        input.adjust_power(-500.0);
        input.adjust_cadence(-10.0);
        input.adjust_heart_rate(-500.0);
        assert_eq!(input.readings().power_w, Some(0.0));
        assert_eq!(input.readings().cadence_rpm, Some(0.0));
        assert_eq!(input.readings().heart_rate_bpm, Some(30.0));

        input.adjust_power(1e9);
        input.adjust_cadence(1e9);
        input.adjust_heart_rate(1e9);
        assert_eq!(input.readings().power_w, Some(2000.0));
        assert_eq!(input.readings().cadence_rpm, Some(200.0));
        assert_eq!(input.readings().heart_rate_bpm, Some(220.0));
    }

    #[test]
    fn unusable_values_are_ignored() {
        let mut input = SimulatedInput::new();
        input.set_power(180.0);
        input.set_power(f64::NAN);
        input.adjust_power(f64::INFINITY);
        assert_eq!(input.readings().power_w, Some(180.0));
    }
}
