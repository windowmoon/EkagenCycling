//! The M1 ride screen: a ride along a route, driven by simulated input and
//! shown as text.
//!
//! There is no 3D world yet. This screen exists to exercise route loading,
//! the physics model and ride progress end to end: the position advances
//! along the route and the gradient is shown as a number.
//!
//! The text is in English only for now. It is a development aid, to be
//! replaced by the real HUD (spec 8.2), which will be translated.

use std::path::Path;

use bevy::prelude::*;
use ekagen_physics::BikeParams;
use ekagen_ride::{PowerPropulsion, Ride};
use ekagen_route::{ElevationSource, NormalizeSettings, RouteError};
use ekagen_trainer::Readings;
use ekagen_trainer::simulated::SimulatedInput;

use crate::cli::Options;

/// Shows the ride screen, or an explanation of why there is no ride.
pub struct RideScreenPlugin {
    pub options: Options,
}

impl Plugin for RideScreenPlugin {
    fn build(&self, app: &mut App) {
        let state = start(&self.options);
        match &state {
            RideState::Riding(active) => info!(
                "route loaded: {} ({:.1} km, {:.0} m of climbing)",
                active.route_name,
                active.ride.route().length_m() / 1000.0,
                active.ride.route().total_ascent_m()
            ),
            RideState::Idle(message) => info!("no ride: {message}"),
        }
        app.insert_resource(state)
            .add_systems(Startup, spawn_panel)
            .add_systems(Update, (handle_keys, advance_ride, update_panel).chain());
    }
}

/// What the ride screen is doing.
#[derive(Resource)]
enum RideState {
    /// No ride is in progress. The string says why, for the user.
    Idle(String),
    Riding(Box<ActiveRide>),
}

struct ActiveRide {
    ride: Ride,
    input: SimulatedInput,
    route_name: String,
    /// A note shown under the ride data, such as a missing-elevation
    /// warning.
    notice: Option<String>,
}

/// The text panel of the ride screen.
#[derive(Component)]
struct RidePanel;

/// Works out what to show from the command-line options.
fn start(options: &Options) -> RideState {
    let Some(path) = &options.route else {
        return RideState::Idle(
            "No route. Start with a GPX or TCX file: ekagencycling --simulated-input <ROUTE>"
                .to_owned(),
        );
    };
    if !options.simulated_input {
        return RideState::Idle(
            "Trainers are not supported yet. Start with --simulated-input to ride with the keyboard."
                .to_owned(),
        );
    }
    match load_ride(path) {
        Ok(active) => RideState::Riding(Box::new(active)),
        Err(error) => {
            error!("could not load the route: {error}");
            RideState::Idle(format!("Could not load the route: {error}"))
        }
    }
}

fn load_ride(path: &Path) -> Result<ActiveRide, RouteError> {
    let route = ekagen_route::load(path, &NormalizeSettings::default())?;
    let route_name = route.name().unwrap_or("Unnamed route").to_owned();
    let notice = (route.elevation_source() == ElevationSource::Missing).then(|| {
        warn!("the route file has no elevation; treating the route as flat");
        "The route file has no elevation. The route is treated as flat.".to_owned()
    });
    let propulsion = PowerPropulsion {
        params: BikeParams::default(),
    };
    Ok(ActiveRide {
        ride: Ride::new(route, Box::new(propulsion)),
        input: SimulatedInput::new(),
        route_name,
        notice,
    })
}

fn spawn_panel(mut commands: Commands) {
    commands.spawn((
        RidePanel,
        Text::new(""),
        Node {
            position_type: PositionType::Absolute,
            bottom: Val::Px(12.0),
            left: Val::Px(12.0),
            ..default()
        },
    ));
}

fn handle_keys(keys: Res<ButtonInput<KeyCode>>, mut state: ResMut<RideState>) {
    let RideState::Riding(active) = state.as_mut() else {
        return;
    };
    let input = &mut active.input;
    for (key, power_delta) in [
        (KeyCode::ArrowUp, 10.0),
        (KeyCode::ArrowDown, -10.0),
        (KeyCode::ArrowRight, 50.0),
        (KeyCode::ArrowLeft, -50.0),
    ] {
        if keys.just_pressed(key) {
            input.adjust_power(power_delta);
        }
    }
    if keys.just_pressed(KeyCode::Digit0) {
        input.set_power(0.0);
    }
    if keys.just_pressed(KeyCode::PageUp) {
        input.adjust_cadence(5.0);
    }
    if keys.just_pressed(KeyCode::PageDown) {
        input.adjust_cadence(-5.0);
    }
    if keys.just_pressed(KeyCode::Home) {
        input.adjust_heart_rate(5.0);
    }
    if keys.just_pressed(KeyCode::End) {
        input.adjust_heart_rate(-5.0);
    }
}

/// Moves the ride forward by the real time since the last frame.
///
/// Real time, not Bevy's virtual time: virtual time is capped per frame, so
/// a slow frame would make the ride lose time (spec 5.9).
fn advance_ride(time: Res<Time<Real>>, mut state: ResMut<RideState>) {
    let RideState::Riding(active) = state.as_mut() else {
        return;
    };
    let power_w = active.input.readings().power_w;
    let was_finished = active.ride.is_finished();
    active.ride.advance(time.delta_secs_f64(), power_w);
    if active.ride.is_finished() && !was_finished {
        info!(
            "ride finished: {:.2} km in {}",
            active.ride.distance_m() / 1000.0,
            format_duration(active.ride.elapsed_s())
        );
    }
}

fn update_panel(state: Res<RideState>, mut panel: Query<&mut Text, With<RidePanel>>) {
    let Ok(mut text) = panel.single_mut() else {
        return;
    };
    let rendered = match state.as_ref() {
        RideState::Idle(message) => message.clone(),
        RideState::Riding(active) => PanelData::from_ride(active).render(),
    };
    // Only touch the text when it changed, to avoid laying it out every frame.
    if text.0 != rendered {
        text.0 = rendered;
    }
}

/// The contents of the ride panel, separated from Bevy so it can be tested.
struct PanelData {
    route_name: String,
    distance_m: f64,
    length_m: f64,
    speed_mps: f64,
    gradient: f64,
    elevation_m: f64,
    ascent_m: f64,
    elapsed_s: f64,
    readings: Readings,
    finished: bool,
    notice: Option<String>,
}

impl PanelData {
    fn from_ride(active: &ActiveRide) -> Self {
        let ride = &active.ride;
        let position = ride.position();
        Self {
            route_name: active.route_name.clone(),
            distance_m: ride.distance_m(),
            length_m: ride.route().length_m(),
            speed_mps: ride.speed_mps(),
            gradient: position.gradient,
            elevation_m: position.elevation_m,
            ascent_m: ride.ascent_m(),
            elapsed_s: ride.elapsed_s(),
            readings: active.input.readings(),
            finished: ride.is_finished(),
            notice: active.notice.clone(),
        }
    }

    fn render(&self) -> String {
        let mut lines = vec![
            format!(
                "Route: {}{}",
                self.route_name,
                if self.finished { "  [FINISHED]" } else { "" }
            ),
            format!(
                "Distance: {:.2} / {:.2} km",
                self.distance_m / 1000.0,
                self.length_m / 1000.0
            ),
            format!("Speed: {:.1} km/h", self.speed_mps * 3.6),
            format!("Gradient: {:+.1} %", self.gradient * 100.0),
            format!("Elevation: {:.0} m", self.elevation_m),
            format!("Ascent: {:.0} m", self.ascent_m),
            format!("Time: {}", format_duration(self.elapsed_s)),
            format!(
                "Power: {} W   Cadence: {} rpm   Heart rate: {} bpm",
                format_reading(self.readings.power_w),
                format_reading(self.readings.cadence_rpm),
                format_reading(self.readings.heart_rate_bpm)
            ),
        ];
        if let Some(notice) = &self.notice {
            lines.push(notice.clone());
        }
        lines.push(
            "Keys: Up/Down power ±10 W, Right/Left ±50 W, 0 stop pedalling, \
             PageUp/PageDown cadence, Home/End heart rate"
                .to_owned(),
        );
        lines.join("\n")
    }
}

/// A sensor value as a whole number, or `--` if there is none (spec 8.3).
fn format_reading(value: Option<f64>) -> String {
    match value {
        Some(value) => format!("{value:.0}"),
        None => "--".to_owned(),
    }
}

/// A duration as `hh:mm:ss`.
fn format_duration(seconds: f64) -> String {
    let total = if seconds.is_finite() {
        seconds.max(0.0) as u64
    } else {
        0
    };
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        total / 60 % 60,
        total % 60
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_are_formatted_as_hours_minutes_seconds() {
        assert_eq!(format_duration(0.0), "00:00:00");
        assert_eq!(format_duration(59.9), "00:00:59");
        assert_eq!(format_duration(3661.0), "01:01:01");
        assert_eq!(format_duration(360_000.0), "100:00:00");
        assert_eq!(format_duration(-5.0), "00:00:00");
        assert_eq!(format_duration(f64::NAN), "00:00:00");
    }

    #[test]
    fn missing_readings_are_shown_as_dashes() {
        assert_eq!(format_reading(Some(199.6)), "200");
        assert_eq!(format_reading(Some(0.0)), "0");
        assert_eq!(format_reading(None), "--");
    }

    #[test]
    fn the_panel_shows_the_ride() {
        let panel = PanelData {
            route_name: "Hill loop".to_owned(),
            distance_m: 1234.0,
            length_m: 20_000.0,
            speed_mps: 10.0,
            gradient: -0.034,
            elevation_m: 152.4,
            ascent_m: 87.6,
            elapsed_s: 125.0,
            readings: Readings {
                power_w: Some(210.0),
                cadence_rpm: Some(90.0),
                heart_rate_bpm: None,
                speed_mps: None,
            },
            finished: false,
            notice: None,
        };
        let text = panel.render();
        assert!(text.contains("Route: Hill loop\n"));
        assert!(text.contains("Distance: 1.23 / 20.00 km"));
        assert!(text.contains("Speed: 36.0 km/h"));
        assert!(text.contains("Gradient: -3.4 %"));
        assert!(text.contains("Elevation: 152 m"));
        assert!(text.contains("Ascent: 88 m"));
        assert!(text.contains("Time: 00:02:05"));
        assert!(text.contains("Power: 210 W   Cadence: 90 rpm   Heart rate: -- bpm"));
    }

    #[test]
    fn the_panel_marks_a_finished_ride_and_shows_notices() {
        let panel = PanelData {
            route_name: "Flat".to_owned(),
            distance_m: 1000.0,
            length_m: 1000.0,
            speed_mps: 0.0,
            gradient: 0.0,
            elevation_m: 0.0,
            ascent_m: 0.0,
            elapsed_s: 100.0,
            readings: Readings::default(),
            finished: true,
            notice: Some("No elevation.".to_owned()),
        };
        let text = panel.render();
        assert!(text.contains("Route: Flat  [FINISHED]"));
        assert!(text.contains("Gradient: +0.0 %"));
        assert!(text.contains("\nNo elevation.\n"));
    }

    #[test]
    fn nothing_to_ride_without_a_route_or_without_input() {
        let no_route = start(&Options::default());
        assert!(matches!(no_route, RideState::Idle(message) if message.contains("No route")));

        let no_input = start(&Options {
            route: Some("ride.gpx".into()),
            simulated_input: false,
        });
        assert!(
            matches!(no_input, RideState::Idle(message) if message.contains("--simulated-input"))
        );
    }

    #[test]
    fn a_missing_route_file_is_reported() {
        let state = start(&Options {
            route: Some("does-not-exist.gpx".into()),
            simulated_input: true,
        });
        assert!(matches!(state, RideState::Idle(message) if message.contains("Could not load")));
    }
}
