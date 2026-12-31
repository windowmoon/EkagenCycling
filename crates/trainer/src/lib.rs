//! Communication with trainers and sensors.
//!
//! This crate does not depend on Bevy. Bluetooth runs on its own thread with
//! its own Tokio runtime and talks to the rest of the application through
//! channels.
//!
//! What exists so far:
//!
//! - [`Readings`]: the values the application takes from devices.
//! - [`simulated`]: hand-set values for development without a device.
//! - [`probe`]: a diagnostic that checks whether Bluetooth can be used at
//!   all on the machine.
//!
//! Real devices, and the choice of which device supplies which value
//! (spec 6.5), come with milestone M2.

pub mod probe;
pub mod simulated;

/// The values the application takes from devices, at one moment.
///
/// A value is `None` when no device supplies it or its reading has gone
/// stale. `None` is never the same as zero: a rider who stops pedalling has
/// a power of zero, not a missing power (spec 8.3).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Readings {
    /// Power in watts.
    pub power_w: Option<f64>,
    /// Cadence in revolutions per minute.
    pub cadence_rpm: Option<f64>,
    /// Heart rate in beats per minute.
    pub heart_rate_bpm: Option<f64>,
    /// The speed a device reports, in metres per second. Recorded for
    /// diagnosis only; the speed shown to the rider comes from the physics
    /// model (spec Q-39).
    pub speed_mps: Option<f64>,
}
