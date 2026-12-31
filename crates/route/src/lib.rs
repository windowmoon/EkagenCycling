//! Reads GPX and TCX route files and prepares them for riding.
//!
//! Loading a route has two stages:
//!
//! 1. [`parse`] reads the file into a [`RawRoute`]: the points exactly as
//!    the file gives them.
//! 2. [`Route::from_raw`] normalizes those points: it drops duplicates,
//!    resamples the line at a fixed spacing, smooths the elevation, and
//!    works out the gradient.
//!
//! [`load`] does both for a file on disk. [`load_raw`] does only the first,
//! for callers that want to fill in missing elevation before normalizing.
//!
//! The gradient computed here is the one the trainer resistance follows. It
//! comes from the elevation in the route file and from nothing else
//! (spec 4.3, 5.3).

mod error;
mod normalize;
mod parse;

use std::path::Path;

pub use error::RouteError;
pub use normalize::{ElevationSource, NormalizeSettings, Route, RoutePoint};
pub use parse::{RawPoint, RawRoute, RouteFormat, parse};

/// Reads the route file at `path` without normalizing it.
///
/// The format is detected from the contents, not from the file name. If
/// the file does not name the route, the file name (without its extension)
/// is used.
pub fn load_raw(path: &Path) -> Result<RawRoute, RouteError> {
    let bytes = std::fs::read(path).map_err(|source| RouteError::Io {
        path: path.to_owned(),
        source,
    })?;
    let text = String::from_utf8_lossy(&bytes);
    let mut raw = parse(&text)?;
    if raw.name.is_none() {
        raw.name = path
            .file_stem()
            .map(|stem| stem.to_string_lossy().into_owned());
    }
    Ok(raw)
}

/// Reads and normalizes the route file at `path`.
pub fn load(path: &Path, settings: &NormalizeSettings) -> Result<Route, RouteError> {
    Route::from_raw(&load_raw(path)?, settings)
}
