//! Bluetooth communication with trainers and sensors.
//!
//! This crate does not depend on Bevy. Bluetooth runs on its own thread with
//! its own Tokio runtime and talks to the rest of the application through
//! channels.
//!
//! At this stage (milestone M0) the crate only contains [`probe`], a
//! diagnostic that checks whether Bluetooth can be used at all on the machine.

pub mod probe;
