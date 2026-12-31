//! Downloading region files of map data.
//!
//! Region files are large: hundreds of megabytes, sometimes gigabytes. So
//! they are written to disk as they arrive, an interrupted download is
//! continued rather than restarted, and the finished file is checked
//! against the checksum the provider publishes (spec 4.5.3).

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ekagen_datastore::{DataStore, RegionEntry};
use md5::{Digest, Md5};

use crate::regions::Region;
use crate::{FetchSettings, Transport};

/// How much is read from the network at a time, in bytes.
const CHUNK_BYTES: usize = 256 * 1024;

/// What happened to a region file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionOutcome {
    /// The file was downloaded, verified and stored.
    Downloaded { bytes: u64 },
    /// The file could not be fetched. The string says why. Whatever
    /// arrived is kept, so that the next try continues from there.
    Failed(String),
    /// The download was cancelled. Whatever arrived is kept.
    Cancelled,
}

/// How far a download has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionProgress {
    /// Bytes on disk so far.
    pub downloaded: u64,
    /// The size of the whole file, if the server said.
    pub total: Option<u64>,
}

/// The size of a region's file in bytes, as the server reports it, without
/// downloading it. `None` if the server did not say.
pub fn region_file_size(transport: &dyn Transport, region: &Region) -> Option<u64> {
    let info = transport.head(&region.pbf_url).ok()?;
    (info.status == 200)
        .then_some(info.content_length)
        .flatten()
}

fn final_path(store: &DataStore, region: &Region) -> PathBuf {
    store.regions_dir().join(region.file_name())
}

/// The file a download is written to until it is complete.
fn partial_path(store: &DataStore, region: &Region) -> PathBuf {
    store
        .regions_dir()
        .join(format!("{}.part", region.file_name()))
}

/// The file recording which version of the region file a partial download
/// belongs to.
fn partial_tag_path(store: &DataStore, region: &Region) -> PathBuf {
    store
        .regions_dir()
        .join(format!("{}.part.etag", region.file_name()))
}

/// Downloads a region's file, verifies it, stores it, and records it in
/// the catalogue.
///
/// - `progress` is called as data arrives.
/// - Setting `cancel` stops the download; what has arrived stays on disk
///   and the next call continues from there.
/// - `sleep` is how the function waits between retries, and `now_unix_s`
///   is the time recorded in the catalogue.
pub fn fetch_region_file(
    store: &DataStore,
    transport: &dyn Transport,
    settings: &FetchSettings,
    region: &Region,
    progress: &(dyn Fn(RegionProgress) + Sync),
    cancel: &AtomicBool,
    sleep: &(dyn Fn(Duration) + Sync),
    now_unix_s: u64,
) -> RegionOutcome {
    if let Err(error) = std::fs::create_dir_all(store.regions_dir()) {
        return RegionOutcome::Failed(format!("could not create the data folder: {error}"));
    }
    let attempts = settings.max_attempts.max(1);
    let mut last_error = String::new();
    for attempt in 0..attempts {
        if attempt > 0 {
            sleep(settings.retry_backoff * 2u32.pow(attempt - 1));
        }
        if cancel.load(Ordering::Relaxed) {
            return RegionOutcome::Cancelled;
        }
        match attempt_download(store, transport, region, progress, cancel) {
            Attempt::Complete { data_date } => {
                return finish(store, transport, region, data_date, now_unix_s);
            }
            Attempt::Cancelled => return RegionOutcome::Cancelled,
            Attempt::GiveUp(error) => return RegionOutcome::Failed(error),
            Attempt::Retry(error) => last_error = error,
        }
    }
    RegionOutcome::Failed(last_error)
}

enum Attempt {
    /// The partial file now holds the whole download.
    Complete {
        data_date: Option<String>,
    },
    Cancelled,
    Retry(String),
    GiveUp(String),
}

/// One attempt: continues the partial file if there is one, or starts it.
fn attempt_download(
    store: &DataStore,
    transport: &dyn Transport,
    region: &Region,
    progress: &(dyn Fn(RegionProgress) + Sync),
    cancel: &AtomicBool,
) -> Attempt {
    let partial = partial_path(store, region);
    let tag_path = partial_tag_path(store, region);
    let existing = std::fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    let tag = std::fs::read_to_string(&tag_path).ok();
    // Continue only if we know which version the partial file belongs to.
    let resume = (existing > 0 && tag.is_some()).then_some(existing);

    let response = match transport.get_stream(&region.pbf_url, resume, tag.as_deref()) {
        Ok(response) => response,
        Err(error) => return Attempt::Retry(error.to_string()),
    };
    let info = response.info;
    let (mut file, mut downloaded) = match (info.status, resume) {
        // The server is sending the rest of the same file.
        (206, Some(offset)) => match OpenOptions::new().append(true).open(&partial) {
            Ok(file) => (file, offset),
            Err(error) => return Attempt::GiveUp(format!("could not write the file: {error}")),
        },
        // The whole file: either a fresh start, or the file changed on the
        // server since the partial download, which is then discarded.
        (200, _) => {
            match &info.etag {
                Some(etag) => {
                    if let Err(error) = std::fs::write(&tag_path, etag) {
                        return Attempt::GiveUp(format!("could not write the file: {error}"));
                    }
                }
                None => {
                    let _ = std::fs::remove_file(&tag_path);
                }
            }
            match File::create(&partial) {
                Ok(file) => (file, 0),
                Err(error) => return Attempt::GiveUp(format!("could not write the file: {error}")),
            }
        }
        // Nothing left to send: the partial file is already complete.
        (416, Some(_)) => {
            return Attempt::Complete {
                data_date: info.last_modified,
            };
        }
        (429 | 500..=599, _) => {
            return Attempt::Retry(format!("the server answered {}", info.status));
        }
        (status, _) => return Attempt::GiveUp(format!("the server answered {status}")),
    };
    let total = info.content_length.map(|length| downloaded + length);
    progress(RegionProgress { downloaded, total });

    let mut body = response.body;
    let mut buffer = vec![0u8; CHUNK_BYTES];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Attempt::Cancelled;
        }
        let read = match body.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => return Attempt::Retry(format!("the download was interrupted: {error}")),
        };
        if let Err(error) = file.write_all(&buffer[..read]) {
            return Attempt::GiveUp(format!("could not write the file: {error}"));
        }
        downloaded += read as u64;
        progress(RegionProgress { downloaded, total });
    }
    if let Err(error) = file.sync_all() {
        return Attempt::GiveUp(format!("could not write the file: {error}"));
    }
    if let Some(total) = total
        && downloaded < total
    {
        return Attempt::Retry(format!(
            "the download stopped early ({downloaded} of {total} bytes)"
        ));
    }
    Attempt::Complete {
        data_date: info.last_modified,
    }
}

/// Verifies the completed partial file, moves it into place and records
/// it.
fn finish(
    store: &DataStore,
    transport: &dyn Transport,
    region: &Region,
    data_date: Option<String>,
    now_unix_s: u64,
) -> RegionOutcome {
    let partial = partial_path(store, region);
    let discard = || {
        let _ = std::fs::remove_file(&partial);
        let _ = std::fs::remove_file(partial_tag_path(store, region));
    };

    match expected_md5(transport, region) {
        Ok(expected) => match md5_of(&partial) {
            Ok(actual) if actual == expected => {}
            Ok(_) => {
                // A damaged file must not be continued from.
                discard();
                return RegionOutcome::Failed(
                    "the downloaded file is damaged (its checksum does not match)".to_owned(),
                );
            }
            Err(error) => {
                return RegionOutcome::Failed(format!("could not read the file: {error}"));
            }
        },
        Err(error) => {
            return RegionOutcome::Failed(format!("the checksum could not be fetched: {error}"));
        }
    }

    let bytes = std::fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    if let Err(error) = std::fs::rename(&partial, final_path(store, region)) {
        return RegionOutcome::Failed(format!("could not save the file: {error}"));
    }
    let _ = std::fs::remove_file(partial_tag_path(store, region));

    let recorded = store
        .load_manifest()
        .map_err(|error| error.to_string())
        .and_then(|mut manifest| {
            manifest.set_region(
                &region.id,
                RegionEntry {
                    file: region.file_name(),
                    source: region.pbf_url.clone(),
                    data_date,
                    bytes,
                    fetched_at_unix_s: now_unix_s,
                },
            );
            store
                .save_manifest(&manifest)
                .map_err(|error| error.to_string())
        });
    match recorded {
        Ok(()) => RegionOutcome::Downloaded { bytes },
        Err(error) => RegionOutcome::Failed(format!(
            "the file was saved, but the data catalogue could not be updated: {error}"
        )),
    }
}

/// The checksum the provider publishes for the region's file: the first
/// word of `<file>.md5`, in lower case.
fn expected_md5(transport: &dyn Transport, region: &Region) -> Result<String, String> {
    let response = transport
        .get(&format!("{}.md5", region.pbf_url))
        .map_err(|error| error.to_string())?;
    if response.status != 200 {
        return Err(format!("the server answered {}", response.status));
    }
    let text = String::from_utf8_lossy(&response.body);
    let checksum = text.split_whitespace().next().unwrap_or("").to_lowercase();
    let valid = checksum.len() == 32 && checksum.chars().all(|c| c.is_ascii_hexdigit());
    if valid {
        Ok(checksum)
    } else {
        Err("the checksum file is not in the expected format".to_owned())
    }
}

/// The MD5 checksum of a file, as lower-case hexadecimal.
fn md5_of(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Md5::new();
    let mut buffer = vec![0u8; CHUNK_BYTES];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::regions::RegionIndex;
    use crate::regions::test_support::INDEX_JSON;
    use crate::{FileInfo, HttpResponse, StreamResponse, TransportError};
    use std::io::Cursor;
    use std::sync::Mutex;

    /// A folder under the system temp directory that is removed on drop.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("ekagen-region-test-{name}-{}", std::process::id()));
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

    fn region() -> Region {
        RegionIndex::from_json(INDEX_JSON)
            .expect("a valid list")
            .get("north")
            .expect("listed")
            .clone()
    }

    fn md5_hex(bytes: &[u8]) -> String {
        Md5::digest(bytes)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    /// A reader that yields `data` and then fails, like a dropped
    /// connection.
    struct Dropping(Cursor<Vec<u8>>);

    impl Read for Dropping {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            match self.0.read(buffer)? {
                0 => Err(std::io::Error::other("connection reset")),
                read => Ok(read),
            }
        }
    }

    /// A stand-in for Geofabrik serving one file.
    struct FileServer {
        content: Mutex<Vec<u8>>,
        etag: Mutex<String>,
        /// The checksum served, if it should differ from the real one.
        wrong_md5: bool,
        /// How many bytes to send before dropping the connection, once.
        drop_after: Mutex<Option<usize>>,
        /// (resume_from, if_unchanged) of each streamed request.
        requests: Mutex<Vec<(Option<u64>, Option<String>)>>,
    }

    impl FileServer {
        fn new(content: &[u8]) -> Self {
            Self {
                content: Mutex::new(content.to_vec()),
                etag: Mutex::new("\"v1\"".to_owned()),
                wrong_md5: false,
                drop_after: Mutex::new(None),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl Transport for FileServer {
        fn get(&self, url: &str) -> Result<HttpResponse, TransportError> {
            assert!(
                url.ends_with(".osm.pbf.md5"),
                "unexpected request for {url}"
            );
            let checksum = if self.wrong_md5 {
                "0".repeat(32)
            } else {
                md5_hex(&self.content.lock().expect("not poisoned"))
            };
            Ok(HttpResponse {
                status: 200,
                body: format!("{checksum}  north-latest.osm.pbf\n").into_bytes(),
            })
        }

        fn head(&self, _: &str) -> Result<FileInfo, TransportError> {
            Ok(FileInfo {
                status: 200,
                content_length: Some(self.content.lock().expect("not poisoned").len() as u64),
                ..FileInfo::default()
            })
        }

        fn get_stream(
            &self,
            _: &str,
            resume_from: Option<u64>,
            if_unchanged: Option<&str>,
        ) -> Result<StreamResponse, TransportError> {
            self.requests
                .lock()
                .expect("not poisoned")
                .push((resume_from, if_unchanged.map(str::to_owned)));
            let content = self.content.lock().expect("not poisoned").clone();
            let etag = self.etag.lock().expect("not poisoned").clone();
            let same_version = if_unchanged == Some(etag.as_str());
            let (status, start) = match resume_from {
                Some(offset) if same_version && offset as usize >= content.len() => {
                    (416, content.len())
                }
                Some(offset) if same_version => (206, offset as usize),
                _ => (200, 0),
            };
            let remaining = content[start..].to_vec();
            let info = FileInfo {
                status,
                content_length: Some(remaining.len() as u64),
                etag: Some(etag),
                last_modified: Some("Thu, 31 Dec 2026 00:33:49 GMT".to_owned()),
            };
            let body: Box<dyn Read + Send> =
                match self.drop_after.lock().expect("not poisoned").take() {
                    Some(limit) => Box::new(Dropping(Cursor::new(remaining[..limit].to_vec()))),
                    None => Box::new(Cursor::new(remaining)),
                };
            Ok(StreamResponse { info, body })
        }
    }

    fn fetch(store: &DataStore, server: &FileServer, cancel: &AtomicBool) -> RegionOutcome {
        fetch_region_file(
            store,
            server,
            &FetchSettings::default(),
            &region(),
            &|_| {},
            cancel,
            &|_| {},
            1_798_675_200,
        )
    }

    /// Content larger than one read, so that downloads take several steps.
    fn content() -> Vec<u8> {
        (0..CHUNK_BYTES * 3 + 123)
            .map(|i| (i % 251) as u8)
            .collect()
    }

    #[test]
    fn a_file_is_downloaded_verified_and_recorded() {
        let temp = TempDir::new("good");
        let store = temp.store();
        let content = content();
        let server = FileServer::new(&content);

        let outcome = fetch(&store, &server, &AtomicBool::new(false));

        assert_eq!(
            outcome,
            RegionOutcome::Downloaded {
                bytes: content.len() as u64
            }
        );
        let stored = std::fs::read(store.regions_dir().join("north.osm.pbf")).expect("stored");
        assert_eq!(stored, content);
        let manifest = store.load_manifest().expect("readable");
        let entry = manifest.region("north").expect("recorded");
        assert_eq!(entry.file, "north.osm.pbf");
        assert_eq!(entry.bytes, content.len() as u64);
        assert_eq!(
            entry.data_date.as_deref(),
            Some("Thu, 31 Dec 2026 00:33:49 GMT")
        );
        // No leftovers.
        let names: Vec<_> = std::fs::read_dir(store.regions_dir())
            .expect("the folder exists")
            .map(|entry| entry.expect("readable").file_name())
            .collect();
        assert_eq!(names, ["north.osm.pbf"]);
    }

    #[test]
    fn an_interrupted_download_is_continued_not_restarted() {
        let temp = TempDir::new("resume");
        let store = temp.store();
        let content = content();
        let server = FileServer::new(&content);
        let cut = CHUNK_BYTES + 1000;
        *server.drop_after.lock().expect("not poisoned") = Some(cut);

        let outcome = fetch(&store, &server, &AtomicBool::new(false));

        assert_eq!(
            outcome,
            RegionOutcome::Downloaded {
                bytes: content.len() as u64
            }
        );
        let requests = server.requests.lock().expect("not poisoned").clone();
        assert_eq!(
            requests,
            [(None, None), (Some(cut as u64), Some("\"v1\"".to_owned())),]
        );
        let stored = std::fs::read(store.regions_dir().join("north.osm.pbf")).expect("stored");
        assert_eq!(stored, content);
    }

    #[test]
    fn a_partial_download_survives_until_the_next_run() {
        let temp = TempDir::new("next-run");
        let store = temp.store();
        let content = content();

        // First run: the connection drops after 5000 bytes and, with a
        // single attempt allowed, the download gives up.
        let server = FileServer::new(&content);
        *server.drop_after.lock().expect("not poisoned") = Some(5000);
        let failed = fetch_region_file(
            &store,
            &server,
            &FetchSettings {
                max_attempts: 1,
                ..FetchSettings::default()
            },
            &region(),
            &|_| {},
            &AtomicBool::new(false),
            &|_| {},
            0,
        );
        assert!(matches!(failed, RegionOutcome::Failed(_)));
        let partial = store.regions_dir().join("north.osm.pbf.part");
        assert_eq!(std::fs::metadata(&partial).expect("kept").len(), 5000);

        // Second run continues from byte 5000.
        server.requests.lock().expect("not poisoned").clear();
        let outcome = fetch(&store, &server, &AtomicBool::new(false));
        assert!(matches!(outcome, RegionOutcome::Downloaded { .. }));
        assert_eq!(
            server.requests.lock().expect("not poisoned")[0],
            (Some(5000), Some("\"v1\"".to_owned()))
        );
        let stored = std::fs::read(store.regions_dir().join("north.osm.pbf")).expect("stored");
        assert_eq!(stored, content);
    }

    #[test]
    fn a_file_that_changed_on_the_server_is_downloaded_from_the_start() {
        let temp = TempDir::new("changed");
        let store = temp.store();
        let old = content();
        let server = FileServer::new(&old);
        *server.drop_after.lock().expect("not poisoned") = Some(7000);
        let failed = fetch_region_file(
            &store,
            &server,
            &FetchSettings {
                max_attempts: 1,
                ..FetchSettings::default()
            },
            &region(),
            &|_| {},
            &AtomicBool::new(false),
            &|_| {},
            0,
        );
        assert!(matches!(failed, RegionOutcome::Failed(_)));

        // The provider publishes a new version before the next run.
        let new: Vec<u8> = old.iter().map(|byte| byte.wrapping_add(1)).collect();
        *server.content.lock().expect("not poisoned") = new.clone();
        *server.etag.lock().expect("not poisoned") = "\"v2\"".to_owned();

        let outcome = fetch(&store, &server, &AtomicBool::new(false));

        assert!(matches!(outcome, RegionOutcome::Downloaded { .. }));
        let stored = std::fs::read(store.regions_dir().join("north.osm.pbf")).expect("stored");
        assert_eq!(stored, new, "no bytes of the old version are mixed in");
    }

    #[test]
    fn a_damaged_file_is_rejected_and_discarded() {
        let temp = TempDir::new("damaged");
        let store = temp.store();
        let mut server = FileServer::new(&content());
        server.wrong_md5 = true;

        let outcome = fetch(&store, &server, &AtomicBool::new(false));

        assert!(matches!(outcome, RegionOutcome::Failed(reason) if reason.contains("checksum")));
        assert!(!store.regions_dir().join("north.osm.pbf").exists());
        assert!(!store.regions_dir().join("north.osm.pbf.part").exists());
        assert!(
            store
                .load_manifest()
                .expect("readable")
                .region("north")
                .is_none()
        );
    }

    #[test]
    fn cancelling_keeps_what_has_arrived() {
        let temp = TempDir::new("cancel");
        let store = temp.store();
        let server = FileServer::new(&content());
        let cancel = AtomicBool::new(false);

        let outcome = fetch_region_file(
            &store,
            &server,
            &FetchSettings::default(),
            &region(),
            // Cancel as soon as the first data has arrived.
            &|progress| {
                if progress.downloaded > 0 {
                    cancel.store(true, Ordering::Relaxed);
                }
            },
            &cancel,
            &|_| {},
            0,
        );

        assert_eq!(outcome, RegionOutcome::Cancelled);
        let partial = store.regions_dir().join("north.osm.pbf.part");
        assert!(std::fs::metadata(&partial).expect("kept").len() > 0);
        assert!(!store.regions_dir().join("north.osm.pbf").exists());
    }

    #[test]
    fn progress_reports_the_total_and_ends_at_it() {
        let temp = TempDir::new("progress");
        let content = content();
        let server = FileServer::new(&content);
        let seen = Mutex::new(Vec::new());

        fetch_region_file(
            &temp.store(),
            &server,
            &FetchSettings::default(),
            &region(),
            &|progress| seen.lock().expect("not poisoned").push(progress),
            &AtomicBool::new(false),
            &|_| {},
            0,
        );

        let seen = seen.lock().expect("not poisoned");
        let total = Some(content.len() as u64);
        assert_eq!(
            seen.first(),
            Some(&RegionProgress {
                downloaded: 0,
                total
            })
        );
        assert_eq!(
            seen.last(),
            Some(&RegionProgress {
                downloaded: content.len() as u64,
                total
            })
        );
        assert!(
            seen.windows(2)
                .all(|pair| pair[0].downloaded <= pair[1].downloaded)
        );
    }

    #[test]
    fn the_size_can_be_asked_without_downloading() {
        let content = content();
        let server = FileServer::new(&content);
        assert_eq!(
            region_file_size(&server, &region()),
            Some(content.len() as u64)
        );
        assert!(server.requests.lock().expect("not poisoned").is_empty());
    }
}
