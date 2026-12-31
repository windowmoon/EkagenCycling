//! Road meshes.

use crate::mesh::{MeshData, normalize};
use crate::world::{World, WorldPoint};

/// Colours, in linear RGB.
const ASPHALT: [f32; 4] = [0.05, 0.05, 0.055, 1.0];
const MARKING: [f32; 4] = [0.75, 0.75, 0.72, 1.0];

/// The width of the centre line, in metres.
const MARKING_WIDTH_M: f64 = 0.15;
/// How far the centre line sits above the road surface, in metres.
const MARKING_LIFT_M: f64 = 0.02;
/// How far the road's side faces reach below its surface, in metres. They
/// hide the small gap between the road and the ground beside it.
const SKIRT_DEPTH_M: f64 = 1.0;

impl World {
    /// The number of road samples in one road chunk.
    fn road_chunk_samples(&self) -> usize {
        ((self.settings.road_chunk_m / self.spacing_m()).round() as usize).max(1)
    }

    /// The number of road chunks.
    pub fn road_chunk_count(&self) -> usize {
        let segments = self.road.points().len() - 1;
        segments.div_ceil(self.road_chunk_samples())
    }

    /// Builds the mesh of one stretch of road. Returns the chunk's origin
    /// and the mesh relative to it.
    ///
    /// The mesh is the road surface, a side face along each edge, and a
    /// dashed centre line.
    ///
    /// # Panics
    ///
    /// Panics if `chunk` is not less than [`road_chunk_count`](Self::road_chunk_count).
    pub fn road_chunk_mesh(&self, chunk: usize) -> (WorldPoint, MeshData) {
        assert!(chunk < self.road_chunk_count(), "no such road chunk");
        let points = self.road.points();
        let elevations = self.road.elevations_m();
        let last = points.len() - 1;
        let first = chunk * self.road_chunk_samples();
        let end = (first + self.road_chunk_samples()).min(last);
        let half_width = self.settings.road_width_m / 2.0;

        let origin = WorldPoint {
            east_m: points[first][0],
            north_m: points[first][1],
            up_m: elevations[first],
        };

        // The centre, the direction of travel and the slope at a sample.
        // The direction is taken across both neighbours, so that the two
        // sides of a bend meet cleanly.
        let frame = |index: usize| {
            let (before, after) = (index.saturating_sub(1), (index + 1).min(last));
            let along = [
                points[after][0] - points[before][0],
                points[after][1] - points[before][1],
            ];
            let run = along[0].hypot(along[1]);
            let tangent = if run > 0.0 {
                [along[0] / run, along[1] / run]
            } else {
                [0.0, 1.0]
            };
            let slope = if run > 0.0 {
                (elevations[after] - elevations[before]) / run
            } else {
                0.0
            };
            // To the left of the direction of travel.
            let left = [-tangent[1], tangent[0]];
            (points[index], elevations[index], tangent, left, slope)
        };
        let at = |centre: [f64; 2], left: [f64; 2], offset: f64, up: f64| WorldPoint {
            east_m: centre[0] + left[0] * offset,
            north_m: centre[1] + left[1] * offset,
            up_m: up,
        };

        let mut mesh = MeshData::default();
        // Per sample: left edge, right edge, then the bottoms of the two
        // side faces.
        for index in first..=end {
            let (centre, up, tangent, left, slope) = frame(index);
            // Perpendicular to the surface, in render axes (x east, y up,
            // z south).
            let surface = normalize([-slope * tangent[0], 1.0, slope * tangent[1]]);
            let out_left = normalize([left[0], 0.0, -left[1]]);
            let out_right = normalize([-left[0], 0.0, left[1]]);
            let left_top = at(centre, left, half_width, up).relative_to(origin);
            let right_top = at(centre, left, -half_width, up).relative_to(origin);
            let left_bottom = at(centre, left, half_width, up - SKIRT_DEPTH_M).relative_to(origin);
            let right_bottom =
                at(centre, left, -half_width, up - SKIRT_DEPTH_M).relative_to(origin);
            mesh.push_vertex(left_top, surface, ASPHALT);
            mesh.push_vertex(right_top, surface, ASPHALT);
            mesh.push_vertex(left_top, out_left, ASPHALT);
            mesh.push_vertex(left_bottom, out_left, ASPHALT);
            mesh.push_vertex(right_top, out_right, ASPHALT);
            mesh.push_vertex(right_bottom, out_right, ASPHALT);
        }
        for segment in 0..(end - first) as u32 {
            let near = segment * 6;
            let far = near + 6;
            // Surface, counter-clockwise seen from above.
            mesh.push_quad(near, near + 1, far + 1, far);
            // Left side face, seen from the left of the road.
            mesh.push_quad(near + 2, far + 2, far + 3, near + 3);
            // Right side face, seen from the right of the road.
            mesh.push_quad(near + 4, near + 5, far + 5, far + 4);
        }

        // Dashed centre line: every other segment, by the segment's
        // position along the whole road so that dashes line up across
        // chunks.
        let half_marking = MARKING_WIDTH_M / 2.0;
        for index in (first..end).filter(|index| index % 2 == 0) {
            let mut corners = [0u32; 4];
            for (slot, sample) in [index, index + 1].into_iter().enumerate() {
                let (centre, up, tangent, left, slope) = frame(sample);
                let surface = normalize([-slope * tangent[0], 1.0, slope * tangent[1]]);
                for (side, offset) in [half_marking, -half_marking].into_iter().enumerate() {
                    let point = at(centre, left, offset, up + MARKING_LIFT_M);
                    corners[slot * 2 + side] =
                        mesh.push_vertex(point.relative_to(origin), surface, MARKING);
                }
            }
            mesh.push_quad(corners[0], corners[1], corners[3], corners[2]);
        }
        (origin, mesh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::test_support::*;
    use ekagen_geo::LatLon;
    use ekagen_route::{NormalizeSettings, RawPoint, RawRoute, Route, RouteFormat};

    /// A route that heads north for 300 m and then east for 300 m.
    fn corner_route() -> Route {
        let point = |north_m: f64, east_m: f64| RawPoint {
            position: LatLon::new(38.0 + north_m / 111_000.0, 140.0 + east_m / 87_800.0)
                .expect("valid coordinate"),
            elevation_m: Some(50.0),
        };
        let mut points: Vec<RawPoint> = (0..=30).map(|i| point(f64::from(i) * 10.0, 0.0)).collect();
        points.extend((1..=30).map(|i| point(300.0, f64::from(i) * 10.0)));
        let raw = RawRoute {
            format: RouteFormat::Gpx,
            name: None,
            points,
            elevation_from_terrain: false,
        };
        Route::from_raw(&raw, &NormalizeSettings::default()).expect("a rideable route")
    }

    /// The triangles of the road surface: those whose three vertices are
    /// all asphalt and whose normals point mostly up.
    fn surface_normals(mesh: &MeshData) -> Vec<[f32; 3]> {
        mesh.indices
            .as_chunks::<3>()
            .0
            .iter()
            .zip(mesh.face_normals())
            .filter(|(triangle, _)| {
                triangle
                    .iter()
                    .all(|&index| mesh.normals[index as usize][1] > 0.9)
            })
            .map(|(_, normal)| normal)
            .collect()
    }

    #[test]
    fn the_road_is_split_into_chunks_that_cover_it() {
        // 2 km in 500 m chunks.
        let exact = world(&straight_route(2000.0, 0.0), flat_terrain(100.0));
        assert_eq!(exact.road_chunk_count(), 4);

        // A little over: one more, shorter chunk.
        let longer = world(&straight_route(2100.0, 0.0), flat_terrain(100.0));
        assert_eq!(longer.road_chunk_count(), 5);
    }

    #[test]
    fn the_surface_is_as_wide_as_the_settings_say() {
        let route = straight_route(1000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        let (_, mesh) = world.road_chunk_mesh(0);

        // The route heads north, so the width is along x.
        let (left, right) = (mesh.positions[0], mesh.positions[1]);
        assert!((left[0] + 3.0).abs() < 1e-3, "left edge at {}", left[0]);
        assert!((right[0] - 3.0).abs() < 1e-3, "right edge at {}", right[0]);
        assert_eq!(left[1], 0.0);
    }

    #[test]
    fn the_surface_faces_up_even_round_a_corner() {
        let route = corner_route();
        let world = world(&route, flat_terrain(50.0));
        for chunk in 0..world.road_chunk_count() {
            let (_, mesh) = world.road_chunk_mesh(chunk);
            let normals = surface_normals(&mesh);
            assert!(!normals.is_empty());
            assert!(
                normals.iter().all(|normal| normal[1] > 0.0),
                "chunk {chunk} has a surface triangle facing down"
            );
        }
    }

    #[test]
    fn the_surface_follows_the_route_elevation() {
        let route = straight_route(1000.0, 0.08);
        let world = world(&route, flat_terrain(100.0));
        let (origin, mesh) = world.road_chunk_mesh(1);

        // The left-edge vertex of each sample in the chunk.
        let first_sample = 100;
        for (offset, position) in mesh.positions.iter().step_by(6).take(100).enumerate() {
            let distance = (first_sample + offset) as f64 * route.sample_spacing_m();
            let expected = route.at(distance).elevation_m;
            let actual = origin.up_m + f64::from(position[1]);
            assert!(
                (actual - expected).abs() < 1e-3,
                "at {distance}: {actual} vs {expected}"
            );
        }
    }

    #[test]
    fn consecutive_chunks_share_their_boundary() {
        let route = straight_route(2000.0, 0.03);
        let world = world(&route, flat_terrain(100.0));
        let (first_origin, first) = world.road_chunk_mesh(0);
        let (second_origin, second) = world.road_chunk_mesh(1);

        // The last sample of the first chunk is the first of the second.
        let last_row = 100 * 6;
        for vertex in 0..2 {
            let a = first.positions[last_row + vertex];
            let b = second.positions[vertex];
            let world_a = [
                first_origin.east_m + f64::from(a[0]),
                first_origin.up_m + f64::from(a[1]),
                first_origin.north_m - f64::from(a[2]),
            ];
            let world_b = [
                second_origin.east_m + f64::from(b[0]),
                second_origin.up_m + f64::from(b[1]),
                second_origin.north_m - f64::from(b[2]),
            ];
            for axis in 0..3 {
                assert!((world_a[axis] - world_b[axis]).abs() < 1e-3);
            }
        }
    }

    #[test]
    fn the_centre_line_is_dashed() {
        let route = straight_route(1000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        let (_, mesh) = world.road_chunk_mesh(0);

        let markings = mesh
            .colors
            .iter()
            .filter(|color| **color == MARKING)
            .count();
        // 100 segments, every other one marked, four vertices each.
        assert_eq!(markings, 50 * 4);
    }

    #[test]
    fn generation_is_repeatable() {
        let route = corner_route();
        let first = world(&route, flat_terrain(50.0)).road_chunk_mesh(0);
        let second = world(&route, flat_terrain(50.0)).road_chunk_mesh(0);
        assert_eq!(first, second);
    }
}
