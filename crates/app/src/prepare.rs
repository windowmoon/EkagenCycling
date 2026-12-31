//! Getting a route ready to ride, in the background.
//!
//! Preparation reads the route file, makes sure the elevation tiles around
//! the route are on disk (downloading the missing ones unless that is
//! forbidden), and builds the world. It can take a while, so it runs on its
//! own thread and reports back through a channel.
//!
//! This is the only place the application uses the network, and it only
//! does so when a tile is actually missing: with all the data on disk,
//! nothing is contacted (spec D-10, D-36).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ekagen_datafetch::{
    ElevationProgress, FetchSettings, TileOutcome, UreqTransport, fetch_elevation_tiles,
    missing_elevation_tiles,
};
use ekagen_datastore::DataStore;
use ekagen_route::{ElevationSource as RouteElevation, NormalizeSettings, Route};
use ekagen_terrain::{ElevationSource, NoElevation, TileId, TileStore};
use ekagen_worldgen::{World, WorldSettings};

use crate::paths;

/// How far around the route elevation data is needed, in metres: the
/// farthest the terrain is ever drawn, plus some slack.
pub const ELEVATION_MARGIN_M: f64 = 4500.0;

/// A route that is ready to ride.
pub struct Prepared {
    pub route: Route,
    pub world: Arc<World>,
    /// Things the user should be told, such as a failed download.
    pub notices: Vec<String>,
}

/// News from the preparation thread.
pub enum PrepareEvent {
    /// What is happening now, for display.
    Status(String),
    /// Preparation finished.
    Done(Box<Prepared>),
    /// Preparation failed. The string says why.
    Failed(String),
}

/// A preparation in progress.
pub struct Preparation {
    events: Mutex<Receiver<PrepareEvent>>,
    cancel_download: Arc<AtomicBool>,
}

impl Preparation {
    /// Starts preparing the route file at `path`.
    pub fn start(path: PathBuf, offline: bool) -> Self {
        let (sender, receiver) = mpsc::channel();
        let cancel_download = Arc::new(AtomicBool::new(false));
        let spawned = std::thread::Builder::new()
            .name("prepare-route".into())
            .spawn({
                let sender = sender.clone();
                let cancel = Arc::clone(&cancel_download);
                move || {
                    let event = match prepare(&path, offline, &sender, &cancel) {
                        Ok(prepared) => PrepareEvent::Done(Box::new(prepared)),
                        Err(message) => PrepareEvent::Failed(message),
                    };
                    // The receiver is gone if the application is closing.
                    let _ = sender.send(event);
                }
            });
        if let Err(error) = spawned {
            let _ = sender.send(PrepareEvent::Failed(format!(
                "could not start preparing the route: {error}"
            )));
        }
        Self {
            events: Mutex::new(receiver),
            cancel_download,
        }
    }

    /// The next piece of news, if there is any. Never blocks.
    pub fn poll(&self) -> Option<PrepareEvent> {
        self.events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .try_recv()
            .ok()
    }

    /// Stops downloading. Preparation carries on with the data already on
    /// disk.
    pub fn skip_download(&self) {
        self.cancel_download.store(true, Ordering::Relaxed);
    }
}

fn prepare(
    path: &Path,
    offline: bool,
    sender: &Sender<PrepareEvent>,
    cancel_download: &AtomicBool,
) -> Result<Prepared, String> {
    let status = |text: String| {
        let _ = sender.send(PrepareEvent::Status(text));
    };
    let mut notices = Vec::new();

    status("Reading the route...".to_owned());
    let mut raw = ekagen_route::load_raw(path).map_err(|error| error.to_string())?;

    let tiles = TileId::covering(
        raw.points.iter().map(|point| point.position),
        ELEVATION_MARGIN_M,
    );
    let elevation: Arc<dyn ElevationSource> = match paths::data_dir() {
        Some(dir) => {
            let store = DataStore::new(dir);
            ensure_elevation(
                &store,
                &tiles,
                offline,
                &status,
                cancel_download,
                &mut notices,
            );
            Arc::new(TileStore::new(store.elevation_dir()))
        }
        None => {
            notices.push(
                "No folder for downloaded data could be found, so there is no terrain.".to_owned(),
            );
            Arc::new(NoElevation)
        }
    };

    status("Building the world...".to_owned());
    // A route file without elevation takes it from the terrain data, if
    // there is any (spec Q-15).
    raw.fill_elevation_from(|position| elevation.elevation_m(position));
    let route =
        Route::from_raw(&raw, &NormalizeSettings::default()).map_err(|error| error.to_string())?;
    match route.elevation_source() {
        RouteElevation::File => {}
        RouteElevation::Terrain => notices.push(
            "The route file has no elevation. It was taken from terrain data, so gradients are approximate."
                .to_owned(),
        ),
        RouteElevation::Missing => notices
            .push("The route file has no elevation. The route is treated as flat.".to_owned()),
    }

    let world = World::new(&route, elevation, WorldSettings::default());
    if !world.has_terrain() {
        notices.push(
            "No terrain data is available here. The ground is shaped from the road alone."
                .to_owned(),
        );
    }
    Ok(Prepared {
        route,
        world: Arc::new(world),
        notices,
    })
}

/// Makes sure the elevation tiles are on disk, downloading what is missing
/// if that is allowed. Problems are added to `notices`; none of them stops
/// the ride (spec 4.5.1).
fn ensure_elevation(
    store: &DataStore,
    tiles: &[TileId],
    offline: bool,
    status: &(dyn Fn(String) + Sync),
    cancel: &AtomicBool,
    notices: &mut Vec<String>,
) {
    let manifest = match store.load_manifest() {
        Ok(manifest) => manifest,
        Err(error) => {
            notices.push(format!("{error}. Elevation data was not downloaded."));
            return;
        }
    };
    let missing = missing_elevation_tiles(store, &manifest, tiles);
    if missing.is_empty() {
        // Everything needed is here: no network at all.
        return;
    }
    if offline {
        notices.push(format!(
            "{} elevation tile(s) are missing and downloading is switched off.",
            missing.len()
        ));
        return;
    }

    let total = missing.len();
    let done = Mutex::new(0usize);
    let announce = |finished: usize| {
        status(format!(
            "Downloading elevation data: {finished} of {total} tile(s) done. Press Esc to skip."
        ));
    };
    announce(0);
    let report = fetch_elevation_tiles(
        store,
        &UreqTransport::new(),
        &FetchSettings::default(),
        &missing,
        &|event| {
            if let ElevationProgress::Finished { .. } = event {
                let mut done = done.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                *done += 1;
                announce(*done);
            }
        },
        cancel,
        &std::thread::sleep,
        now_unix_s(),
    );

    let failed: Vec<String> = report
        .outcomes
        .iter()
        .filter_map(|(tile, outcome)| match outcome {
            TileOutcome::Failed(reason) => Some(format!("{tile}: {reason}")),
            _ => None,
        })
        .collect();
    let cancelled = report
        .outcomes
        .iter()
        .filter(|(_, outcome)| *outcome == TileOutcome::Cancelled)
        .count();
    if !failed.is_empty() {
        notices.push(format!(
            "Some elevation data could not be downloaded ({}). Terrain is missing there.",
            failed.join("; ")
        ));
    }
    if cancelled > 0 {
        notices.push(format!(
            "The download was skipped; {cancelled} elevation tile(s) are missing."
        ));
    }
    if let Some(error) = report.manifest_error {
        notices.push(format!("The data catalogue could not be updated: {error}"));
    }
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}
