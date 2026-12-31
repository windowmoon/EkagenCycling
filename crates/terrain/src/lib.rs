//! Elevation of the terrain around a route.
//!
//! Elevation comes from Terrain Tiles in Skadi format, which is the same
//! layout as SRTM HGT files: one file per square degree (spec 4.3).
//!
//! **Use this for the shape of the surrounding terrain only.** The gradient
//! the trainer follows must come from the route file, never from here: on a
//! hillside the 30 m grid picks up the slope rather than the road, and on
//! bridges and in tunnels it picks up the valley floor or the summit
//! (spec 4.3, 5.3).

mod store;
mod tile;
mod tile_id;

pub use store::TileStore;
pub use tile::{Tile, TileError};
pub use tile_id::TileId;

use ekagen_geo::LatLon;

/// Something that knows the elevation of the ground.
///
/// Tiles on disk are one implementation. Keeping the interface separate
/// lets world generation treat "no data here" uniformly and lets tests
/// supply made-up terrain.
pub trait ElevationSource: Send + Sync {
    /// The elevation at `position` in metres, or `None` if there is no
    /// data there.
    fn elevation_m(&self, position: LatLon) -> Option<f64>;
}

/// An elevation source with no data anywhere. World generation then falls
/// back to shaping the ground from the road alone (spec D-20).
#[derive(Debug, Clone, Copy, Default)]
pub struct NoElevation;

impl ElevationSource for NoElevation {
    fn elevation_m(&self, _: LatLon) -> Option<f64> {
        None
    }
}

impl<F> ElevationSource for F
where
    F: Fn(LatLon) -> Option<f64> + Send + Sync,
{
    fn elevation_m(&self, position: LatLon) -> Option<f64> {
        self(position)
    }
}
