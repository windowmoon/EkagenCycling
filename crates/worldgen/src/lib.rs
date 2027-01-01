//! Generates the 3D world along a route.
//!
//! This crate does not depend on Bevy. It turns a route and an elevation
//! source into plain mesh data (positions, normals, colours, indices); the
//! application converts that into whatever its renderer needs.
//!
//! So far the world is the road, the terrain around it coloured by what
//! covers the ground (forest, farmland, water and so on), and the trees of
//! the forests: as simple generated shapes, or as placements for the
//! application to draw with models. Buildings are placements of parts
//! where an outline fits one, and extruded outlines elsewhere.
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
//! The road follows the elevation in the route file, exactly as the
//! trainer gradient does, so what the rider sees and what the rider feels
//! always agree (spec 5.3). The terrain comes from the elevation source and
//! is bent to meet the road: level with it next to the road, blending into
//! the real terrain over a set distance.

mod buildings;
mod hash;
mod landcover;
mod mesh;
mod props;
mod rails;
mod road;
mod road_index;
mod side_roads;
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
