//! Saving a picture of the window and exiting.
//!
//! A development aid: it lets the rendering be checked on a machine with no
//! screen, by running the application under a virtual display and looking
//! at the picture afterwards.

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};

use crate::cli::Options;
use crate::world_view::WorldReady;

/// The wait before the picture is taken when none is given, in seconds.
const DEFAULT_DELAY_S: f64 = 5.0;
/// The longest the picture is put off while the world is still loading, in
/// seconds.
const MAX_WAIT_FOR_WORLD_S: f64 = 180.0;
/// How long after taking the picture the application exits, in seconds.
/// Saving happens a few frames after the picture is requested.
const EXIT_DELAY_S: f64 = 3.0;

pub struct ScreenshotPlugin {
    path: PathBuf,
    delay_s: f64,
}

impl ScreenshotPlugin {
    /// The plugin, if a screenshot was asked for.
    pub fn from_options(options: &Options) -> Option<Self> {
        options.screenshot.clone().map(|path| Self {
            path,
            delay_s: options.screenshot_after_s.unwrap_or(DEFAULT_DELAY_S),
        })
    }
}

impl Plugin for ScreenshotPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(Plan {
            path: self.path.clone(),
            delay_s: self.delay_s,
            ready_since_s: None,
            taken_at_s: None,
        })
        .add_systems(Update, take_screenshot_then_exit);
    }
}

#[derive(Resource)]
struct Plan {
    path: PathBuf,
    delay_s: f64,
    /// When the world was first complete.
    ready_since_s: Option<f64>,
    /// When the picture was requested.
    taken_at_s: Option<f64>,
}

fn take_screenshot_then_exit(
    mut commands: Commands,
    time: Res<Time<Real>>,
    ready: Option<Res<WorldReady>>,
    mut plan: ResMut<Plan>,
    mut exit: MessageWriter<AppExit>,
) {
    let now = time.elapsed_secs_f64();
    if let Some(taken_at) = plan.taken_at_s {
        if now - taken_at >= EXIT_DELAY_S {
            exit.write(AppExit::Success);
        }
        return;
    }
    // Without a world (the diagnostic screen), there is nothing to wait
    // for.
    let world_ready = ready.is_none_or(|ready| ready.0);
    if world_ready && plan.ready_since_s.is_none() {
        plan.ready_since_s = Some(now);
    }
    let waited_enough = plan
        .ready_since_s
        .is_some_and(|since| now - since >= plan.delay_s);
    if waited_enough || now >= MAX_WAIT_FOR_WORLD_S {
        info!("saving a screenshot to {}", plan.path.display());
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(plan.path.clone()));
        plan.taken_at_s = Some(now);
    }
}
