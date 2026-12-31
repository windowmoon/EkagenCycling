//! Downloads and verifies the data the application needs.
//!
//! Two kinds of data are fetched: elevation tiles (see [`fetch_elevation_tiles`])
//! and OpenStreetMap region files from Geofabrik (see [`RegionIndex`] and
//! [`fetch_region_file`]).
//!
//! The servers are free services run by third parties, so this crate is
//! careful with them (spec 4.5.3): it identifies itself, opens few
//! connections, never fetches what is already on disk, backs off between a
//! small number of retries, and takes its URLs from settings.
//!
//! Everything that touches the network goes through the [`Transport`]
//! trait. Tests use an in-memory transport and never contact a real server.

mod elevation;
mod http;
mod region_download;
mod regions;

pub use elevation::{
    ElevationProgress, FetchReport, TileOutcome, fetch_elevation_tiles, missing_elevation_tiles,
    tile_url,
};
pub use http::UreqTransport;
pub use region_download::{RegionOutcome, RegionProgress, fetch_region_file, region_file_size};
pub use regions::{Region, RegionIndex, RegionIndexError, fetch_region_index};

use std::fmt;
use std::time::Duration;

/// The response to an HTTP GET.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

/// A request that produced no HTTP response at all: no network, a refused
/// connection, a timeout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportError(pub String);

impl fmt::Display for TransportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TransportError {}

/// What a server says about a file, without its contents.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FileInfo {
    pub status: u16,
    /// The size of the response body in bytes, if the server said.
    pub content_length: Option<u64>,
    /// The server's version tag for the file, used to resume a download
    /// only if the file has not changed in the meantime.
    pub etag: Option<String>,
    /// When the file was last changed, as the server words it.
    pub last_modified: Option<String>,
}

/// A response whose body is read piece by piece, for files too large to
/// hold in memory.
pub struct StreamResponse {
    pub info: FileInfo,
    pub body: Box<dyn std::io::Read + Send>,
}

/// Fetches URLs. Redirects are followed.
pub trait Transport: Send + Sync {
    /// Performs an HTTP GET and returns the response whatever its status.
    /// For small files only: the whole body is held in memory.
    fn get(&self, url: &str) -> Result<HttpResponse, TransportError>;

    /// Asks about a file without downloading it (HTTP HEAD).
    fn head(&self, url: &str) -> Result<FileInfo, TransportError>;

    /// Starts an HTTP GET whose body is read as a stream.
    ///
    /// With `resume_from`, asks for the file from that byte on. `if_unchanged`
    /// is the `etag` from the earlier, interrupted download: the server
    /// then sends the rest (status 206) only if the file is still the same,
    /// and the whole file (status 200) otherwise.
    fn get_stream(
        &self,
        url: &str,
        resume_from: Option<u64>,
        if_unchanged: Option<&str>,
    ) -> Result<StreamResponse, TransportError>;
}

/// The settings for downloading.
#[derive(Debug, Clone, PartialEq)]
pub struct FetchSettings {
    /// The base URL of the elevation tiles. A tile's URL is
    /// `<base>/<latitude folder>/<tile name>.hgt.gz`.
    ///
    /// Configurable so that a change of address by the provider does not
    /// need a new release. It is not meant for switching to a different
    /// data set: Terrain Tiles is the only elevation source (spec D-34).
    pub elevation_base_url: String,
    /// How many times one file is tried before giving up.
    pub max_attempts: u32,
    /// The wait before the second attempt. It doubles for each later one.
    pub retry_backoff: Duration,
    /// How many downloads run at once.
    pub concurrency: usize,
    /// The URL of Geofabrik's machine-readable list of regions.
    pub region_index_url: String,
    /// How long a saved copy of that list is used before it is fetched
    /// again, when a download is needed anyway.
    pub region_index_max_age: Duration,
}

impl Default for FetchSettings {
    fn default() -> Self {
        Self {
            elevation_base_url: "https://s3.amazonaws.com/elevation-tiles-prod/skadi".to_owned(),
            max_attempts: 3,
            retry_backoff: Duration::from_secs(2),
            concurrency: 2,
            region_index_url: "https://download.geofabrik.de/index-v1.json".to_owned(),
            region_index_max_age: Duration::from_secs(30 * 24 * 3600),
        }
    }
}

/// The User-Agent sent with every request: the application's name and
/// version and where to reach the project, as the providers ask.
pub fn user_agent() -> String {
    format!(
        "EkagenCycling/{} (+https://github.com/windowmoon/EkagenCycling)",
        env!("CARGO_PKG_VERSION")
    )
}
