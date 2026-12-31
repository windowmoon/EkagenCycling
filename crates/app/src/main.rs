//! Ekagen Cycling: ride GPX/TCX routes through a procedurally generated 3D
//! world, with the trainer resistance following the gradient.
//!
//! At this stage (milestone M1) the application has two parts:
//!
//! - a diagnostic screen that renders a small 3D scene, checks that
//!   Bluetooth can be used, and writes what it learns to a log file;
//! - a text-only ride screen that advances along a route file given on the
//!   command line, driven by power set from the keyboard.

// Do not open a console window next to the application on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod build_info;
mod cli;
mod diagnostics;
mod logging;
mod paths;
mod ride_screen;

use bevy::prelude::*;
use bevy::window::WindowResolution;

fn main() {
    let options = match cli::parse(std::env::args_os().skip(1)) {
        Ok(cli::Command::Run(options)) => options,
        Ok(cli::Command::Help) => {
            print!("{}", cli::USAGE);
            return;
        }
        Ok(cli::Command::Version) => {
            println!("{}", build_info::summary());
            return;
        }
        Err(message) => {
            eprintln!("error: {message}\n\n{}", cli::USAGE);
            std::process::exit(2);
        }
    };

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
        .add_plugins(ride_screen::RideScreenPlugin { options })
        .run();
}
