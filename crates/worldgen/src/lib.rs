//! Generates the 3D world along a route.
//!
//! This crate does not depend on Bevy. It turns a route and an elevation
//! source into plain mesh data (positions, normals, colours, indices); the
//! application converts that into whatever its renderer needs.
//!
//! So far the world is the terrain, coloured by what covers the ground
//! (forest, farmland, water and so on) and levelled along the rider's
//! line; the roads and railways of the map data, laid on it; the trees of
//! the forests; buildings; and boats and trains for the fun of it.
//!
//! No road is built from the route file: it says where the rider goes and
//! how high, and the roads come from the map data (spec D-61).
//!
//! # Coordinates
//!
//! The world is laid out on a plane touching the Earth near the middle of
//! the route. Positions in it are [`WorldPoint`]s in double precision:
//! metres east, metres north, and elevation.
//!
//! Meshes are generated in chunks. Each chunk has an origin (a
//! `WorldPoint`) and vertices in single precision relative to that origin,
//! in render axes: **x east, y up, z south**. Keeping vertices relative to
//! a nearby origin is what avoids single-precision jitter on long routes
//! (spec 5.2).
//!
//! # Heights
//!
//! The rider follows the elevation in the route file, exactly as the
//! trainer gradient does, so what the rider sees and what the rider feels
//! always agree (spec 5.3). The terrain comes from the elevation source and
//! is bent to meet the rider's line: level with it alongside, blending
//! into the real terrain over a set distance. A road of the map data that
//! lies there is laid on that levelled ground, and so climbs as the
//! trainer does.

mod buildings;
mod drape;
mod hash;
mod landcover;
mod mesh;
mod props;
mod rails;
mod road_index;
mod roads;
mod terrain;
mod vegetation;
mod world;

pub use buildings::{
    BuildingChunk, BuildingDetail, BuildingPart, BuildingPlacement, BuildingSettings, BuildingStats,
};
pub use landcover::Cover;
pub use mesh::MeshData;
pub use props::{PropKind, PropPlacement};
pub use terrain::ChunkId;
pub use vegetation::{TreeColors, TreePlacement};
pub use world::{Pose, World, WorldPoint, WorldSettings};
