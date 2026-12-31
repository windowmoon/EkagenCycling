//! Downloads and verifies the data the application needs.
//!
//! So far this covers elevation tiles only. Map data comes with milestone
//! M4.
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

pub use elevation::{
    ElevationProgress, FetchReport, TileOutcome, fetch_elevation_tiles, missing_elevation_tiles,
    tile_url,
};
pub use http::UreqTransport;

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

/// Fetches URLs.
pub trait Transport: Send + Sync {
    /// Performs an HTTP GET and returns the response whatever its status.
    fn get(&self, url: &str) -> Result<HttpResponse, TransportError>;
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
}

impl Default for FetchSettings {
    fn default() -> Self {
        Self {
            elevation_base_url: "https://s3.amazonaws.com/elevation-tiles-prod/skadi".to_owned(),
            max_attempts: 3,
            retry_backoff: Duration::from_secs(2),
            concurrency: 2,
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
