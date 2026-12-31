//! Terrain meshes.

use crate::mesh::{MeshData, normalize};
use crate::world::{World, WorldPoint};

/// Identifies a square terrain chunk by its position in the grid of
/// chunks: the chunk covers `x * size .. (x + 1) * size` metres east and
/// `y * size .. (y + 1) * size` metres north of the world's origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChunkId {
    pub x: i32,
    pub y: i32,
}

/// Colours, in linear RGB.
const GRASS: [f64; 3] = [0.20, 0.33, 0.12];
const ROCK: [f64; 3] = [0.30, 0.28, 0.25];
const VERGE: [f64; 3] = [0.27, 0.25, 0.17];

impl World {
    /// The length of a terrain chunk's side, in metres.
    pub fn terrain_chunk_size_m(&self) -> f64 {
        self.settings.terrain_cell_m * self.settings.terrain_chunk_cells as f64
    }

    /// The chunk containing a point in the plane.
    pub fn terrain_chunk_at(&self, east_m: f64, north_m: f64) -> ChunkId {
        let size = self.terrain_chunk_size_m();
        ChunkId {
            x: (east_m / size).floor() as i32,
            y: (north_m / size).floor() as i32,
        }
    }

    /// The chunks that come within `radius_m` of a point in the plane,
    /// nearest first. The order is fixed for a given input.
    pub fn terrain_chunks_near(&self, east_m: f64, north_m: f64, radius_m: f64) -> Vec<ChunkId> {
        let size = self.terrain_chunk_size_m();
        let centre = self.terrain_chunk_at(east_m, north_m);
        let reach = (radius_m / size).ceil() as i32;
        let mut chunks = Vec::new();
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let id = ChunkId {
                    x: centre.x + dx,
                    y: centre.y + dy,
                };
                // Distance from the point to the nearest part of the chunk.
                let (west, south) = (f64::from(id.x) * size, f64::from(id.y) * size);
                let nearest_east = east_m.clamp(west, west + size);
                let nearest_north = north_m.clamp(south, south + size);
                let distance = (nearest_east - east_m).hypot(nearest_north - north_m);
                if distance <= radius_m {
                    chunks.push((distance, id));
                }
            }
        }
        chunks.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        chunks.into_iter().map(|(_, id)| id).collect()
    }

    /// Builds the mesh of one terrain chunk. Returns the chunk's origin and
    /// the mesh relative to it.
    ///
    /// Neighbouring chunks share the positions and normals of the vertices
    /// along their common edge, so there are no gaps or lighting seams
    /// between them.
    pub fn terrain_chunk_mesh(&self, id: ChunkId) -> (WorldPoint, MeshData) {
        let cell = self.settings.terrain_cell_m;
        let cells = self.settings.terrain_chunk_cells;
        let size = self.terrain_chunk_size_m();
        let (west, south) = (f64::from(id.x) * size, f64::from(id.y) * size);

        // Sample one extra row and column all round, so that normals at the
        // chunk's edge use the same neighbours as the next chunk does.
        let side = cells + 3;
        let mut grounds = Vec::with_capacity(side * side);
        for row in 0..side {
            let north = south + (row as f64 - 1.0) * cell;
            for column in 0..side {
                let east = west + (column as f64 - 1.0) * cell;
                grounds.push(self.ground(east, north));
            }
        }
        let ground = |row: usize, column: usize| grounds[row * side + column];

        // Put the origin at the height of the chunk's south-west corner, to
        // keep the vertical offsets small too.
        let origin = WorldPoint {
            east_m: west,
            north_m: south,
            up_m: ground(1, 1).height_m,
        };

        let mut mesh = MeshData::default();
        for row in 1..=cells + 1 {
            for column in 1..=cells + 1 {
                let here = ground(row, column);
                let point = WorldPoint {
                    east_m: west + (column as f64 - 1.0) * cell,
                    north_m: south + (row as f64 - 1.0) * cell,
                    up_m: here.height_m,
                };
                // Slope from the neighbours on either side.
                let d_east = (ground(row, column + 1).height_m - ground(row, column - 1).height_m)
                    / (2.0 * cell);
                let d_north = (ground(row + 1, column).height_m - ground(row - 1, column).height_m)
                    / (2.0 * cell);
                // In render axes (x east, y up, z south).
                let normal = normalize([-d_east, 1.0, d_north]);
                let steepness = d_east.hypot(d_north);
                let color = ground_color(point, steepness, here.road_influence);
                mesh.push_vertex(point.relative_to(origin), normal, color);
            }
        }
        let stride = (cells + 1) as u32;
        for row in 0..cells as u32 {
            for column in 0..cells as u32 {
                let south_west = row * stride + column;
                let south_east = south_west + 1;
                let north_west = south_west + stride;
                let north_east = north_west + 1;
                // Counter-clockwise seen from above.
                mesh.push_quad(south_west, south_east, north_east, north_west);
            }
        }
        (origin, mesh)
    }
}

/// The colour of the ground: grass, turning to rock where it is steep and
/// to a bare verge next to the road, with a little variation so that large
/// areas are not perfectly uniform.
fn ground_color(point: WorldPoint, steepness: f64, road_influence: f64) -> [f32; 4] {
    // Rock starts to show at a 45% slope and takes over at 90%.
    let rock = ((steepness - 0.45) / 0.45).clamp(0.0, 1.0);
    let verge = road_influence.clamp(0.0, 1.0) * 0.7;
    let shade = 0.9 + 0.2 * variation(point.east_m, point.north_m);
    let mut color = [0.0; 4];
    for channel in 0..3 {
        let base = GRASS[channel] + (ROCK[channel] - GRASS[channel]) * rock;
        let mixed = base + (VERGE[channel] - base) * verge;
        color[channel] = (mixed * shade) as f32;
    }
    color[3] = 1.0;
    color
}

/// A repeatable pseudo-random value in `0..1` for a position, the same on
/// every platform. Only integer arithmetic is used, on the position rounded
/// to the decimetre, so the result does not depend on floating-point
/// details.
fn variation(east_m: f64, north_m: f64) -> f64 {
    let x = (east_m * 10.0).round() as i64 as u64;
    let y = (north_m * 10.0).round() as i64 as u64;
    let mut hash = x.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ y.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    hash ^= hash >> 29;
    hash = hash.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    hash ^= hash >> 32;
    (hash >> 11) as f64 / (1u64 << 53) as f64
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::test_support::*;
    use ekagen_geo::LatLon;
    use ekagen_terrain::ElevationSource;
    use std::sync::Arc;

    fn hills() -> Arc<dyn ElevationSource> {
        Arc::new(|position: LatLon| {
            let x = (position.lon_deg() - 140.0) * 90_000.0;
            let y = (position.lat_deg() - 38.0) * 111_000.0;
            Some(100.0 + 40.0 * (x / 300.0).sin() + 25.0 * (y / 200.0).cos())
        })
    }

    #[test]
    fn a_chunk_has_the_expected_shape() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, hills());
        let (origin, mesh) = world.terrain_chunk_mesh(ChunkId { x: 2, y: -1 });

        assert_eq!(world.terrain_chunk_size_m(), 320.0);
        assert_eq!((origin.east_m, origin.north_m), (640.0, -320.0));
        assert_eq!(mesh.positions.len(), 33 * 33);
        assert_eq!(mesh.normals.len(), 33 * 33);
        assert_eq!(mesh.colors.len(), 33 * 33);
        assert_eq!(mesh.triangle_count(), 32 * 32 * 2);
        // Vertices span the chunk: x east from 0 to 320, z south from 0
        // down to -320.
        let xs = mesh.positions.iter().map(|p| p[0]);
        let zs = mesh.positions.iter().map(|p| p[2]);
        assert_eq!(xs.clone().fold(f32::MAX, f32::min), 0.0);
        assert_eq!(xs.fold(f32::MIN, f32::max), 320.0);
        assert_eq!(zs.clone().fold(f32::MAX, f32::min), -320.0);
        assert_eq!(zs.fold(f32::MIN, f32::max), 0.0);
    }

    #[test]
    fn triangles_and_normals_face_up() {
        let route = straight_route(2000.0, 0.03);
        let world = world(&route, hills());
        let (_, mesh) = world.terrain_chunk_mesh(ChunkId { x: 0, y: 0 });

        assert!(mesh.face_normals().all(|normal| normal[1] > 0.0));
        for normal in &mesh.normals {
            assert!(normal[1] > 0.0);
            let length = normal.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn heights_match_the_ground() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, hills());
        let id = ChunkId { x: -1, y: 1 };
        let (origin, mesh) = world.terrain_chunk_mesh(id);

        for position in mesh.positions.iter().step_by(37) {
            let east = origin.east_m + f64::from(position[0]);
            let north = origin.north_m - f64::from(position[2]);
            let expected = world.ground_height_m(east, north);
            let actual = origin.up_m + f64::from(position[1]);
            assert!((actual - expected).abs() < 1e-3, "{actual} vs {expected}");
        }
    }

    #[test]
    fn neighbouring_chunks_meet_without_gaps_or_seams() {
        let route = straight_route(2000.0, 0.02);
        let world = world(&route, hills());
        let (west_origin, west) = world.terrain_chunk_mesh(ChunkId { x: 0, y: 0 });
        let (east_origin, east) = world.terrain_chunk_mesh(ChunkId { x: 1, y: 0 });

        // The west chunk's last column and the east chunk's first column.
        for row in 0..33 {
            let a = row * 33 + 32;
            let b = row * 33;
            let height_a = west_origin.up_m + f64::from(west.positions[a][1]);
            let height_b = east_origin.up_m + f64::from(east.positions[b][1]);
            assert!((height_a - height_b).abs() < 1e-3, "row {row}");
            for axis in 0..3 {
                assert!(
                    (west.normals[a][axis] - east.normals[b][axis]).abs() < 1e-5,
                    "row {row}"
                );
            }
            assert_eq!(west.colors[a], east.colors[b], "row {row}");
        }
    }

    #[test]
    fn generation_is_repeatable() {
        let route = straight_route(2000.0, 0.02);
        let id = ChunkId { x: 0, y: 1 };
        let first = world(&route, hills()).terrain_chunk_mesh(id);
        let second = world(&route, hills()).terrain_chunk_mesh(id);
        assert_eq!(first, second);
    }

    #[test]
    fn nearby_chunks_are_listed_nearest_first() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));

        let chunks = world.terrain_chunks_near(10.0, 10.0, 400.0);

        assert_eq!(chunks[0], ChunkId { x: 0, y: 0 });
        // Everything within 400 m of (10, 10): the chunk itself, and those
        // to the west and south (10 m away), east and north (310 m away),
        // and the diagonal ones within reach.
        assert!(chunks.contains(&ChunkId { x: -1, y: -1 }));
        assert!(chunks.contains(&ChunkId { x: 1, y: 0 }));
        assert!(!chunks.contains(&ChunkId { x: 2, y: 0 }));
        assert_eq!(chunks, world.terrain_chunks_near(10.0, 10.0, 400.0));
    }

    #[test]
    fn chunk_ids_handle_negative_coordinates() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        assert_eq!(world.terrain_chunk_at(-0.1, -0.1), ChunkId { x: -1, y: -1 });
        assert_eq!(world.terrain_chunk_at(0.0, 319.9), ChunkId { x: 0, y: 0 });
        assert_eq!(
            world.terrain_chunk_at(320.0, -320.0),
            ChunkId { x: 1, y: -1 }
        );
    }

    #[test]
    fn variation_is_in_range_and_repeatable() {
        for (x, y) in [(0.0, 0.0), (-1234.5, 987.6), (1e6, -1e6)] {
            let value = variation(x, y);
            assert!((0.0..1.0).contains(&value));
            assert_eq!(value, variation(x, y));
        }
        assert_ne!(variation(10.0, 0.0), variation(20.0, 0.0));
    }
}
