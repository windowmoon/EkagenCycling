//! The roads of the map data other than the one being ridden.
//!
//! They are drawn as flat ribbons laid on the ground, as wide as their
//! kind says. Nobody rides them, so they need no more than that. Tunnels
//! are left out; a bridge runs straight from one end to the other.
//!
//! The road being ridden is drawn from the route file, and the map data
//! has the same road a few metres to one side (spec 5.4). So pieces of
//! road that run along the route, right next to it, are left out. For the
//! same reason a road that joins the route ends a few metres short of
//! where the route is drawn, or beyond it: such a road is carried on to
//! the route's centre line.

use std::collections::BTreeMap;

use ekagen_geo::LocalProjection;
use ekagen_osm_extract::{LineKind, MapData, RoadClass};

use crate::mesh::MeshData;
use crate::road_index::RoadIndex;
use crate::terrain::ChunkId;
use crate::world::{World, WorldPoint};

/// The spacing of the points a road is built from, in metres.
const STEP_M: f64 = 8.0;
/// How far above the ground the surface lies, in metres: enough not to
/// flicker against the terrain, which is drawn from a coarser grid.
const LIFT_M: f64 = 0.12;
/// A piece of road that runs along the route with both its ends this
/// close to the route's centre line is the route itself in the map data,
/// and is left out. Metres.
const SAME_ROAD_M: f64 = 8.0;
/// How nearly a piece must run along the route to be taken for it: the
/// cosine of the angle between them.
const SAME_ROAD_COSINE: f64 = 0.7;
/// A road that ends this close to the route's centre line joins the
/// route, and is carried on to the centre line. Metres.
const JOIN_M: f64 = 20.0;
/// How far above the ground the surface lies under and right beside the
/// route, in metres: lower than elsewhere, to stay clear of the route's
/// own surface.
const LIFT_AT_ROUTE_M: f64 = 0.03;

/// Colours, in linear RGB.
const PAVED: [f32; 4] = [0.07, 0.07, 0.075, 1.0];
const UNPAVED: [f32; 4] = [0.27, 0.22, 0.15, 1.0];

/// The width of a road of a kind, in metres, where the map data gives
/// none. These will come from the region profile (spec 5.7).
fn default_width_m(class: RoadClass) -> f64 {
    match class {
        RoadClass::Motorway => 11.0,
        RoadClass::Trunk => 9.0,
        RoadClass::Primary => 8.0,
        RoadClass::Secondary => 7.0,
        RoadClass::Tertiary => 6.0,
        RoadClass::Minor => 5.0,
        RoadClass::Service => 3.5,
        RoadClass::Track => 3.0,
        RoadClass::Cycleway => 2.5,
        RoadClass::Path => 1.5,
    }
}

/// One road in the world plane.
#[derive(Debug, Clone, PartialEq)]
struct SideRoad {
    /// Points every [`STEP_M`] or closer along the road.
    points: Vec<[f64; 2]>,
    /// The direction to the right of the road at each point, a unit
    /// vector (east, north), turning evenly round corners.
    sides: Vec<[f64; 2]>,
    half_width_m: f64,
    paved: bool,
    bridge: bool,
}

/// All the other roads of a world.
#[derive(Debug, Default)]
pub(crate) struct SideRoads {
    roads: Vec<SideRoad>,
    /// The pieces of road by the chunk they start in: the road and the
    /// index of the piece's first point.
    by_chunk: BTreeMap<ChunkId, Vec<(u32, u32)>>,
}

impl SideRoads {
    pub fn new(
        map: &MapData,
        projection: &LocalProjection,
        chunk_size_m: f64,
        route: &RoadIndex,
    ) -> Self {
        let mut side_roads = Self::default();
        for line in &map.lines {
            let LineKind::Road(class) = line.kind else {
                continue;
            };
            if line.tunnel {
                continue;
            }
            let corners: Vec<[f64; 2]> = line
                .points
                .iter()
                .filter_map(|coord| coord.to_latlon())
                .map(|position| {
                    let local = projection.to_local(position);
                    [local.east_m, local.north_m]
                })
                .collect();
            if corners.len() < 2 {
                continue;
            }
            // Carry a road that ends beside the route on to its centre
            // line: `end` is the end, `inner` the corner before it. A road
            // that runs along the route there is the route itself, and is
            // not joined to it.
            let joined = |end: [f64; 2], inner: [f64; 2]| -> Option<[f64; 2]> {
                let (sample, distance_m) = route.nearest_sample_within(end, JOIN_M)?;
                let length = (end[0] - inner[0]).hypot(end[1] - inner[1]).max(1e-9);
                let along = route.direction_at(sample);
                let cosine =
                    ((end[0] - inner[0]) * along[0] + (end[1] - inner[1]) * along[1]) / length;
                (distance_m > 0.5 && cosine.abs() < SAME_ROAD_COSINE)
                    .then(|| route.points()[sample])
            };
            let mut corners = corners;
            if let Some(on_route) = joined(corners[0], corners[1]) {
                corners.insert(0, on_route);
            }
            let last = corners.len() - 1;
            if let Some(on_route) = joined(corners[last], corners[last - 1]) {
                corners.push(on_route);
            }
            let points = resample(&corners);
            if points.len() < 2 {
                continue;
            }
            let width_m = line
                .width_m
                .map(f64::from)
                .filter(|width| width.is_finite() && (1.0..=40.0).contains(width))
                .unwrap_or_else(|| default_width_m(class));
            let sides = sides_of(&points);
            let index = side_roads.roads.len() as u32;
            // Whether a piece is the route itself in the map data: right
            // beside the route and running along it. A road that crosses
            // or joins the route is beside it too, but runs across it.
            let is_the_route = |a: [f64; 2], b: [f64; 2]| {
                let (Some((sample, _)), Some(_)) = (
                    route.nearest_sample_within(a, SAME_ROAD_M),
                    route.nearest_sample_within(b, SAME_ROAD_M),
                ) else {
                    return false;
                };
                let length = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
                let along = route.direction_at(sample);
                let cosine = ((b[0] - a[0]) * along[0] + (b[1] - a[1]) * along[1]) / length;
                cosine.abs() >= SAME_ROAD_COSINE
            };
            let mut any = false;
            for piece in 0..points.len() - 1 {
                if is_the_route(points[piece], points[piece + 1]) {
                    continue;
                }
                let chunk = ChunkId {
                    x: (points[piece][0] / chunk_size_m).floor() as i32,
                    y: (points[piece][1] / chunk_size_m).floor() as i32,
                };
                side_roads
                    .by_chunk
                    .entry(chunk)
                    .or_default()
                    .push((index, piece as u32));
                any = true;
            }
            if !any {
                continue;
            }
            side_roads.roads.push(SideRoad {
                points,
                sides,
                half_width_m: width_m / 2.0,
                paved: !matches!(class, RoadClass::Track | RoadClass::Path),
                bridge: line.bridge,
            });
        }
        side_roads
    }

    pub fn is_empty(&self) -> bool {
        self.by_chunk.is_empty()
    }

    /// The number of roads drawn, for the log.
    pub fn len(&self) -> usize {
        self.roads.len()
    }
}

/// Points along a polyline, no farther apart than [`STEP_M`], including
/// its corners.
fn resample(corners: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut points: Vec<[f64; 2]> = Vec::new();
    for pair in corners.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        if length < 0.01 {
            continue;
        }
        let steps = (length / STEP_M).ceil() as usize;
        for step in 0..steps {
            let t = step as f64 / steps as f64;
            points.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    if let (Some(last), false) = (corners.last(), points.is_empty()) {
        points.push(*last);
    }
    points
}

/// The direction to the right of the line at each of its points: across
/// the piece at the ends, and halfway between the two pieces at a corner,
/// so that the edges of neighbouring pieces meet.
fn sides_of(points: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let right_of = |a: [f64; 2], b: [f64; 2]| {
        let length = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-9);
        [(b[1] - a[1]) / length, -(b[0] - a[0]) / length]
    };
    (0..points.len())
        .map(|index| {
            let before = (index > 0).then(|| right_of(points[index - 1], points[index]));
            let after =
                (index + 1 < points.len()).then(|| right_of(points[index], points[index + 1]));
            let (before, after) = (before.or(after), after.or(before));
            let (before, after) = (before.unwrap_or([1.0, 0.0]), after.unwrap_or([1.0, 0.0]));
            let sum = [before[0] + after[0], before[1] + after[1]];
            let length = sum[0].hypot(sum[1]);
            // A hairpin back on itself has no halfway direction.
            if length < 1e-6 {
                after
            } else {
                [sum[0] / length, sum[1] / length]
            }
        })
        .collect()
}

impl World {
    /// Whether the map data has roads other than the route to draw.
    pub fn has_side_roads(&self) -> bool {
        !self.side_roads.is_empty()
    }

    /// The number of roads other than the route that are drawn.
    pub fn side_road_count(&self) -> usize {
        self.side_roads.len()
    }

    /// The other roads in a terrain chunk as one mesh, relative to
    /// [`World::scenery_origin`], or `None` if there are none.
    pub fn side_road_chunk_mesh(&self, id: ChunkId) -> Option<MeshData> {
        let pieces = self.side_roads.by_chunk.get(&id)?;
        let origin = self.scenery_origin(id);
        let mut mesh = MeshData::default();
        for &(road, piece) in pieces {
            let road = &self.side_roads.roads[road as usize];
            let piece = piece as usize;
            let color = if road.paved { PAVED } else { UNPAVED };
            // The two edges at each end of the piece, each on the ground
            // under it, so that the road lies across a slope.
            let mut corners = [[0.0f32; 3]; 4];
            for (end, index) in [piece, piece + 1].into_iter().enumerate() {
                let (point, side) = (road.points[index], road.sides[index]);
                for (edge, sign) in [-1.0, 1.0].into_iter().enumerate() {
                    let east_m = point[0] + side[0] * road.half_width_m * sign;
                    let north_m = point[1] + side[1] * road.half_width_m * sign;
                    let up_m = if road.bridge {
                        self.bridge_height_m(road, point)
                    } else {
                        self.ground_height_m(east_m, north_m)
                    };
                    // Under the route's surface and right beside it, stay
                    // well below that surface.
                    let at_route = self
                        .road
                        .nearest_within([east_m, north_m], self.settings.road_width_m / 2.0 + 1.0)
                        .is_some();
                    let lift = if at_route { LIFT_AT_ROUTE_M } else { LIFT_M };
                    corners[end * 2 + edge] = WorldPoint {
                        east_m,
                        north_m,
                        up_m: up_m + lift,
                    }
                    .relative_to(origin);
                }
            }
            // Left and right at the start, then at the end.
            let [left_a, right_a, left_b, right_b] = corners;
            let first = [left_a, right_a, right_b, left_b]
                .map(|corner| mesh.push_vertex(corner, [0.0, 1.0, 0.0], color))[0];
            // Left, right, then on along the road: counter-clockwise seen
            // from above.
            mesh.push_quad(first, first + 1, first + 2, first + 3);
        }
        (!mesh.indices.is_empty()).then_some(mesh)
    }

    /// The height of a bridge at one of its points: straight from the
    /// ground at one end to the ground at the other, and never under the
    /// ground.
    fn bridge_height_m(&self, road: &SideRoad, point: [f64; 2]) -> f64 {
        let ground = |point: [f64; 2]| self.ground_height_m(point[0], point[1]);
        let (first, last) = (road.points[0], road.points[road.points.len() - 1]);
        let span = (last[0] - first[0]).hypot(last[1] - first[1]).max(1e-9);
        let t = ((point[0] - first[0]).hypot(point[1] - first[1]) / span).clamp(0.0, 1.0);
        (ground(first) + (ground(last) - ground(first)) * t).max(ground(point))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landcover::test_support::map_of;
    use crate::world::WorldSettings;
    use crate::world::test_support::*;
    use ekagen_geo::LocalPoint;
    use ekagen_osm_extract::{Coord, Line};

    fn road(projection: &LocalProjection, id: i64, class: RoadClass, points: &[[f64; 2]]) -> Line {
        Line {
            kind: LineKind::Road(class),
            id,
            points: points
                .iter()
                .map(|point| {
                    let position = projection
                        .to_latlon(LocalPoint {
                            east_m: point[0],
                            north_m: point[1],
                        })
                        .expect("near the origin");
                    Coord::from_degrees(position.lat_deg(), position.lon_deg())
                })
                .collect(),
            bridge: false,
            tunnel: false,
            width_m: None,
        }
    }

    /// A world whose route runs north along east = 0, with these lines.
    fn world_with(lines: impl Fn(&LocalProjection) -> Vec<Line>) -> World {
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let mut map = map_of(Vec::new());
        map.lines = lines(&projection);
        World::new(
            &route,
            flat_terrain(100.0),
            Some(&map),
            WorldSettings::default(),
        )
    }

    /// Every vertex of every chunk, in the world, with its colour.
    fn vertices(world: &World) -> Vec<([f64; 3], [f32; 4])> {
        let mut all = Vec::new();
        for y in -5..5 {
            for x in -5..5 {
                let id = ChunkId { x, y };
                let Some(mesh) = world.side_road_chunk_mesh(id) else {
                    continue;
                };
                let origin = world.scenery_origin(id);
                // Every triangle faces up.
                for normal in mesh.face_normals() {
                    assert!(normal[1] > 0.0, "a triangle faces down");
                }
                for (position, color) in mesh.positions.iter().zip(&mesh.colors) {
                    all.push((
                        [
                            origin.east_m + f64::from(position[0]),
                            origin.north_m - f64::from(position[2]),
                            origin.up_m + f64::from(position[1]),
                        ],
                        *color,
                    ));
                }
            }
        }
        all
    }

    #[test]
    fn a_road_is_a_ribbon_on_the_ground_as_wide_as_its_kind() {
        let world = world_with(|projection| {
            vec![
                road(
                    projection,
                    1,
                    RoadClass::Primary,
                    &[[100.0, 300.0], [500.0, 300.0]],
                ),
                road(
                    projection,
                    2,
                    RoadClass::Track,
                    &[[100.0, 500.0], [500.0, 500.0]],
                ),
            ]
        });
        assert!(world.has_side_roads());
        assert_eq!(world.side_road_count(), 2);
        let all = vertices(&world);
        // 50 pieces of 8 m each (or 51), four vertices a piece.
        assert!((400..=410).contains(&all.len()), "{} vertices", all.len());
        for (position, color) in &all {
            let ground = world.ground_height_m(position[0], position[1]);
            assert!((position[2] - ground - LIFT_M).abs() < 0.01);
            assert!((100.0 - 0.01..=500.0 + 0.01).contains(&position[0]));
            // The primary road is 8 m wide and paved; the track 3 m, not.
            if (position[1] - 300.0).abs() < 10.0 {
                assert!(((position[1] - 300.0).abs() - 4.0).abs() < 0.01);
                assert_eq!(*color, PAVED);
            } else {
                assert!(((position[1] - 500.0).abs() - 1.5).abs() < 0.01);
                assert_eq!(*color, UNPAVED);
            }
        }
    }

    #[test]
    fn the_tagged_width_wins_and_tunnels_are_left_out() {
        let world = world_with(|projection| {
            let mut wide = road(
                projection,
                1,
                RoadClass::Minor,
                &[[100.0, 300.0], [200.0, 300.0]],
            );
            wide.width_m = Some(12.0);
            let mut tunnel = road(
                projection,
                2,
                RoadClass::Minor,
                &[[100.0, 500.0], [200.0, 500.0]],
            );
            tunnel.tunnel = true;
            let mut rail = road(
                projection,
                3,
                RoadClass::Minor,
                &[[100.0, 700.0], [200.0, 700.0]],
            );
            rail.kind = LineKind::Railway;
            vec![wide, tunnel, rail]
        });
        let all = vertices(&world);
        assert!(!all.is_empty());
        for (position, _) in &all {
            assert!(
                ((position[1] - 300.0).abs() - 6.0).abs() < 0.01,
                "{position:?}"
            );
        }
    }

    #[test]
    fn the_route_itself_in_the_map_data_is_left_out() {
        let world = world_with(|projection| {
            vec![
                // The same road as the route, 3 m to one side.
                road(
                    projection,
                    1,
                    RoadClass::Secondary,
                    &[[3.0, -900.0], [3.0, 900.0]],
                ),
                // A road that crosses the route.
                road(
                    projection,
                    2,
                    RoadClass::Minor,
                    &[[-200.0, 100.0], [200.0, 100.0]],
                ),
            ]
        });
        let all = vertices(&world);
        // Nothing of the first road; all of the second, right across the
        // route.
        assert!(!all.is_empty());
        for (position, _) in &all {
            assert!((position[1] - 100.0).abs() < 3.0, "{position:?}");
        }
        let reach = |sign: f64| {
            all.iter()
                .map(|(position, _)| position[0] * sign)
                .fold(f64::MIN, f64::max)
        };
        assert!(reach(1.0) > 199.0 && reach(-1.0) > 199.0);
        let mut east: Vec<f64> = all.iter().map(|(position, _)| position[0]).collect();
        east.sort_by(f64::total_cmp);
        assert!(
            east.windows(2)
                .all(|pair| pair[1] - pair[0] <= STEP_M + 0.01)
        );
        // Under the route it lies lower than elsewhere, below the route's
        // surface, which is at 100 m.
        for (position, _) in &all {
            if position[0].abs() < 3.0 {
                assert!(position[2] < 100.0 - 0.05, "{position:?}");
            }
        }
    }

    #[test]
    fn a_road_that_ends_beside_the_route_is_carried_on_to_it() {
        let world = world_with(|projection| {
            vec![
                // Ends 9 m short of the route's centre line, as a road
                // does when the map's copy of the route is off to one
                // side.
                road(
                    projection,
                    1,
                    RoadClass::Minor,
                    &[[200.0, 100.0], [9.0, 100.0]],
                ),
                // Begins 12 m beyond it, on the other side.
                road(
                    projection,
                    2,
                    RoadClass::Minor,
                    &[[-12.0, 300.0], [-200.0, 300.0]],
                ),
                // Ends too far away to be joining the route.
                road(
                    projection,
                    3,
                    RoadClass::Minor,
                    &[[200.0, 500.0], [40.0, 500.0]],
                ),
            ]
        });
        let all = vertices(&world);
        let nearest = |north: f64| {
            all.iter()
                .filter(|(position, _)| (position[1] - north).abs() < 10.0)
                .map(|(position, _)| position[0].abs())
                .fold(f64::MAX, f64::min)
        };
        // The first two reach the centre line (their last piece ends on a
        // sample of the route, 5 m apart at most); the third does not.
        assert!(nearest(100.0) < 1.0, "{}", nearest(100.0));
        assert!(nearest(300.0) < 1.0, "{}", nearest(300.0));
        assert!((nearest(500.0) - 40.0).abs() < 0.01);
    }

    #[test]
    fn the_edges_of_pieces_meet_round_a_corner() {
        let world = world_with(|projection| {
            vec![road(
                projection,
                1,
                RoadClass::Primary,
                &[[100.0, 300.0], [200.0, 300.0], [200.0, 400.0]],
            )]
        });
        // At the corner the two pieces share their edge: no vertex lies
        // alone there.
        let all = vertices(&world);
        let at_corner: Vec<&([f64; 3], [f32; 4])> = all
            .iter()
            .filter(|(position, _)| {
                (position[0] - 200.0).abs() < 6.0 && (position[1] - 300.0).abs() < 6.0
            })
            .collect();
        assert_eq!(at_corner.len(), 4);
        for (position, _) in &at_corner {
            let twins = at_corner
                .iter()
                .filter(|(other, _)| {
                    (other[0] - position[0]).abs() < 1e-3 && (other[1] - position[1]).abs() < 1e-3
                })
                .count();
            assert_eq!(twins, 2);
        }
    }

    #[test]
    fn a_world_without_other_roads_has_none() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        assert!(!world.has_side_roads());
        assert!(world.side_road_chunk_mesh(ChunkId { x: 0, y: 0 }).is_none());
    }
}
