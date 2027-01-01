//! Errors from loading a route.

use std::fmt;
use std::path::PathBuf;

/// Why a route could not be loaded.
#[derive(Debug)]
pub enum RouteError {
    /// The file could not be read.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The file is not well-formed XML.
    Xml(String),
    /// The file is a FIT file, but it is damaged or uses something that is
    /// not supported.
    Fit(String),
    /// The file is XML but neither GPX nor TCX.
    UnknownFormat {
        /// The name of the file's root element.
        root: String,
    },
    /// The file has no usable position at all.
    NoPoints,
    /// The route is too short to ride, for example a single point or
    /// several points at the same place.
    TooShort {
        /// The length of the route in metres.
        length_m: f64,
    },
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "could not read {}: {source}", path.display())
            }
            Self::Xml(message) => write!(
                f,
                "the file is neither FIT nor valid XML (GPX, TCX): {message}"
            ),
            Self::Fit(message) => write!(f, "the FIT file cannot be read: {message}"),
            Self::UnknownFormat { root } => write!(
                f,
                "the file is neither GPX, TCX nor FIT (its root element is <{root}>)"
            ),
            Self::NoPoints => write!(f, "the file contains no route points"),
            Self::TooShort { length_m } => {
                write!(f, "the route is too short to ride ({length_m:.1} m)")
            }
        }
    }
}

impl std::error::Error for RouteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}
