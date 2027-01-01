//! Laying flat things on the ground.
//!
//! The ground is drawn as a grid of squares, each cut into two triangles.
//! Something that lies on it, a road for one, must follow those triangles
//! exactly, or it floats above the hollows and sinks into the rises. So a
//! patch to lay on the ground is cut along the lines of the grid into
//! pieces that each lie within one triangle, and every corner of every
//! piece is given the height of that triangle there.

use std::collections::BTreeMap;

use crate::mesh::{MeshData, normalize};
use crate::world::{World, WorldPoint};

/// The heights of the ground at the corners of the grid, looked up as
/// needed and kept for the length of one job.
pub(crate) struct Surface<'a> {
    world: &'a World,
    cell_m: f64,
    heights: BTreeMap<(i64, i64), f64>,
}

impl<'a> Surface<'a> {
    pub fn new(world: &'a World) -> Self {
        Self {
            world,
            cell_m: world.settings().terrain_cell_m,
            heights: BTreeMap::new(),
        }
    }

    /// The height of the ground at a corner of the grid.
    fn corner_m(&mut self, column: i64, row: i64) -> f64 {
        let (world, cell) = (self.world, self.cell_m);
        *self
            .heights
            .entry((column, row))
            .or_insert_with(|| world.ground_height_m(column as f64 * cell, row as f64 * cell))
    }

    /// The height of the ground as it is drawn at a point: on the triangle
    /// of the terrain mesh the point is over.
    pub fn height_m(&mut self, east_m: f64, north_m: f64) -> f64 {
        let cell = self.cell_m;
        let (column, row) = (
            (east_m / cell).floor() as i64,
            (north_m / cell).floor() as i64,
        );
        let (u, v) = (east_m / cell - column as f64, north_m / cell - row as f64);
        self.height_in_cell(column, row, u, v, u >= v)
    }

    /// The height at a place in a cell, `u` of the way east and `v` of the
    /// way north, on its south-east triangle or its north-west one. The
    /// cell is cut from its south-west corner to its north-east one, as
    /// the terrain mesh cuts it.
    fn height_in_cell(&mut self, column: i64, row: i64, u: f64, v: f64, south_east: bool) -> f64 {
        let south_west = self.corner_m(column, row);
        let north_east = self.corner_m(column + 1, row + 1);
        if south_east {
            let corner = self.corner_m(column + 1, row);
            south_west + (corner - south_west) * u + (north_east - corner) * v
        } else {
            let corner = self.corner_m(column, row + 1);
            south_west + (north_east - corner) * u + (corner - south_west) * v
        }
    }

    /// Lays a patch on the ground: adds to `mesh` the triangles of the
    /// convex polygon `patch` (east, north), cut along the grid, `lift_m`
    /// above the ground, relative to `origin`.
    pub fn lay(
        &mut self,
        mesh: &mut MeshData,
        patch: &[[f64; 2]],
        lift_m: f64,
        origin: WorldPoint,
        color: [f32; 4],
    ) {
        if patch.len() < 3 {
            return;
        }
        // Counter-clockwise, whichever way the patch was given.
        let mut patch = patch.to_vec();
        if signed_area(&patch) < 0.0 {
            patch.reverse();
        }
        let cell = self.cell_m;
        let (mut west, mut east, mut south, mut north) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for corner in &patch {
            west = west.min(corner[0]);
            east = east.max(corner[0]);
            south = south.min(corner[1]);
            north = north.max(corner[1]);
        }
        let columns = (west / cell).floor() as i64..=(east / cell).floor() as i64;
        let rows = (south / cell).floor() as i64..=(north / cell).floor() as i64;
        for row in rows {
            for column in columns.clone() {
                let (x0, y0) = (column as f64 * cell, row as f64 * cell);
                // The part of the patch within this cell.
                let mut inside = patch.clone();
                for (normal, offset) in [
                    ([1.0, 0.0], x0),
                    ([-1.0, 0.0], -(x0 + cell)),
                    ([0.0, 1.0], y0),
                    ([0.0, -1.0], -(y0 + cell)),
                ] {
                    inside = clip(&inside, normal, offset);
                }
                if inside.len() < 3 {
                    continue;
                }
                // And within each of its two triangles: south-east of the
                // line from the south-west corner to the north-east one,
                // where east - x0 >= north - y0, and north-west of it.
                for (south_east, normal, offset) in
                    [(true, [1.0, -1.0], x0 - y0), (false, [-1.0, 1.0], y0 - x0)]
                {
                    // Clipping leaves a corner twice where the patch
                    // touches a line of the grid; such a corner would make
                    // a triangle with no area.
                    let mut piece = clip(&inside, normal, offset);
                    piece.dedup_by(|a, b| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-6);
                    if let [first, .., last] = piece[..]
                        && (first[0] - last[0]).hypot(first[1] - last[1]) < 1e-6
                    {
                        piece.pop();
                    }
                    if piece.len() < 3 || signed_area(&piece) < 1e-6 {
                        continue;
                    }
                    // The triangle's slope gives the piece its normal.
                    let at = |surface: &mut Self, u: f64, v: f64| {
                        surface.height_in_cell(column, row, u, v, south_east)
                    };
                    let here = at(self, 0.0, 0.0);
                    let d_east = (at(self, 1.0, 0.0) - here) / cell;
                    let d_north = (at(self, 0.0, 1.0) - here) / cell;
                    // In render axes (x east, y up, z south).
                    let normal = normalize([-d_east, 1.0, d_north]);
                    let first = mesh.positions.len() as u32;
                    for corner in &piece {
                        let (u, v) = ((corner[0] - x0) / cell, (corner[1] - y0) / cell);
                        let place = WorldPoint {
                            east_m: corner[0],
                            north_m: corner[1],
                            up_m: at(self, u, v) + lift_m,
                        };
                        mesh.push_vertex(place.relative_to(origin), normal, color);
                    }
                    for corner in 1..piece.len() - 1 {
                        // Three corners in a line make no triangle.
                        let (a, b, c) = (piece[0], piece[corner], piece[corner + 1]);
                        let twice = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
                        if twice > 1e-9 {
                            let corner = corner as u32;
                            mesh.indices.extend_from_slice(&[
                                first,
                                first + corner,
                                first + corner + 1,
                            ]);
                        }
                    }
                }
            }
        }
    }
}

/// The area of a polygon: positive if it runs counter-clockwise.
fn signed_area(polygon: &[[f64; 2]]) -> f64 {
    let mut twice = 0.0;
    for (index, a) in polygon.iter().enumerate() {
        let b = polygon[(index + 1) % polygon.len()];
        twice += a[0] * b[1] - b[0] * a[1];
    }
    twice / 2.0
}

/// The part of a polygon where `normal · point >= offset` (one step of
/// Sutherland–Hodgman clipping).
fn clip(polygon: &[[f64; 2]], normal: [f64; 2], offset: f64) -> Vec<[f64; 2]> {
    let side = |point: [f64; 2]| normal[0] * point[0] + normal[1] * point[1] - offset;
    let mut kept = Vec::with_capacity(polygon.len() + 2);
    for (index, &a) in polygon.iter().enumerate() {
        let b = polygon[(index + 1) % polygon.len()];
        let (side_a, side_b) = (side(a), side(b));
        if side_a >= 0.0 {
            kept.push(a);
        }
        // The edge crosses the line.
        if (side_a >= 0.0) != (side_b >= 0.0) {
            let t = side_a / (side_a - side_b);
            kept.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terrain::ChunkId;
    use crate::world::WorldSettings;
    use crate::world::test_support::*;
    use ekagen_geo::LatLon;
    use ekagen_terrain::ElevationSource;
    use std::sync::Arc;

    /// A world over bumpy terrain: hills and hollows some tens of metres
    /// across, so that the squares of the grid are far from flat.
    fn bumpy_world() -> World {
        let route = straight_route(2000.0, 0.0);
        let terrain: Arc<dyn ElevationSource> = Arc::new(|position: LatLon| {
            let (lat, lon) = (position.lat_deg(), position.lon_deg());
            Some(100.0 + 6.0 * (lat * 40_000.0).sin() + 5.0 * (lon * 31_000.0).cos())
        });
        World::new(&route, terrain, None, WorldSettings::default())
    }

    /// The height of a terrain chunk's mesh at a point, found from its
    /// triangles.
    fn mesh_height(world: &World, east_m: f64, north_m: f64) -> f64 {
        let id = world.terrain_chunk_at(east_m, north_m);
        let (origin, mesh) = world.terrain_chunk_mesh(id);
        let (x, z) = (
            (east_m - origin.east_m) as f32,
            -(north_m - origin.north_m) as f32,
        );
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let [a, b, c] = triangle.map(|index| mesh.positions[index as usize]);
            // Barycentric coordinates in the horizontal plane.
            let det = (b[2] - c[2]) * (a[0] - c[0]) + (c[0] - b[0]) * (a[2] - c[2]);
            let wa = ((b[2] - c[2]) * (x - c[0]) + (c[0] - b[0]) * (z - c[2])) / det;
            let wb = ((c[2] - a[2]) * (x - c[0]) + (a[0] - c[0]) * (z - c[2])) / det;
            let wc = 1.0 - wa - wb;
            if wa >= -1e-4 && wb >= -1e-4 && wc >= -1e-4 {
                return origin.up_m + f64::from(wa * a[1] + wb * b[1] + wc * c[1]);
            }
        }
        panic!("no triangle at {east_m}, {north_m}");
    }

    #[test]
    fn the_height_is_that_of_the_terrain_mesh() {
        let world = bumpy_world();
        let mut surface = Surface::new(&world);
        let mut largest: f64 = 0.0;
        for step in 0..400 {
            // Points all over a chunk that is clear of the road, not on
            // the grid.
            let east = 650.0 + 0.77 * f64::from(step);
            let north = 330.0 + (f64::from(step) * 7.31) % 300.0;
            let drawn = mesh_height(&world, east, north);
            let found = surface.height_m(east, north);
            assert!(
                (drawn - found).abs() < 0.01,
                "at {east}, {north}: {drawn} vs {found}"
            );
            // The mesh is not the smooth ground: that is the point.
            largest = largest.max((world.ground_height_m(east, north) - found).abs());
        }
        assert!(largest > 0.1, "the terrain is too smooth for this test");
    }

    #[test]
    fn a_patch_is_laid_exactly_on_the_ground() {
        let world = bumpy_world();
        let origin = world.scenery_origin(ChunkId { x: 2, y: 1 });
        // A strip 6 m wide and 60 m long, askew to the grid.
        let patch = [
            [700.0, 400.0],
            [758.0, 415.0],
            [756.5, 420.8],
            [698.5, 405.8],
        ];
        let mut mesh = MeshData::default();
        Surface::new(&world).lay(&mut mesh, &patch, 0.1, origin, [1.0; 4]);

        // Cut into many pieces, which together are the patch: same area.
        assert!(
            mesh.triangle_count() > 20,
            "{} triangles",
            mesh.triangle_count()
        );
        let area: f32 = mesh
            .face_normals()
            .map(|normal| {
                // Every triangle faces up.
                assert!(normal[1] > 0.0);
                normal[1] / 2.0
            })
            .sum();
        assert!(
            (f64::from(area) - signed_area(&patch)).abs() < 0.05,
            "{area}"
        );

        // Every corner is on the terrain mesh, lifted, and so is every
        // point within every triangle: here, the middle of each.
        let world_of = |position: [f32; 3]| {
            (
                origin.east_m + f64::from(position[0]),
                origin.north_m - f64::from(position[2]),
                origin.up_m + f64::from(position[1]),
            )
        };
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let corners = triangle.map(|index| world_of(mesh.positions[index as usize]));
            for (east, north, up) in corners {
                assert!((up - mesh_height(&world, east, north) - 0.1).abs() < 0.01);
            }
            let middle = (
                corners.iter().map(|corner| corner.0).sum::<f64>() / 3.0,
                corners.iter().map(|corner| corner.1).sum::<f64>() / 3.0,
                corners.iter().map(|corner| corner.2).sum::<f64>() / 3.0,
            );
            let drawn = mesh_height(&world, middle.0, middle.1);
            assert!(
                (middle.2 - drawn - 0.1).abs() < 0.01,
                "{middle:?} over {drawn}"
            );
        }
        // Normals are unit vectors, tilted with the ground.
        assert!(mesh.normals.iter().any(|normal| normal[1] < 0.999));
        for normal in &mesh.normals {
            let length = normal.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 1e-5);
        }
    }

    #[test]
    fn a_patch_given_clockwise_faces_up_too() {
        let world = bumpy_world();
        let origin = world.scenery_origin(ChunkId { x: 2, y: 1 });
        let patch = [
            [700.0, 400.0],
            [700.0, 407.0],
            [712.0, 407.0],
            [712.0, 400.0],
        ];
        let mut mesh = MeshData::default();
        Surface::new(&world).lay(&mut mesh, &patch, 0.0, origin, [1.0; 4]);
        assert!(mesh.triangle_count() >= 2);
        assert!(mesh.face_normals().all(|normal| normal[1] > 0.0));
        // Nothing at all for less than a triangle.
        let mut none = MeshData::default();
        Surface::new(&world).lay(&mut none, &patch[..2], 0.0, origin, [1.0; 4]);
        assert!(none.indices.is_empty());
    }

    #[test]
    fn clipping_keeps_the_part_on_one_side_of_a_line() {
        let square = [[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]];
        // East of east = 1.
        let half = clip(&square, [1.0, 0.0], 1.0);
        assert!((signed_area(&half) - 2.0).abs() < 1e-9);
        assert!(half.iter().all(|point| point[0] >= 1.0 - 1e-9));
        // South-east of the diagonal.
        let triangle = clip(&square, [1.0, -1.0], 0.0);
        assert!((signed_area(&triangle) - 2.0).abs() < 1e-9);
        // Nothing beyond the square.
        assert!(clip(&square, [1.0, 0.0], 3.0).is_empty());
    }
}
