//! Ekagen Cycling: ride GPX, TCX and FIT routes through a procedurally generated 3D
//! world, with the trainer resistance following the gradient.
//!
//! At this stage (milestone M3) the application has two faces:
//!
//! - Started without a route, it shows a diagnostic screen: a small 3D
//!   scene, whether Bluetooth can be used, and where the log file is.
//! - Started with a route file, it builds the road and the terrain around
//!   it and moves along the road, either at a constant speed or driven by
//!   power set from the keyboard.

// Do not open a console window next to the application on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod build_info;
mod cli;
mod diagnostics;
mod logging;
mod part_models;
mod paths;
mod prepare;
mod ride_screen;
mod screenshot;
mod world_view;

use bevy::prelude::*;
use bevy::window::{PresentMode, WindowResolution};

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
            // A released Windows build has no console, and neither has an
            // application started from a file manager: nobody would see
            // the message, only that nothing happens. So the application
            // starts anyway, and shows and logs what was wrong.
            cli::Options {
                startup_error: Some(message),
                ..Default::default()
            }
        }
    };

    logging::init();

    // With a route to ride, the 3D world takes the place of the diagnostic
    // scene.
    let riding = options.route.is_some();
    // Normally frames are shown in step with the display, which caps the
    // frame rate at the display's refresh rate. Without that, the frame
    // rate shows how much headroom the renderer has.
    let present_mode = if options.no_vsync {
        PresentMode::AutoNoVsync
    } else {
        PresentMode::AutoVsync
    };
    let screenshot = screenshot::ScreenshotPlugin::from_options(&options);
    let render_stats = options.render_stats;

    let mut app = App::new();
    app.add_plugins(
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
                    present_mode,
                    ..default()
                }),
                ..default()
            }),
    )
    .add_plugins(diagnostics::DiagnosticsPlugin {
        show_scene: !riding,
    })
    .add_plugins(ride_screen::RideScreenPlugin { options });
    if riding {
        app.insert_resource(world_view::TreeModelSet(part_models::TreeModels::bundled()));
        app.insert_resource(world_view::BuildingModelSet(
            part_models::BuildingModels::bundled(),
        ));
        app.insert_resource(world_view::PropModelSet(part_models::PropModels::bundled()));
        app.add_plugins(world_view::WorldViewPlugin);
        if render_stats {
            // Times each render pass on the GPU and counts what it draws;
            // the world view notes the results in the log.
            app.add_plugins(bevy::render::diagnostic::RenderDiagnosticsPlugin);
        }
    }
    if let Some(screenshot) = screenshot {
        app.add_plugins(screenshot);
    }
    app.run();
}
