//! Cuts the map data a route needs out of OpenStreetMap region files.
//!
//! A region file (`.osm.pbf`) holds everything in a region: hundreds of
//! megabytes for a part of a country. World generation needs only what lies
//! along the route, so this crate reads the region file once, keeps the
//! features near the route that the world is built from, and saves them in
//! a small file of its own that loads quickly ([`MapData`]).
//!
//! Only the tags listed in the specification (4.2) are understood. Anything
//! else is ignored, and nothing about a tag the crate does not know can
//! stop the extraction.
//!
//! The data is © OpenStreetMap contributors and under the ODbL. The files
//! this crate writes are an intermediate product and stay on the user's
//! machine; the application has no feature to share them (spec 11).

mod band;
mod classify;
mod model;
mod read;
mod rings;

pub use band::Band;
pub use classify::parse_length_m;
pub use model::{
    Area, AreaKind, Building, BuildingClass, Coord, FORMAT_VERSION, Line, LineKind, MapData,
    MapDataError, Point, PointKind, RoadClass,
};
pub use read::{ExtractError, ExtractProgress, extract};
