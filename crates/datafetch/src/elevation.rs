//! Downloading elevation tiles.

use std::collections::VecDeque;
use std::io::Read;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ekagen_datastore::{DataStore, ElevationEntry, ElevationStatus, Manifest};
use ekagen_terrain::TileId;
use flate2::read::GzDecoder;

use crate::{FetchSettings, Transport};

/// The size every tile must have once uncompressed (spec 4.3).
const TILE_BYTES: usize = 25_934_402;

/// What happened to one tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileOutcome {
    /// The tile was downloaded, verified and stored.
    Downloaded,
    /// The provider has no tile here. This is recorded, so the tile is not
    /// asked for again.
    NoData,
    /// The tile could not be fetched. The string says why.
    Failed(String),
    /// The download was cancelled before this tile was fetched.
    Cancelled,
}

/// A step in a download, for showing progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElevationProgress {
    /// A tile's download is starting.
    Started { tile: TileId },
    /// A tile is finished, one way or another.
    Finished { tile: TileId, outcome: TileOutcome },
}

/// The result of a download: every requested tile and what happened to it,
/// in the order the tiles were given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FetchReport {
    pub outcomes: Vec<(TileId, TileOutcome)>,
    /// A problem saving the catalogue, if there was one. The tiles
    /// themselves are still on disk.
    pub manifest_error: Option<String>,
}

impl FetchReport {
    /// Whether every tile was either stored or confirmed absent.
    pub fn is_complete(&self) -> bool {
        self.outcomes
            .iter()
            .all(|(_, outcome)| matches!(outcome, TileOutcome::Downloaded | TileOutcome::NoData))
    }
}

/// The URL of a tile under `base_url`.
pub fn tile_url(base_url: &str, tile: TileId) -> String {
    format!(
        "{}/{}/{}.hgt.gz",
        base_url.trim_end_matches('/'),
        tile.lat_folder(),
        tile.name()
    )
}

/// The tiles among `tiles` that still need to be downloaded: not on disk,
/// and not already known to have no data.
pub fn missing_elevation_tiles(
    store: &DataStore,
    manifest: &Manifest,
    tiles: &[TileId],
) -> Vec<TileId> {
    tiles
        .iter()
        .copied()
        .filter(|&tile| {
            let known_absent = manifest
                .elevation(tile)
                .is_some_and(|entry| entry.status == ElevationStatus::NoData);
            !known_absent && !store.elevation_tile_path(tile).is_file()
        })
        .collect()
}

/// Downloads `tiles`, stores the ones that verify, and records the results
/// in the catalogue.
///
/// Call [`missing_elevation_tiles`] first; this function fetches everything
/// it is given.
///
/// - `progress` is called as each tile starts and finishes, possibly from
///   several threads.
/// - Setting `cancel` stops the download after the tiles already in flight.
/// - `sleep` is how the function waits between retries, and `now_unix_s` is
///   the time recorded in the catalogue. Both are parameters so that tests
///   need neither a real clock nor real waiting.
pub fn fetch_elevation_tiles(
    store: &DataStore,
    transport: &dyn Transport,
    settings: &FetchSettings,
    tiles: &[TileId],
    progress: &(dyn Fn(ElevationProgress) + Sync),
    cancel: &AtomicBool,
    sleep: &(dyn Fn(Duration) + Sync),
    now_unix_s: u64,
) -> FetchReport {
    let queue: Mutex<VecDeque<(usize, TileId)>> =
        Mutex::new(tiles.iter().copied().enumerate().collect());
    let results: Mutex<Vec<Option<TileOutcome>>> = Mutex::new(vec![None; tiles.len()]);

    let worker = || {
        loop {
            let next = lock(&queue).pop_front();
            let Some((index, tile)) = next else {
                return;
            };
            let outcome = if cancel.load(Ordering::Relaxed) {
                TileOutcome::Cancelled
            } else {
                progress(ElevationProgress::Started { tile });
                fetch_one(store, transport, settings, tile, cancel, sleep)
            };
            progress(ElevationProgress::Finished {
                tile,
                outcome: outcome.clone(),
            });
            lock(&results)[index] = Some(outcome);
        }
    };
    let workers = settings.concurrency.clamp(1, tiles.len().max(1));
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(worker);
        }
    });

    let outcomes: Vec<(TileId, TileOutcome)> = tiles
        .iter()
        .copied()
        .zip(lock(&results).drain(..))
        .map(|(tile, outcome)| (tile, outcome.unwrap_or(TileOutcome::Cancelled)))
        .collect();

    let manifest_error = record(store, settings, &outcomes, now_unix_s).err();
    FetchReport {
        outcomes,
        manifest_error,
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Adds the tiles that were stored or found absent to the catalogue.
fn record(
    store: &DataStore,
    settings: &FetchSettings,
    outcomes: &[(TileId, TileOutcome)],
    now_unix_s: u64,
) -> Result<(), String> {
    let changes: Vec<(TileId, ElevationStatus)> = outcomes
        .iter()
        .filter_map(|(tile, outcome)| match outcome {
            TileOutcome::Downloaded => Some((*tile, ElevationStatus::Present)),
            TileOutcome::NoData => Some((*tile, ElevationStatus::NoData)),
            TileOutcome::Failed(_) | TileOutcome::Cancelled => None,
        })
        .collect();
    if changes.is_empty() {
        return Ok(());
    }
    let mut manifest = store.load_manifest().map_err(|error| error.to_string())?;
    for (tile, status) in changes {
        manifest.set_elevation(
            tile,
            ElevationEntry {
                status,
                source: settings.elevation_base_url.clone(),
                fetched_at_unix_s: now_unix_s,
            },
        );
    }
    store
        .save_manifest(&manifest)
        .map_err(|error| error.to_string())
}

/// Fetches, verifies and stores one tile, retrying as the settings allow.
fn fetch_one(
    store: &DataStore,
    transport: &dyn Transport,
    settings: &FetchSettings,
    tile: TileId,
    cancel: &AtomicBool,
    sleep: &(dyn Fn(Duration) + Sync),
) -> TileOutcome {
    let url = tile_url(&settings.elevation_base_url, tile);
    let attempts = settings.max_attempts.max(1);
    let mut last_error = String::new();
    for attempt in 0..attempts {
        if attempt > 0 {
            // Wait longer before each further attempt.
            sleep(settings.retry_backoff * 2u32.pow(attempt - 1));
        }
        if cancel.load(Ordering::Relaxed) {
            return TileOutcome::Cancelled;
        }
        match attempt_tile(transport, &url) {
            Attempt::Tile(hgt) => {
                return match store.write_elevation_tile(tile, &hgt) {
                    Ok(()) => TileOutcome::Downloaded,
                    // A full or read-only disk will not fix itself.
                    Err(error) => TileOutcome::Failed(format!("could not save the tile: {error}")),
                };
            }
            Attempt::NoData => return TileOutcome::NoData,
            Attempt::GiveUp(error) => return TileOutcome::Failed(error),
            Attempt::Retry(error) => last_error = error,
        }
    }
    TileOutcome::Failed(last_error)
}

enum Attempt {
    /// The verified, uncompressed tile.
    Tile(Vec<u8>),
    /// The provider says there is no such tile.
    NoData,
    /// A failure worth trying again.
    Retry(String),
    /// A failure that trying again will not fix.
    GiveUp(String),
}

fn attempt_tile(transport: &dyn Transport, url: &str) -> Attempt {
    let response = match transport.get(url) {
        Ok(response) => response,
        Err(error) => return Attempt::Retry(error.to_string()),
    };
    match response.status {
        200 => match decompress_tile(&response.body) {
            Ok(hgt) => Attempt::Tile(hgt),
            // A truncated or corrupted download: discard it and fetch it
            // again.
            Err(error) => Attempt::Retry(error),
        },
        404 => Attempt::NoData,
        // Too many requests, or a problem on the server's side.
        429 | 500..=599 => Attempt::Retry(format!("the server answered {}", response.status)),
        status => Attempt::GiveUp(format!("the server answered {status}")),
    }
}

/// Uncompresses a downloaded tile and checks that it is one: valid gzip,
/// and exactly the size of a one-arc-second tile.
fn decompress_tile(gz: &[u8]) -> Result<Vec<u8>, String> {
    let mut hgt = Vec::with_capacity(TILE_BYTES);
    // Read one byte past the expected size, so that an oversized file is
    // noticed without uncompressing all of it.
    GzDecoder::new(gz)
        .take(TILE_BYTES as u64 + 1)
        .read_to_end(&mut hgt)
        .map_err(|error| format!("the download is not valid gzip: {error}"))?;
    if hgt.len() != TILE_BYTES {
        return Err(format!(
            "the tile has the wrong size ({} bytes instead of {TILE_BYTES})",
            hgt.len()
        ));
    }
    Ok(hgt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HttpResponse, TransportError};
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::collections::HashMap;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::OnceLock;

    /// A folder under the system temp directory that is removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "ekagen-datafetch-test-{name}-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }

        fn store(&self) -> DataStore {
            DataStore::new(&self.0)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A stand-in server: for each URL, a list of responses handed out one
    /// per request, the last one repeating. Unknown URLs answer 404.
    #[derive(Default)]
    struct FakeTransport {
        responses: Mutex<HashMap<String, Vec<Result<HttpResponse, TransportError>>>>,
        requests: Mutex<Vec<String>>,
    }

    impl FakeTransport {
        fn with(self, url: &str, responses: Vec<Result<HttpResponse, TransportError>>) -> Self {
            lock(&self.responses).insert(url.to_owned(), responses);
            self
        }

        fn requests(&self) -> Vec<String> {
            lock(&self.requests).clone()
        }
    }

    impl Transport for FakeTransport {
        fn get(&self, url: &str) -> Result<HttpResponse, TransportError> {
            lock(&self.requests).push(url.to_owned());
            let mut responses = lock(&self.responses);
            match responses.get_mut(url) {
                Some(list) if list.len() > 1 => list.remove(0),
                Some(list) => list[0].clone(),
                None => Ok(HttpResponse {
                    status: 404,
                    body: Vec::new(),
                }),
            }
        }

        fn head(&self, _: &str) -> Result<crate::FileInfo, TransportError> {
            unreachable!("tiles are fetched with GET")
        }

        fn get_stream(
            &self,
            _: &str,
            _: Option<u64>,
            _: Option<&str>,
        ) -> Result<crate::StreamResponse, TransportError> {
            unreachable!("tiles are fetched with GET")
        }
    }

    const BASE: &str = "https://tiles.invalid/skadi";

    fn settings() -> FetchSettings {
        FetchSettings {
            elevation_base_url: BASE.to_owned(),
            ..FetchSettings::default()
        }
    }

    fn tile(lat: i16, lon: i16) -> TileId {
        TileId::from_corner(lat, lon).expect("a valid tile")
    }

    fn url(tile: TileId) -> String {
        tile_url(BASE, tile)
    }

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(bytes).expect("writing to memory");
        encoder.finish().expect("writing to memory")
    }

    /// A valid compressed tile. Built once, because it is 26 MB of zeros.
    fn good_tile() -> Vec<u8> {
        static TILE: OnceLock<Vec<u8>> = OnceLock::new();
        TILE.get_or_init(|| gzip(&vec![0u8; TILE_BYTES])).clone()
    }

    fn ok(body: Vec<u8>) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse { status: 200, body })
    }

    fn status(status: u16) -> Result<HttpResponse, TransportError> {
        Ok(HttpResponse {
            status,
            body: Vec::new(),
        })
    }

    /// Runs a fetch with no real waiting, returning the report and the
    /// waits that were asked for.
    fn fetch(
        store: &DataStore,
        transport: &FakeTransport,
        tiles: &[TileId],
        cancel: &AtomicBool,
    ) -> (FetchReport, Vec<Duration>) {
        let sleeps = Mutex::new(Vec::new());
        let report = fetch_elevation_tiles(
            store,
            transport,
            &settings(),
            tiles,
            &|_| {},
            cancel,
            &|duration| lock(&sleeps).push(duration),
            1_798_675_200,
        );
        let sleeps = lock(&sleeps).clone();
        (report, sleeps)
    }

    #[test]
    fn urls_follow_the_provider_layout() {
        assert_eq!(
            tile_url(
                "https://s3.amazonaws.com/elevation-tiles-prod/skadi",
                tile(38, 140)
            ),
            "https://s3.amazonaws.com/elevation-tiles-prod/skadi/N38/N38E140.hgt.gz"
        );
        assert_eq!(
            tile_url("https://example.invalid/base/", tile(-60, -45)),
            "https://example.invalid/base/S60/S60W045.hgt.gz"
        );
    }

    #[test]
    fn a_good_tile_is_stored_and_recorded() {
        let temp = TempDir::new("good");
        let store = temp.store();
        let wanted = tile(38, 140);
        let transport = FakeTransport::default().with(&url(wanted), vec![ok(good_tile())]);

        let (report, sleeps) = fetch(&store, &transport, &[wanted], &AtomicBool::new(false));

        assert_eq!(report.outcomes, [(wanted, TileOutcome::Downloaded)]);
        assert!(report.is_complete());
        assert_eq!(report.manifest_error, None);
        assert!(sleeps.is_empty());
        let stored = std::fs::metadata(store.elevation_tile_path(wanted)).expect("the tile exists");
        assert_eq!(stored.len(), TILE_BYTES as u64);
        let manifest = store.load_manifest().expect("the catalogue can be read");
        let entry = manifest.elevation(wanted).expect("the tile is recorded");
        assert_eq!(entry.status, ElevationStatus::Present);
        assert_eq!(entry.source, BASE);
        assert_eq!(entry.fetched_at_unix_s, 1_798_675_200);
    }

    #[test]
    fn a_missing_tile_is_recorded_and_not_asked_for_again() {
        let temp = TempDir::new("no-data");
        let store = temp.store();
        let wanted = tile(0, -30);
        let transport = FakeTransport::default();

        let (report, _) = fetch(&store, &transport, &[wanted], &AtomicBool::new(false));

        assert_eq!(report.outcomes, [(wanted, TileOutcome::NoData)]);
        assert!(report.is_complete());
        assert_eq!(transport.requests().len(), 1, "a 404 is not retried");
        let manifest = store.load_manifest().expect("the catalogue can be read");
        assert!(missing_elevation_tiles(&store, &manifest, &[wanted]).is_empty());
    }

    #[test]
    fn only_tiles_that_are_not_on_disk_are_missing() {
        let temp = TempDir::new("missing");
        let store = temp.store();
        let (present, absent) = (tile(38, 140), tile(38, 141));
        store
            .write_elevation_tile(present, b"already here")
            .expect("the tile can be written");

        let missing = missing_elevation_tiles(&store, &Manifest::default(), &[present, absent]);

        assert_eq!(missing, [absent]);
    }

    #[test]
    fn failures_are_retried_with_growing_waits() {
        let temp = TempDir::new("retry");
        let store = temp.store();
        let wanted = tile(38, 140);
        let transport = FakeTransport::default().with(
            &url(wanted),
            vec![
                Err(TransportError("connection reset".to_owned())),
                status(503),
                ok(good_tile()),
            ],
        );

        let (report, sleeps) = fetch(&store, &transport, &[wanted], &AtomicBool::new(false));

        assert_eq!(report.outcomes, [(wanted, TileOutcome::Downloaded)]);
        assert_eq!(transport.requests().len(), 3);
        assert_eq!(sleeps, [Duration::from_secs(2), Duration::from_secs(4)]);
    }

    #[test]
    fn gives_up_after_three_attempts_and_stores_nothing() {
        let temp = TempDir::new("give-up");
        let store = temp.store();
        let wanted = tile(38, 140);
        let transport = FakeTransport::default().with(
            &url(wanted),
            vec![Err(TransportError("no route to host".to_owned()))],
        );

        let (report, _) = fetch(&store, &transport, &[wanted], &AtomicBool::new(false));

        assert_eq!(
            report.outcomes,
            [(wanted, TileOutcome::Failed("no route to host".to_owned()))]
        );
        assert!(!report.is_complete());
        assert_eq!(transport.requests().len(), 3);
        assert!(!store.elevation_tile_path(wanted).exists());
        assert!(!store.manifest_path().exists(), "nothing to record");
    }

    #[test]
    fn damaged_downloads_are_discarded_and_fetched_again() {
        let temp = TempDir::new("damaged");
        let store = temp.store();
        let wanted = tile(38, 140);
        let truncated = good_tile()[..1000].to_vec();
        let wrong_size = gzip(&vec![0u8; 1201 * 1201 * 2]);
        let transport = FakeTransport::default().with(
            &url(wanted),
            vec![ok(truncated), ok(wrong_size), ok(b"not gzip".to_vec())],
        );

        let (report, _) = fetch(&store, &transport, &[wanted], &AtomicBool::new(false));

        assert!(matches!(report.outcomes[0].1, TileOutcome::Failed(_)));
        assert_eq!(transport.requests().len(), 3);
        assert!(!store.elevation_tile_path(wanted).exists());
    }

    #[test]
    fn refusals_are_not_retried() {
        let temp = TempDir::new("refused");
        let store = temp.store();
        let wanted = tile(38, 140);
        let transport = FakeTransport::default().with(&url(wanted), vec![status(403)]);

        let (report, sleeps) = fetch(&store, &transport, &[wanted], &AtomicBool::new(false));

        assert_eq!(
            report.outcomes,
            [(
                wanted,
                TileOutcome::Failed("the server answered 403".to_owned())
            )]
        );
        assert_eq!(transport.requests().len(), 1);
        assert!(sleeps.is_empty());
    }

    #[test]
    fn one_failure_does_not_stop_the_other_tiles() {
        let temp = TempDir::new("mixed");
        let store = temp.store();
        let (good, bad, sea) = (tile(38, 140), tile(38, 141), tile(0, -30));
        let transport = FakeTransport::default()
            .with(&url(good), vec![ok(good_tile())])
            .with(&url(bad), vec![status(500)]);

        let (report, _) = fetch(
            &store,
            &transport,
            &[good, bad, sea],
            &AtomicBool::new(false),
        );

        assert_eq!(report.outcomes[0], (good, TileOutcome::Downloaded));
        assert!(matches!(report.outcomes[1], (tile, TileOutcome::Failed(_)) if tile == bad));
        assert_eq!(report.outcomes[2], (sea, TileOutcome::NoData));
        let manifest = store.load_manifest().expect("the catalogue can be read");
        assert!(manifest.elevation(good).is_some());
        assert!(manifest.elevation(bad).is_none());
        assert!(manifest.elevation(sea).is_some());
    }

    #[test]
    fn cancelling_fetches_nothing() {
        let temp = TempDir::new("cancel");
        let store = temp.store();
        let tiles = [tile(38, 140), tile(38, 141)];
        let transport = FakeTransport::default();

        let (report, _) = fetch(&store, &transport, &tiles, &AtomicBool::new(true));

        assert!(
            report
                .outcomes
                .iter()
                .all(|(_, outcome)| *outcome == TileOutcome::Cancelled)
        );
        assert!(!report.is_complete());
        assert!(transport.requests().is_empty());
    }

    #[test]
    fn progress_is_reported_for_every_tile() {
        let temp = TempDir::new("progress");
        let store = temp.store();
        let wanted = tile(38, 140);
        let transport = FakeTransport::default().with(&url(wanted), vec![ok(good_tile())]);
        let events = Mutex::new(Vec::new());

        fetch_elevation_tiles(
            &store,
            &transport,
            &settings(),
            &[wanted],
            &|event| lock(&events).push(event),
            &AtomicBool::new(false),
            &|_| {},
            0,
        );

        assert_eq!(
            *lock(&events),
            [
                ElevationProgress::Started { tile: wanted },
                ElevationProgress::Finished {
                    tile: wanted,
                    outcome: TileOutcome::Downloaded
                },
            ]
        );
    }

    #[test]
    fn an_empty_request_does_nothing() {
        let temp = TempDir::new("empty");
        let (report, _) = fetch(
            &temp.store(),
            &FakeTransport::default(),
            &[],
            &AtomicBool::new(false),
        );
        assert!(report.outcomes.is_empty());
        assert!(report.is_complete());
    }
}
