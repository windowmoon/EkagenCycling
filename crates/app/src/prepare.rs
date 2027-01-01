//! Getting a route ready to ride, in the background.
//!
//! Preparation reads the route file, makes sure the elevation tiles and the
//! map data around the route are on disk (downloading what is missing
//! unless that is forbidden), cuts the map data the route needs out of the
//! region files, and builds the world. It can take a while, so it runs on
//! its own thread and reports back through a channel.
//!
//! This is the only place the application uses the network, and it only
//! does so when something is actually missing: with all the data on disk,
//! nothing is contacted (spec D-10, D-36). Region files of map data are
//! large, so the user is asked before one is downloaded.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use ekagen_datafetch::{
    ElevationProgress, FetchSettings, Region, RegionIndex, RegionOutcome, TileOutcome, Transport,
    UreqTransport, fetch_elevation_tiles, fetch_region_file, fetch_region_index,
    missing_elevation_tiles, region_file_size,
};
use ekagen_datastore::{DataStore, write_atomically};
use ekagen_geo::LatLon;
use ekagen_osm_extract::{Band, FORMAT_VERSION, MapData, extract};
use ekagen_route::{ElevationSource as RouteElevation, NormalizeSettings, Route};
use ekagen_terrain::{ElevationSource, NoElevation, TileId, TileStore};
use ekagen_worldgen::{World, WorldSettings};
use sha2::{Digest, Sha256};

use crate::paths;

/// How far around the route elevation data is needed, in metres: the
/// farthest the terrain is ever drawn, plus some slack.
pub const ELEVATION_MARGIN_M: f64 = 4500.0;

/// How far around the route land use is kept, in metres: as far as the
/// terrain is ever drawn, plus some slack.
pub const LAND_USE_MARGIN_M: f64 = 4000.0;

/// How far around the route buildings, minor roads and single trees are
/// kept, in metres (spec 4.2).
pub const NEARBY_MARGIN_M: f64 = 500.0;

/// What is shown when there is no map data.
const WITHOUT_MAP: &str = "The land is shown without forests or fields.";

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
    /// A question for the user. Preparation waits until
    /// [`Preparation::answer`] is called.
    Question(String),
    /// Preparation finished.
    Done(Box<Prepared>),
    /// Preparation failed. The string says why.
    Failed(String),
}

/// A preparation in progress.
pub struct Preparation {
    events: Mutex<Receiver<PrepareEvent>>,
    answers: Sender<bool>,
    cancel_download: Arc<AtomicBool>,
}

impl Preparation {
    /// Starts preparing the route file at `path`.
    pub fn start(path: PathBuf, offline: bool) -> Self {
        let (sender, receiver) = mpsc::channel();
        let (answers, answer_receiver) = mpsc::channel();
        let cancel_download = Arc::new(AtomicBool::new(false));
        let spawned = std::thread::Builder::new()
            .name("prepare-route".into())
            .spawn({
                let sender = sender.clone();
                let cancel = Arc::clone(&cancel_download);
                move || {
                    let context = Context {
                        offline,
                        sender: &sender,
                        answers: &answer_receiver,
                        cancel: &cancel,
                    };
                    let event = match prepare(&path, &context) {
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
            answers,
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

    /// Answers the question preparation is waiting on.
    pub fn answer(&self, yes: bool) {
        // Preparation may have ended in the meantime.
        let _ = self.answers.send(yes);
    }

    /// Stops downloading. Preparation carries on with the data already on
    /// disk.
    pub fn skip_download(&self) {
        self.cancel_download.store(true, Ordering::Relaxed);
    }
}

/// What the steps of preparation share.
struct Context<'a> {
    offline: bool,
    sender: &'a Sender<PrepareEvent>,
    answers: &'a Receiver<bool>,
    cancel: &'a AtomicBool,
}

impl Context<'_> {
    fn status(&self, text: String) {
        let _ = self.sender.send(PrepareEvent::Status(text));
    }

    /// Asks the user a yes-or-no question and waits for the answer. No
    /// answer (the application is closing) counts as no.
    fn ask(&self, question: String) -> bool {
        self.sender.send(PrepareEvent::Question(question)).is_ok()
            && self.answers.recv().unwrap_or(false)
    }
}

fn prepare(path: &Path, context: &Context<'_>) -> Result<Prepared, String> {
    let mut notices = Vec::new();

    context.status("Reading the route...".to_owned());
    let mut raw = ekagen_route::load_raw(path).map_err(|error| error.to_string())?;
    let route_key = route_key(path);
    let positions: Vec<LatLon> = raw.points.iter().map(|point| point.position).collect();

    let store = paths::data_dir().map(DataStore::new);
    let elevation: Arc<dyn ElevationSource> = match &store {
        Some(store) => {
            let tiles = TileId::covering(positions.iter().copied(), ELEVATION_MARGIN_M);
            ensure_elevation(store, &tiles, context, &mut notices);
            Arc::new(TileStore::new(store.elevation_dir()))
        }
        None => {
            notices.push(
                "No folder for downloaded data could be found, so there is no terrain.".to_owned(),
            );
            Arc::new(NoElevation)
        }
    };
    let map = store
        .as_ref()
        .and_then(|store| map_data(store, &route_key, &positions, context, &mut notices));

    context.status("Building the world...".to_owned());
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

    let settings = WorldSettings {
        // Until generated worlds are saved (spec 5.10), the seed comes from
        // the route file, so that a route looks the same every time.
        seed: seed_from(&route_key),
        // Distant trees are simple shapes in the colours of the models
        // drawn close up.
        tree_colors: crate::part_models::TreeModels::bundled()
            .map(|models| models.colors())
            .unwrap_or_default(),
        // Without building models every building is an extruded outline.
        buildings: ekagen_worldgen::BuildingSettings {
            parts: crate::part_models::BuildingModels::bundled()
                .map(|models| models.parts())
                .unwrap_or_default(),
            ..Default::default()
        },
        ..WorldSettings::default()
    };
    let world = World::new(&route, elevation, map.as_ref(), settings);
    if world.has_side_roads() {
        bevy::log::info!("other roads: {}", world.side_road_count());
    }
    if world.has_rails() {
        let (lines, cars) = world.rail_stats();
        let crossings: Vec<String> = world
            .rail_crossings_m()
            .iter()
            .map(|metres| format!("{:.1}", metres / 1000.0))
            .collect();
        bevy::log::info!(
            "railways: {lines} lines, {cars} train cars standing on them; the route meets a railway \
             at km: {}",
            if crossings.is_empty() {
                "nowhere".to_owned()
            } else {
                crossings.join(", ")
            }
        );
    }
    if world.has_buildings() {
        // Whether the parts and the limits suit this map data.
        let stats = world.building_stats();
        bevy::log::info!(
            "buildings: {} outlines ({} of unknown kind); {} as one part, {} as several parts; \
             extruded: {} not rectangular, {} of the wrong size, {} of a kind without parts; {} \
             left out on the road",
            stats.outlines,
            stats.kind_unknown,
            stats.parts,
            stats.tiled,
            stats.not_rectangular,
            stats.wrong_size,
            stats.no_part_of_kind,
            stats.on_the_road
        );
    }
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
    context: &Context<'_>,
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
    if context.offline {
        notices.push(format!(
            "{} elevation tile(s) are missing and downloading is switched off.",
            missing.len()
        ));
        return;
    }

    let total = missing.len();
    let done = Mutex::new(0usize);
    let sender = context.sender;
    let announce = |finished: usize| {
        let _ = sender.send(PrepareEvent::Status(format!(
            "Downloading elevation data: {finished} of {total} tile(s) done. Press Esc to skip."
        )));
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
        context.cancel,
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

/// An identifier for a route file: the first 16 hexadecimal digits of the
/// SHA-256 of its contents. The file's name and location do not matter
/// (spec Q-54).
fn route_key(path: &Path) -> String {
    let bytes = std::fs::read(path).unwrap_or_default();
    key_of(&bytes)
}

fn key_of(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .take(8)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn seed_from(route_key: &str) -> u64 {
    u64::from_str_radix(route_key, 16).unwrap_or(0)
}

/// The path of the map data cut out for a route. The format version is
/// part of the name, so that a newer version of the application simply
/// cuts it out again.
fn area_path(store: &DataStore, route_key: &str) -> PathBuf {
    store
        .areas_dir()
        .join(format!("{route_key}-v{FORMAT_VERSION}.ekmap"))
}

fn megabytes(bytes: u64) -> String {
    format!("{:.0} MB", (bytes as f64 / 1_000_000.0).max(1.0))
}

fn names(regions: &[&Region]) -> String {
    regions
        .iter()
        .map(|region| region.name.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns the map data for the route: the saved copy if there is one, and
/// otherwise cut out of the region files, which are downloaded first if
/// they are missing and the user agrees. `None` if there is no map data;
/// the reason is added to `notices`.
fn map_data(
    store: &DataStore,
    route_key: &str,
    positions: &[LatLon],
    context: &Context<'_>,
    notices: &mut Vec<String>,
) -> Option<MapData> {
    let area_file = area_path(store, route_key);
    if let Ok(map) = MapData::load(&area_file) {
        // Already cut out for this route: no network, no region file.
        return Some(map);
    }

    context.status("Finding the map data for this route...".to_owned());
    let transport = UreqTransport::new();
    let settings = FetchSettings::default();
    let Some(index) = region_index(store, &transport, &settings, context.offline) else {
        notices.push(if context.offline {
            format!(
                "Map data is not on this computer and downloading is switched off. {WITHOUT_MAP}"
            )
        } else {
            format!("The list of map regions could not be fetched. {WITHOUT_MAP}")
        });
        return None;
    };
    // Every 20th point is plenty to find the regions.
    let sampled = positions
        .iter()
        .copied()
        .step_by(20)
        .chain(positions.last().copied());
    let regions = index.covering(sampled);
    if regions.is_empty() {
        notices.push(format!(
            "No map data is published for this area. {WITHOUT_MAP}"
        ));
        return None;
    }

    let manifest = match store.load_manifest() {
        Ok(manifest) => manifest,
        Err(error) => {
            notices.push(format!("{error}. {WITHOUT_MAP}"));
            return None;
        }
    };
    let on_disk = |region: &Region| {
        manifest.region(&region.id).is_some()
            && store.regions_dir().join(region.file_name()).is_file()
    };
    let missing: Vec<&Region> = regions
        .iter()
        .copied()
        .filter(|region| !on_disk(region))
        .collect();
    if !missing.is_empty() {
        if context.offline {
            notices.push(format!(
                "Map data for {} is not on this computer and downloading is switched off.",
                names(&missing)
            ));
        } else {
            // If some cannot be downloaded, carry on with the rest.
            download_regions(store, &transport, &settings, &missing, context, notices);
        }
    }
    let files: Vec<PathBuf> = regions
        .iter()
        .map(|region| store.regions_dir().join(region.file_name()))
        .filter(|path| path.is_file())
        .collect();
    if files.is_empty() {
        notices.push(WITHOUT_MAP.to_owned());
        return None;
    }

    context.status("Reading the map data (this can take a minute the first time)...".to_owned());
    let band = Band::new(positions, NEARBY_MARGIN_M, LAND_USE_MARGIN_M);
    let sender = context.sender;
    let extracted = extract(&files, &band, &|progress| {
        let _ = sender.send(PrepareEvent::Status(format!(
            "Reading the map data: file {} of {}, step {} of 3...",
            progress.file + 1,
            progress.file_count,
            progress.pass + 1
        )));
    });
    match extracted {
        Ok(map) => {
            // Saving only makes the next start faster.
            if let Err(error) = write_atomically(&area_file, &map.to_bytes()) {
                notices.push(format!(
                    "The map data for this route could not be saved: {error}"
                ));
            }
            Some(map)
        }
        Err(error) => {
            notices.push(format!("{error}. {WITHOUT_MAP}"));
            None
        }
    }
}

/// The list of regions: from the saved copy when offline, and otherwise
/// refreshed from the network if the copy is missing or old.
fn region_index(
    store: &DataStore,
    transport: &dyn Transport,
    settings: &FetchSettings,
    offline: bool,
) -> Option<RegionIndex> {
    let path = store.region_index_path();
    if offline {
        let text = std::fs::read_to_string(path).ok()?;
        return RegionIndex::from_json(&text).ok();
    }
    fetch_region_index(&path, transport, settings, SystemTime::now()).ok()
}

/// Asks the user and then downloads the region files.
fn download_regions(
    store: &DataStore,
    transport: &dyn Transport,
    settings: &FetchSettings,
    regions: &[&Region],
    context: &Context<'_>,
    notices: &mut Vec<String>,
) {
    let listed: Vec<String> = regions
        .iter()
        .map(|region| match region_file_size(transport, region) {
            Some(bytes) => format!("{} ({})", region.name, megabytes(bytes)),
            None => format!("{} (size unknown)", region.name),
        })
        .collect();
    let question = format!(
        "This route needs map data that is not on this computer yet: {}.\n\
         Press Enter to download it, or Esc to ride without it (no forests or fields).",
        listed.join(", ")
    );
    if !context.ask(question) {
        notices.push(format!("The map data was not downloaded. {WITHOUT_MAP}"));
        return;
    }

    let sender = context.sender;
    for (number, region) in regions.iter().enumerate() {
        let label = format!("{} ({} of {})", region.name, number + 1, regions.len());
        // Report every 2 MB or so, not every block read.
        let last_reported = Mutex::new(u64::MAX);
        let outcome = fetch_region_file(
            store,
            transport,
            settings,
            region,
            &|progress| {
                let mut last = last_reported
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let step = progress.downloaded / 2_000_000;
                if *last == step {
                    return;
                }
                *last = step;
                let so_far = megabytes(progress.downloaded);
                let _ = sender.send(PrepareEvent::Status(match progress.total {
                    Some(total) => format!(
                        "Downloading map data, {label}: {so_far} of {}. Press Esc to stop.",
                        megabytes(total)
                    ),
                    None => {
                        format!("Downloading map data, {label}: {so_far}. Press Esc to stop.")
                    }
                }));
            },
            context.cancel,
            &std::thread::sleep,
            now_unix_s(),
        );
        match outcome {
            RegionOutcome::Downloaded { .. } => {}
            RegionOutcome::Failed(reason) => notices.push(format!(
                "Map data for {} could not be downloaded: {reason}",
                region.name
            )),
            RegionOutcome::Cancelled => {
                notices.push(format!(
                    "The download of map data for {} was stopped. It will continue from where it stopped next time.",
                    region.name
                ));
                return;
            }
        }
    }
}

fn now_unix_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_route_is_identified_by_its_contents() {
        assert_eq!(key_of(b"same"), key_of(b"same"));
        assert_ne!(key_of(b"same"), key_of(b"different"));
        assert_eq!(key_of(b"").len(), 16);
        // SHA-256 of the empty string starts e3b0c442 98fc1c14.
        assert_eq!(key_of(b""), "e3b0c44298fc1c14");
    }

    #[test]
    fn the_seed_follows_the_route() {
        assert_eq!(seed_from("00000000000000ff"), 255);
        assert_ne!(seed_from(&key_of(b"a")), seed_from(&key_of(b"b")));
        assert_eq!(seed_from("not hex"), 0);
    }

    #[test]
    fn map_data_files_are_named_after_the_route_and_the_format() {
        let store = DataStore::new("data");
        let path = area_path(&store, "0123456789abcdef");
        let expected = Path::new("data")
            .join("osm")
            .join("areas")
            .join(format!("0123456789abcdef-v{FORMAT_VERSION}.ekmap"));
        assert_eq!(path, expected);
    }

    #[test]
    fn sizes_are_shown_in_megabytes() {
        assert_eq!(megabytes(277_000_000), "277 MB");
        assert_eq!(megabytes(3_507_910), "4 MB");
        assert_eq!(megabytes(10), "1 MB");
    }
}
