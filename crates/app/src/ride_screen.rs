//! The ride screen: a ride along a route, shown as text over the 3D world.
//!
//! A ride is either driven by simulated input (power set from the
//! keyboard) or played back at a constant speed without any device
//! (spec 8.7). The real HUD (spec 8.2) and real devices come later.
//!
//! The text is in English only for now. It is a development aid, to be
//! replaced by the real HUD, which will be translated.

use std::sync::Arc;

use bevy::prelude::*;
use ekagen_physics::BikeParams;
use ekagen_ride::{ConstantSpeed, PowerPropulsion, Propulsion, Ride};
use ekagen_trainer::Readings;
use ekagen_trainer::simulated::SimulatedInput;
use ekagen_worldgen::World;

use crate::cli::{Mode, Options, PLAYBACK_SPEED_RANGE_KMH};
use crate::prepare::{Preparation, PrepareEvent, Prepared};
use crate::world_view::{DrawDistance, TreeModelRange};

/// Shows the ride screen, or an explanation of why there is no ride.
pub struct RideScreenPlugin {
    pub options: Options,
}

impl Plugin for RideScreenPlugin {
    fn build(&self, app: &mut App) {
        let state = start(&self.options);
        if let RideState::Idle(message) = &state {
            if self.options.startup_error.is_some() {
                error!("no ride: {message}");
            } else {
                info!("no ride: {message}");
            }
        }
        app.insert_resource(state)
            .insert_resource(StartOptions {
                mode: self.options.mode,
                start_km: self.options.start_km,
            })
            .add_systems(Startup, spawn_panel)
            .add_systems(
                Update,
                (poll_preparation, handle_keys, advance_ride, update_panel)
                    .chain()
                    .in_set(RideSystems),
            );
    }
}

/// The systems that move the ride forward. The world view runs after them.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct RideSystems;

/// The world being ridden through and where the rider is in it. Present
/// only while a ride is in progress.
#[derive(Resource)]
pub struct RideView {
    pub world: Arc<World>,
    /// Distance ridden from the start of the route, in metres.
    pub distance_m: f64,
}

/// The parts of the command line needed once the route is ready.
#[derive(Resource)]
struct StartOptions {
    mode: Option<Mode>,
    start_km: Option<f64>,
}

/// What the ride screen is doing.
#[derive(Resource)]
enum RideState {
    /// No ride is in progress. The string says why, for the user.
    Idle(String),
    /// The route is being prepared.
    Preparing(Preparation, PrepareStatus),
    Riding(Box<ActiveRide>),
}

/// How far preparation has got.
enum PrepareStatus {
    /// Working. The string says on what.
    Working(String),
    /// Waiting for the user to answer this question with Enter or Esc.
    Asking(String),
}

/// What drives the ride.
enum Drive {
    Simulated(SimulatedInput),
    Playback { speed_kmh: f64, paused: bool },
}

struct ActiveRide {
    ride: Ride,
    drive: Drive,
    route_name: String,
    /// Notes shown under the ride data, such as a missing-elevation
    /// warning.
    notices: Vec<String>,
}

impl ActiveRide {
    /// The sensor values to show and to drive the ride with. Playback has
    /// none (spec 8.7).
    fn readings(&self) -> Readings {
        match &self.drive {
            Drive::Simulated(input) => input.readings(),
            Drive::Playback { .. } => Readings::default(),
        }
    }
}

/// Works out what to do from the command-line options.
fn start(options: &Options) -> RideState {
    if let Some(error) = &options.startup_error {
        return RideState::Idle(format!(
            "The command line was not understood: {error}\n\n{}",
            crate::cli::USAGE
        ));
    }
    let Some(path) = &options.route else {
        return RideState::Idle(
            "No route. Start with a GPX, TCX or FIT file: ekagencycling --playback 30 <ROUTE>"
                .to_owned(),
        );
    };
    if options.mode.is_none() {
        return RideState::Idle(
            "Trainers are not supported yet. Start with --playback <KM/H> to watch the route, \
             or --simulated-input to ride with the keyboard."
                .to_owned(),
        );
    }
    RideState::Preparing(
        Preparation::start(path.clone(), options.offline),
        PrepareStatus::Working("Starting...".to_owned()),
    )
}

fn constant_speed(speed_kmh: f64) -> Box<dyn Propulsion> {
    Box::new(ConstantSpeed {
        speed_mps: speed_kmh / 3.6,
    })
}

/// Turns a prepared route into a ride.
fn begin_ride(prepared: Prepared, options: &StartOptions) -> (ActiveRide, Arc<World>) {
    let Prepared {
        route,
        world,
        notices,
    } = prepared;
    let route_name = route.name().unwrap_or("Unnamed route").to_owned();
    info!(
        "route ready: {route_name} ({:.1} km, {:.0} m of climbing)",
        route.length_m() / 1000.0,
        route.total_ascent_m()
    );
    for notice in &notices {
        warn!("{notice}");
    }
    let (drive, propulsion): (Drive, Box<dyn Propulsion>) = match options.mode {
        Some(Mode::Playback { speed_kmh }) => (
            Drive::Playback {
                speed_kmh,
                paused: false,
            },
            constant_speed(speed_kmh),
        ),
        Some(Mode::SimulatedInput) | None => (
            Drive::Simulated(SimulatedInput::new()),
            Box::new(PowerPropulsion {
                params: BikeParams::default(),
            }),
        ),
    };
    let mut ride = Ride::new(route, propulsion);
    if let Some(start_km) = options.start_km {
        ride.jump_to(start_km * 1000.0);
    }
    (
        ActiveRide {
            ride,
            drive,
            route_name,
            notices,
        },
        world,
    )
}

/// Follows the preparation thread and starts the ride when it is done.
fn poll_preparation(
    mut commands: Commands,
    keys: Res<ButtonInput<KeyCode>>,
    options: Res<StartOptions>,
    mut state: ResMut<RideState>,
) {
    let RideState::Preparing(preparation, status) = state.as_mut() else {
        return;
    };
    match status {
        // Answer the question that is being asked.
        PrepareStatus::Asking(_) => {
            let answer =
                if keys.just_pressed(KeyCode::Enter) || keys.just_pressed(KeyCode::NumpadEnter) {
                    Some(true)
                } else if keys.just_pressed(KeyCode::Escape) {
                    Some(false)
                } else {
                    None
                };
            if let Some(yes) = answer {
                preparation.answer(yes);
                *status = PrepareStatus::Working("...".to_owned());
            }
        }
        // Otherwise Esc stops a download in progress.
        PrepareStatus::Working(_) => {
            if keys.just_pressed(KeyCode::Escape) {
                preparation.skip_download();
            }
        }
    }
    let mut finished = None;
    while let Some(event) = preparation.poll() {
        match event {
            PrepareEvent::Status(text) => {
                // The progress of a download changes several times a
                // second; the log only needs the steps.
                if !text.starts_with("Downloading map data") {
                    info!("{text}");
                }
                *status = PrepareStatus::Working(text);
            }
            PrepareEvent::Question(text) => {
                info!("asking: {text}");
                *status = PrepareStatus::Asking(text);
            }
            PrepareEvent::Done(prepared) => finished = Some(Ok(*prepared)),
            PrepareEvent::Failed(message) => finished = Some(Err(message)),
        }
    }
    match finished {
        Some(Ok(prepared)) => {
            let (active, world) = begin_ride(prepared, &options);
            commands.insert_resource(RideView {
                world,
                distance_m: active.ride.distance_m(),
            });
            *state = RideState::Riding(Box::new(active));
        }
        Some(Err(message)) => {
            error!("could not prepare the route: {message}");
            *state = RideState::Idle(format!("Could not prepare the route: {message}"));
        }
        None => {}
    }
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

/// How fast the playback speed changes while Up or Down is held, in km/h
/// per second.
const PLAYBACK_SPEED_RATE_KMH_PER_S: f64 = 40.0;
/// The fastest playback the keys can reach, in km/h. Faster than the speed
/// that can be asked for when starting: it is for getting to a part of the
/// route worth looking at.
const PLAYBACK_KEY_MAX_KMH: f64 = 500.0;
/// How far PageUp and PageDown move the rider along the route, in metres.
const PLAYBACK_JUMP_M: f64 = 1000.0;

/// The playback speed after the keys have had their say: `stepped` is the
/// sum of the steps of the keys pressed this frame, `held` is 1 while Up is
/// held, -1 while Down is, and `dt_s` is the time since the last frame.
fn playback_speed_after(speed_kmh: f64, stepped: f64, held: f64, dt_s: f64) -> f64 {
    let (min, _) = PLAYBACK_SPEED_RANGE_KMH;
    (speed_kmh + stepped + held * PLAYBACK_SPEED_RATE_KMH_PER_S * dt_s.clamp(0.0, 0.25))
        .clamp(min, PLAYBACK_KEY_MAX_KMH)
}

fn handle_keys(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut state: ResMut<RideState>,
) {
    let RideState::Riding(active) = state.as_mut() else {
        return;
    };
    match &mut active.drive {
        Drive::Simulated(input) => {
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
        Drive::Playback { speed_kmh, paused } => {
            // A press is a step; holding Up or Down keeps changing the
            // speed.
            let mut stepped = 0.0;
            for (key, delta) in [
                (KeyCode::ArrowUp, 1.0),
                (KeyCode::ArrowDown, -1.0),
                (KeyCode::ArrowRight, 10.0),
                (KeyCode::ArrowLeft, -10.0),
            ] {
                if keys.just_pressed(key) {
                    stepped += delta;
                }
            }
            let held = f64::from(i8::from(keys.pressed(KeyCode::ArrowUp)))
                - f64::from(i8::from(keys.pressed(KeyCode::ArrowDown)));
            let new_speed = playback_speed_after(*speed_kmh, stepped, held, time.delta_secs_f64());
            if new_speed != *speed_kmh {
                *speed_kmh = new_speed;
                active.ride.set_propulsion(constant_speed(new_speed));
            }
            if keys.just_pressed(KeyCode::Space) {
                *paused = !*paused;
            }
            // Jump along the route, to get to a part worth looking at.
            let jump = f64::from(i8::from(keys.just_pressed(KeyCode::PageUp)))
                - f64::from(i8::from(keys.just_pressed(KeyCode::PageDown)));
            if jump != 0.0 {
                let target = active.ride.distance_m() + jump * PLAYBACK_JUMP_M;
                active.ride.jump_to(target);
                info!("jumped to {:.1} km", active.ride.distance_m() / 1000.0);
            }
        }
    }
}

/// Moves the ride forward by the real time since the last frame.
///
/// Real time, not Bevy's virtual time: virtual time is capped per frame, so
/// a slow frame would make the ride lose time (spec 5.9).
fn advance_ride(
    time: Res<Time<Real>>,
    mut state: ResMut<RideState>,
    view: Option<ResMut<RideView>>,
) {
    let RideState::Riding(active) = state.as_mut() else {
        return;
    };
    let paused = matches!(active.drive, Drive::Playback { paused: true, .. });
    if !paused {
        let power_w = active.readings().power_w;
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
    if let Some(mut view) = view {
        view.distance_m = active.ride.distance_m();
    }
}

fn update_panel(
    state: Res<RideState>,
    draw_distance: Option<Res<DrawDistance>>,
    tree_models: Option<Res<TreeModelRange>>,
    mut panel: Query<&mut Text, With<RidePanel>>,
) {
    let Ok(mut text) = panel.single_mut() else {
        return;
    };
    let rendered = match state.as_ref() {
        RideState::Idle(message) => message.clone(),
        RideState::Preparing(_, PrepareStatus::Working(text) | PrepareStatus::Asking(text)) => {
            text.clone()
        }
        RideState::Riding(active) => {
            let mut data = PanelData::from_ride(active);
            data.draw_distance_m = draw_distance.map(|distance| distance.metres);
            data.tree_models_m = tree_models.map(|range| range.metres());
            data.render()
        }
    };
    // Only touch the text when it changed, to avoid laying it out every frame.
    if text.0 != rendered {
        text.0 = rendered;
    }
}

/// How the panel describes what drives the ride.
#[derive(Debug, Clone, Copy, PartialEq)]
enum PanelMode {
    Simulated,
    Playback { paused: bool },
}

/// The text panel of the ride screen.
#[derive(Component)]
struct RidePanel;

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
    mode: PanelMode,
    /// How far the terrain is drawn, if the 3D world is shown.
    draw_distance_m: Option<f64>,
    /// How far trees are drawn as models, if the 3D world is shown.
    tree_models_m: Option<f64>,
    notices: Vec<String>,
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
            readings: active.readings(),
            finished: ride.is_finished(),
            mode: match active.drive {
                Drive::Simulated(_) => PanelMode::Simulated,
                Drive::Playback { paused, .. } => PanelMode::Playback { paused },
            },
            draw_distance_m: None,
            tree_models_m: None,
            notices: active.notices.clone(),
        }
    }

    fn render(&self) -> String {
        let marker = match (self.finished, self.mode) {
            (true, _) => "  [FINISHED]",
            (false, PanelMode::Playback { paused: true }) => "  [PLAYBACK, PAUSED]",
            (false, PanelMode::Playback { paused: false }) => "  [PLAYBACK]",
            (false, PanelMode::Simulated) => "",
        };
        let mut lines = vec![
            format!("Route: {}{marker}", self.route_name),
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
        if let Some(metres) = self.draw_distance_m {
            lines.push(format!(
                "Draw distance: {metres:.0} m (F1, F2, F3 to change)"
            ));
        }
        if let Some(metres) = self.tree_models_m {
            lines.push(format!(
                "Tree models: up to {metres:.0} m (F5, F6, F7 to change)"
            ));
        }
        lines.extend(self.notices.iter().cloned());
        lines.push(
            match self.mode {
                PanelMode::Simulated => {
                    "Keys: Up/Down power ±10 W, Right/Left ±50 W, 0 stop pedalling, \
                     PageUp/PageDown cadence, Home/End heart rate, W/A/S/D look around, \
                     R look ahead"
                }
                PanelMode::Playback { .. } => {
                    "Keys: Up/Down speed (hold to keep changing), Right/Left ±10 km/h, \
                     PageUp/PageDown jump 1 km, Space pause, W/A/S/D look around, R look ahead"
                }
            }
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
    fn playback_keys_change_the_speed_within_limits() {
        // A press is one step.
        assert_eq!(playback_speed_after(30.0, 1.0, 0.0, 0.016), 31.0);
        assert_eq!(playback_speed_after(30.0, -10.0, 0.0, 0.016), 20.0);
        // Holding Up for a second adds the rate; Down takes it away.
        let mut speed = 30.0;
        for _ in 0..100 {
            speed = playback_speed_after(speed, 0.0, 1.0, 0.01);
        }
        assert!((speed - 30.0 - PLAYBACK_SPEED_RATE_KMH_PER_S).abs() < 1e-6);
        for _ in 0..100 {
            speed = playback_speed_after(speed, 0.0, -1.0, 0.01);
        }
        assert!((speed - 30.0).abs() < 1e-6);
        // Both held cancel out; nothing held changes nothing.
        assert_eq!(playback_speed_after(30.0, 0.0, 0.0, 0.5), 30.0);
        // The limits hold, and one very slow frame is not a leap.
        assert_eq!(playback_speed_after(2.0, -10.0, -1.0, 1.0), 1.0);
        assert_eq!(
            playback_speed_after(499.0, 10.0, 1.0, 1.0),
            PLAYBACK_KEY_MAX_KMH
        );
        assert_eq!(playback_speed_after(30.0, 0.0, 1.0, 100.0), 40.0);
    }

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
            mode: PanelMode::Simulated,
            draw_distance_m: None,
            tree_models_m: None,
            notices: Vec::new(),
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
            mode: PanelMode::Simulated,
            draw_distance_m: Some(2000.0),
            tree_models_m: Some(600.0),
            notices: vec!["No elevation.".to_owned()],
        };
        let text = panel.render();
        assert!(text.contains("Route: Flat  [FINISHED]"));
        assert!(text.contains("Gradient: +0.0 %"));
        assert!(text.contains("\nDraw distance: 2000 m (F1, F2, F3 to change)\nTree models: up to 600 m (F5, F6, F7 to change)\nNo elevation.\n"));
    }

    #[test]
    fn the_panel_marks_playback_and_shows_no_sensor_values() {
        let mut panel = PanelData {
            route_name: "Loop".to_owned(),
            distance_m: 500.0,
            length_m: 1000.0,
            speed_mps: 30.0 / 3.6,
            gradient: 0.02,
            elevation_m: 10.0,
            ascent_m: 5.0,
            elapsed_s: 60.0,
            readings: Readings::default(),
            finished: false,
            mode: PanelMode::Playback { paused: false },
            draw_distance_m: None,
            tree_models_m: None,
            notices: Vec::new(),
        };
        let text = panel.render();
        assert!(text.contains("Route: Loop  [PLAYBACK]\n"));
        assert!(text.contains("Speed: 30.0 km/h"));
        assert!(text.contains("Power: -- W   Cadence: -- rpm   Heart rate: -- bpm"));
        assert!(text.contains("Space pause"));

        panel.mode = PanelMode::Playback { paused: true };
        assert!(panel.render().contains("[PLAYBACK, PAUSED]"));
    }

    #[test]
    fn nothing_to_ride_without_a_route_or_without_a_mode() {
        let no_route = start(&Options::default());
        assert!(matches!(no_route, RideState::Idle(message) if message.contains("No route")));

        let mistake = start(&Options {
            route: Some("ride.gpx".into()),
            mode: Some(Mode::Playback { speed_kmh: 30.0 }),
            startup_error: Some("unknown option: --fast".to_owned()),
            ..Options::default()
        });
        assert!(matches!(
            mistake,
            RideState::Idle(message)
                if message.contains("unknown option: --fast") && message.contains("Usage:")
        ));

        let no_mode = start(&Options {
            route: Some("ride.gpx".into()),
            ..Options::default()
        });
        assert!(matches!(no_mode, RideState::Idle(message) if message.contains("--playback")));
    }
}
