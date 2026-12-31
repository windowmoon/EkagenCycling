//! Ekagen Cycling: ride GPX/TCX routes through a procedurally generated 3D
//! world, with the trainer resistance following the gradient.
//!
//! At this stage (milestone M0) the application is only a diagnostic shell.
//! It opens a window, renders a small 3D scene, checks that Bluetooth can be
//! used, and writes everything it learns to a log file. Its purpose is to
//! prove that packaged builds start on all three supported operating systems.

// Do not open a console window next to the application on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod build_info;
mod diagnostics;
mod logging;
mod paths;

use bevy::prelude::*;
use bevy::window::WindowResolution;

fn main() {
    logging::init();

    App::new()
        .add_plugins(
            DefaultPlugins
                .set(logging::plugin())
                .set(AssetPlugin {
                    file_path: paths::asset_dir(),
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: build_info::APP_NAME.to_owned(),
                        resolution: WindowResolution::new(1280, 720),
                        ..default()
                    }),
                    ..default()
                }),
        )
        .add_plugins(diagnostics::DiagnosticsPlugin)
        .run();
}
