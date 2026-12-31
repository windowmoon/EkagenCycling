//! The M0 diagnostic screen.
//!
//! Shows a rotating cube (proof that 3D rendering works) and a text overlay
//! with the facts needed to investigate a problem on a test machine: the
//! build, the GPU and graphics API in use, the frame rate, the state of
//! Bluetooth, and where the log file is.
//!
//! The overlay text is in English only for now. It is a development aid, not
//! part of the user interface that spec D-46 requires to be translated.

use std::sync::Mutex;
use std::sync::mpsc::{Receiver, TryRecvError};

use bevy::diagnostic::{DiagnosticsStore, FrameTimeDiagnosticsPlugin};
use bevy::prelude::*;
use bevy::render::renderer::RenderAdapterInfo;
use ekagen_trainer::probe::{self, ProbeEvent};

use crate::{build_info, logging};

/// Adds the diagnostic overlay and, if `show_scene` is set, a small 3D
/// scene with its own camera.
pub struct DiagnosticsPlugin {
    pub show_scene: bool,
}

impl Plugin for DiagnosticsPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(FrameTimeDiagnosticsPlugin::default())
            .init_resource::<BluetoothStatus>()
            .add_systems(
                Startup,
                (log_startup_facts, start_bluetooth_probe, spawn_overlay),
            )
            .add_systems(Update, (poll_bluetooth_probe, update_overlay).chain());
        if self.show_scene {
            app.add_systems(Startup, spawn_scene)
                .add_systems(Update, rotate_cube);
        }
    }
}

/// The cube that rotates to show that frames are being rendered.
#[derive(Component)]
struct SpinningCube;

/// The text overlay.
#[derive(Component)]
struct Overlay;

/// The receiving end of the Bluetooth probe's event channel. `None` once the
/// probe has finished.
#[derive(Resource)]
struct BluetoothProbe(Mutex<Option<Receiver<ProbeEvent>>>);

/// What the Bluetooth probe has reported so far, as text for the overlay.
#[derive(Resource)]
struct BluetoothStatus(String);

impl Default for BluetoothStatus {
    fn default() -> Self {
        Self("checking...".to_owned())
    }
}

fn log_startup_facts(adapter: Option<Res<RenderAdapterInfo>>) {
    info!("{}", build_info::summary());
    match logging::log_file_path() {
        Some(path) => info!("log file: {}", path.display()),
        None => warn!("no log file: logging to the console only"),
    }
    match adapter {
        Some(adapter) => {
            info!("GPU: {}", describe_adapter(&adapter));
            if is_software_renderer(&adapter) {
                warn!("software rendering is in use; expect very low frame rates");
            }
        }
        None => warn!("no GPU information is available"),
    }
}

fn start_bluetooth_probe(mut commands: Commands) {
    info!("Bluetooth: starting the availability probe");
    commands.insert_resource(BluetoothProbe(Mutex::new(Some(probe::spawn()))));
}

fn spawn_scene(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    commands.spawn((
        Mesh3d(meshes.add(Circle::new(4.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.35, 0.45, 0.35))),
        Transform::from_rotation(Quat::from_rotation_x(-std::f32::consts::FRAC_PI_2)),
    ));
    commands.spawn((
        SpinningCube,
        Mesh3d(meshes.add(Cuboid::new(1.0, 1.0, 1.0))),
        MeshMaterial3d(materials.add(Color::srgb(0.9, 0.5, 0.2))),
        Transform::from_xyz(0.0, 0.75, 0.0),
    ));
    commands.spawn((
        DirectionalLight::default(),
        Transform::from_xyz(4.0, 8.0, 4.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(-2.5, 4.5, 9.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
}

fn spawn_overlay(mut commands: Commands) {
    commands.spawn((
        Overlay,
        Text::new(build_info::summary()),
        Node {
            position_type: PositionType::Absolute,
            top: Val::Px(12.0),
            left: Val::Px(12.0),
            ..default()
        },
    ));
}

fn rotate_cube(time: Res<Time>, mut cubes: Query<&mut Transform, With<SpinningCube>>) {
    for mut transform in &mut cubes {
        transform.rotate_y(time.delta_secs());
    }
}

fn poll_bluetooth_probe(probe: Res<BluetoothProbe>, mut status: ResMut<BluetoothStatus>) {
    let mut slot = probe
        .0
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let Some(receiver) = slot.as_ref() else {
        return;
    };
    loop {
        match receiver.try_recv() {
            Ok(event) => {
                match &event {
                    ProbeEvent::Failed(_) | ProbeEvent::NoAdapter => {
                        warn!("Bluetooth: {}", describe_probe_event(&event));
                    }
                    _ => info!("Bluetooth: {}", describe_probe_event(&event)),
                }
                status.0 = describe_probe_event(&event);
                if event.is_final() {
                    *slot = None;
                    return;
                }
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                *slot = None;
                return;
            }
        }
    }
}

fn update_overlay(
    diagnostics: Res<DiagnosticsStore>,
    adapter: Option<Res<RenderAdapterInfo>>,
    bluetooth: Res<BluetoothStatus>,
    mut overlay: Query<&mut Text, With<Overlay>>,
) {
    let Ok(mut text) = overlay.single_mut() else {
        return;
    };
    let fps = diagnostics
        .get(&FrameTimeDiagnosticsPlugin::FPS)
        .and_then(|fps| fps.smoothed());
    let lines = OverlayLines {
        build: build_info::summary(),
        gpu: adapter.as_deref().map(describe_adapter),
        fps,
        bluetooth: bluetooth.0.clone(),
        log_file: logging::log_file_path().map(|path| path.display().to_string()),
    };
    let rendered = lines.render();
    // Only touch the text when it changed, to avoid laying it out every frame.
    if text.0 != rendered {
        text.0 = rendered;
    }
}

/// The contents of the overlay, separated from Bevy so it can be tested.
struct OverlayLines {
    build: String,
    gpu: Option<String>,
    fps: Option<f64>,
    bluetooth: String,
    log_file: Option<String>,
}

impl OverlayLines {
    fn render(&self) -> String {
        let unknown = || "--".to_owned();
        format!(
            "{}\nGPU: {}\nFPS: {}\nBluetooth: {}\nLog: {}",
            self.build,
            self.gpu.clone().unwrap_or_else(unknown),
            self.fps
                .map(|fps| format!("{fps:.0}"))
                .unwrap_or_else(unknown),
            self.bluetooth,
            self.log_file.clone().unwrap_or_else(unknown),
        )
    }
}

fn describe_adapter(adapter: &RenderAdapterInfo) -> String {
    format!(
        "{} ({:?}, {:?})",
        adapter.name, adapter.backend, adapter.device_type
    )
}

fn is_software_renderer(adapter: &RenderAdapterInfo) -> bool {
    is_software_device_type(&format!("{:?}", adapter.device_type))
}

/// Whether a wgpu device type, given by its debug name, is a CPU renderer.
///
/// Bevy does not re-export wgpu's `DeviceType`, and depending on wgpu
/// directly just to name one enum variant would tie us to the exact wgpu
/// version Bevy uses. Comparing the debug name avoids that.
fn is_software_device_type(debug_name: &str) -> bool {
    debug_name == "Cpu"
}

fn describe_probe_event(event: &ProbeEvent) -> String {
    match event {
        ProbeEvent::NoAdapter => "no adapter found".to_owned(),
        ProbeEvent::AdapterFound(adapter) => format!("adapter found: {adapter}"),
        ProbeEvent::ScanStarted => "scanning...".to_owned(),
        ProbeEvent::ScanFinished { devices } => {
            format!("OK, scan finished ({devices} devices seen)")
        }
        ProbeEvent::Failed(error) => format!("failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_shows_dashes_for_missing_values() {
        let lines = OverlayLines {
            build: "build".to_owned(),
            gpu: None,
            fps: None,
            bluetooth: "checking...".to_owned(),
            log_file: None,
        };
        assert_eq!(
            lines.render(),
            "build\nGPU: --\nFPS: --\nBluetooth: checking...\nLog: --"
        );
    }

    #[test]
    fn overlay_rounds_the_frame_rate() {
        let lines = OverlayLines {
            build: "build".to_owned(),
            gpu: Some("Test GPU".to_owned()),
            fps: Some(59.6),
            bluetooth: "OK".to_owned(),
            log_file: Some("/tmp/x.log".to_owned()),
        };
        assert_eq!(
            lines.render(),
            "build\nGPU: Test GPU\nFPS: 60\nBluetooth: OK\nLog: /tmp/x.log"
        );
    }

    #[test]
    fn only_cpu_devices_count_as_software_rendering() {
        assert!(is_software_device_type("Cpu"));
        assert!(!is_software_device_type("IntegratedGpu"));
        assert!(!is_software_device_type("DiscreteGpu"));
    }

    #[test]
    fn probe_events_are_described() {
        assert_eq!(
            describe_probe_event(&ProbeEvent::ScanFinished { devices: 3 }),
            "OK, scan finished (3 devices seen)"
        );
        assert_eq!(
            describe_probe_event(&ProbeEvent::Failed("denied".to_owned())),
            "failed: denied"
        );
    }
}
