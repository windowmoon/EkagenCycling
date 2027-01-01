//! The roads.
//!
//! Every road of the map data is drawn, the one being ridden among them,
//! as a ribbon as wide as its kind says, laid on the ground exactly as the
//! ground is drawn (see `drape`). Tunnels are left out; a bridge runs
//! straight from one end to the other.
//!
//! The route file is not used for drawing roads at all (spec D-61): it
//! says where the rider goes, and how high. The ground next to the
//! rider's line is levelled to the height the route file gives, so the
//! road of the map data that lies there climbs as the trainer does. Where
//! the map data has no road, none is drawn.

use std::collections::BTreeMap;

use ekagen_geo::LocalProjection;
use ekagen_osm_extract::{LineKind, MapData, RoadClass};

use crate::drape::Surface;
use crate::mesh::MeshData;
use crate::terrain::ChunkId;
use crate::world::{World, WorldPoint};

/// The spacing of the points a road is built from, in metres.
const STEP_M: f64 = 8.0;
/// How far above the ground the surface of the least of roads lies, in
/// metres: enough not to flicker against the terrain, which is drawn from
/// a coarser grid.
const LIFT_M: f64 = 0.08;
/// How much higher each more important kind of road lies than the one
/// below it, in metres. Where two roads overlap, the more important one
/// is on top, everywhere, instead of the two flickering or taking turns.
const LIFT_STEP_M: f64 = 0.015;

/// How important a kind of road is: paths least, motorways most.
fn rank(class: RoadClass) -> u8 {
    match class {
        RoadClass::Path => 0,
        RoadClass::Cycleway => 1,
        RoadClass::Track => 2,
        RoadClass::Service => 3,
        RoadClass::Minor => 4,
        RoadClass::Tertiary => 5,
        RoadClass::Secondary => 6,
        RoadClass::Primary => 7,
        RoadClass::Trunk => 8,
        RoadClass::Motorway => 9,
    }
}

/// The least rank of a road for cars. A path or a cycleway is not drawn
/// where it lies on such a road: pavements and crossings are mapped as
/// lines of their own, and a strip of path on top of the carriageway, or
/// showing through it, looks wrong.
const CARRIAGEWAY_RANK: u8 = 2;

/// How far above the ground the surface of a road of a rank lies.
fn lift_m(rank: u8) -> f64 {
    LIFT_M + LIFT_STEP_M * f64::from(rank)
}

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
struct Road {
    /// Points every [`STEP_M`] or closer along the road.
    points: Vec<[f64; 2]>,
    /// The direction to the right of the road at each point, a unit
    /// vector (east, north), turning evenly round corners.
    sides: Vec<[f64; 2]>,
    half_width_m: f64,
    rank: u8,
    paved: bool,
    bridge: bool,
}

/// All the other roads of a world.
#[derive(Debug, Default)]
pub(crate) struct Roads {
    roads: Vec<Road>,
    /// The pieces of road by the chunk they start in: the road and the
    /// index of the piece's first point.
    by_chunk: BTreeMap<ChunkId, Vec<(u32, u32)>>,
    /// The same pieces by the cell their middle is in, for finding the
    /// roads near a point.
    by_cell: BTreeMap<(i32, i32), Vec<(u32, u32)>>,
}

/// The size of the cells roads are looked up by, in metres. Larger than
/// any piece of road is long and any road is wide, so that everything near
/// a point is in its cell or the eight around it.
const CELL_M: f64 = 48.0;

fn cell_of(point: [f64; 2]) -> (i32, i32) {
    (
        (point[0] / CELL_M).floor() as i32,
        (point[1] / CELL_M).floor() as i32,
    )
}

impl Roads {
    pub fn new(map: &MapData, projection: &LocalProjection, chunk_size_m: f64) -> Self {
        let mut roads = Self::default();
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
            roads.roads.push(Road {
                points,
                sides,
                half_width_m: width_m / 2.0,
                rank: rank(class),
                paved: !matches!(class, RoadClass::Track | RoadClass::Path),
                bridge: line.bridge,
            });
        }
        // Every piece of every road, by where its middle is.
        let middle_of = |road: &Road, piece: usize| {
            [
                (road.points[piece][0] + road.points[piece + 1][0]) / 2.0,
                (road.points[piece][1] + road.points[piece + 1][1]) / 2.0,
            ]
        };
        for (index, road) in roads.roads.iter().enumerate() {
            for piece in 0..road.points.len() - 1 {
                roads
                    .by_cell
                    .entry(cell_of(middle_of(road, piece)))
                    .or_default()
                    .push((index as u32, piece as u32));
            }
        }
        // The pieces to draw, by chunk: all but the pieces of paths and
        // cycleways that lie on a road for cars.
        for (index, road) in roads.roads.iter().enumerate() {
            for piece in 0..road.points.len() - 1 {
                if road.rank < CARRIAGEWAY_RANK
                    && roads.covered(middle_of(road, piece), 0.0, CARRIAGEWAY_RANK)
                {
                    continue;
                }
                let start = road.points[piece];
                let chunk = ChunkId {
                    x: (start[0] / chunk_size_m).floor() as i32,
                    y: (start[1] / chunk_size_m).floor() as i32,
                };
                roads
                    .by_chunk
                    .entry(chunk)
                    .or_default()
                    .push((index as u32, piece as u32));
            }
        }
        roads
    }

    pub fn is_empty(&self) -> bool {
        self.by_chunk.is_empty()
    }

    /// Whether a point is on a road, or within `margin_m` of its edge.
    pub fn covers(&self, point: [f64; 2], margin_m: f64) -> bool {
        self.covered(point, margin_m, 0)
    }

    /// Whether a point is on a road of at least a rank, or within
    /// `margin_m` of its edge.
    fn covered(&self, point: [f64; 2], margin_m: f64, least_rank: u8) -> bool {
        let (cx, cy) = cell_of(point);
        for dy in -1..=1 {
            for dx in -1..=1 {
                let Some(pieces) = self.by_cell.get(&(cx + dx, cy + dy)) else {
                    continue;
                };
                for &(road, piece) in pieces {
                    let road = &self.roads[road as usize];
                    if road.rank < least_rank {
                        continue;
                    }
                    let (a, b) = (road.points[piece as usize], road.points[piece as usize + 1]);
                    // The distance from the point to the piece.
                    let (along, to_point) = (
                        [b[0] - a[0], b[1] - a[1]],
                        [point[0] - a[0], point[1] - a[1]],
                    );
                    let length_squared = along[0] * along[0] + along[1] * along[1];
                    let t = if length_squared > 0.0 {
                        ((to_point[0] * along[0] + to_point[1] * along[1]) / length_squared)
                            .clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let distance = (to_point[0] - along[0] * t).hypot(to_point[1] - along[1] * t);
                    if distance <= road.half_width_m + margin_m {
                        return true;
                    }
                }
            }
        }
        false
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
    /// Whether the map data has any roads to draw.
    pub fn has_roads(&self) -> bool {
        !self.roads.is_empty()
    }

    /// The number of roads that are drawn.
    pub fn road_count(&self) -> usize {
        self.roads.len()
    }

    /// The roads in a terrain chunk as one mesh, relative to
    /// [`World::scenery_origin`], or `None` if there are none.
    pub fn road_chunk_mesh(&self, id: ChunkId) -> Option<MeshData> {
        let pieces = self.roads.by_chunk.get(&id)?;
        let origin = self.scenery_origin(id);
        let mut mesh = MeshData::default();
        let mut surface = Surface::new(self);
        for &(road, piece) in pieces {
            let road = &self.roads.roads[road as usize];
            let piece = piece as usize;
            let color = if road.paved { PAVED } else { UNPAVED };
            // The two edges at each end of the piece: left and right at
            // the start, then at the end.
            let mut edges = [[0.0f64; 2]; 4];
            for (end, index) in [piece, piece + 1].into_iter().enumerate() {
                let (point, side) = (road.points[index], road.sides[index]);
                for (edge, sign) in [-1.0, 1.0].into_iter().enumerate() {
                    edges[end * 2 + edge] = [
                        point[0] + side[0] * road.half_width_m * sign,
                        point[1] + side[1] * road.half_width_m * sign,
                    ];
                }
            }
            let [left_a, right_a, left_b, right_b] = edges;
            if !road.bridge {
                // Laid on the ground exactly as the ground is drawn, so
                // that no part of the road floats or sinks.
                surface.lay(
                    &mut mesh,
                    &[left_a, right_a, right_b, left_b],
                    lift_m(road.rank),
                    origin,
                    color,
                );
                continue;
            }
            // A bridge is a flat strip from one end to the other.
            let heights = [
                self.bridge_height_m(road, road.points[piece]),
                self.bridge_height_m(road, road.points[piece + 1]),
            ];
            let corner = |edge: [f64; 2], end: usize| {
                WorldPoint {
                    east_m: edge[0],
                    north_m: edge[1],
                    up_m: heights[end] + lift_m(road.rank),
                }
                .relative_to(origin)
            };
            let first = [
                corner(left_a, 0),
                corner(right_a, 0),
                corner(right_b, 1),
                corner(left_b, 1),
            ]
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
    fn bridge_height_m(&self, road: &Road, point: [f64; 2]) -> f64 {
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
                let Some(mesh) = world.road_chunk_mesh(id) else {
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
        assert!(world.has_roads());
        assert_eq!(world.road_count(), 2);
        let all = vertices(&world);
        // 50 pieces of 8 m each, cut further along the grid of the ground.
        assert!(all.len() >= 400, "{} vertices", all.len());
        for (position, color) in &all {
            let ground = world.ground_height_m(position[0], position[1]);
            // The primary road lies higher than the track.
            let lift = if (position[1] - 300.0).abs() < 10.0 {
                lift_m(rank(RoadClass::Primary))
            } else {
                lift_m(rank(RoadClass::Track))
            };
            assert!((position[2] - ground - lift).abs() < 0.01);
            assert!((100.0 - 0.01..=500.0 + 0.01).contains(&position[0]));
            // The primary road is 8 m wide and paved; the track 3 m, not.
            if (position[1] - 300.0).abs() < 10.0 {
                assert!((position[1] - 300.0).abs() <= 4.0 + 0.01);
                assert_eq!(*color, PAVED);
            } else {
                assert!((position[1] - 500.0).abs() <= 1.5 + 0.01);
                assert_eq!(*color, UNPAVED);
            }
        }
        // Both roads are as wide as that: their edges are there.
        let widest = |north: f64| {
            all.iter()
                .map(|(position, _)| (position[1] - north).abs())
                .filter(|across| *across < 10.0)
                .fold(0.0, f64::max)
        };
        assert!((widest(300.0) - 4.0).abs() < 0.01);
        assert!((widest(500.0) - 1.5).abs() < 0.01);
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
            assert!((position[1] - 300.0).abs() <= 6.0 + 0.01, "{position:?}");
        }
    }

    #[test]
    fn the_road_being_ridden_is_drawn_from_the_map_data_like_any_other() {
        let world = world_with(|projection| {
            vec![
                // The road the route follows, as the map has it: 3 m to
                // one side of the rider's line.
                road(
                    projection,
                    1,
                    RoadClass::Secondary,
                    &[[3.0, -900.0], [3.0, 900.0]],
                ),
                // A road that crosses it.
                road(
                    projection,
                    2,
                    RoadClass::Minor,
                    &[[-200.0, 100.0], [200.0, 100.0]],
                ),
            ]
        });
        let all = vertices(&world);
        // The first road is there from end to end, 7 m wide, lying on the
        // ground that is levelled beside the rider's line: just under the
        // height the route file gives, which is 100 m.
        let along: Vec<&([f64; 3], [f32; 4])> = all
            .iter()
            .filter(|(position, _)| (position[1] - 100.0).abs() > 10.0)
            .collect();
        let reach = |sign: f64| {
            along
                .iter()
                .map(|(position, _)| position[1] * sign)
                .fold(f64::MIN, f64::max)
        };
        assert!(reach(1.0) > 899.0 && reach(-1.0) > 899.0);
        for (position, _) in &along {
            assert!((position[0] - 3.0).abs() <= 3.5 + 0.01, "{position:?}");
            let expected =
                100.0 - world.settings().road_clearance_m + lift_m(rank(RoadClass::Secondary));
            assert!((position[2] - expected).abs() < 0.01, "{position:?}");
        }
        // The crossing road runs right through, at the same height where
        // the two meet.
        let mut east: Vec<f64> = all
            .iter()
            .filter(|(position, _)| (position[1] - 100.0).abs() < 3.0)
            .map(|(position, _)| position[0])
            .collect();
        east.sort_by(f64::total_cmp);
        assert!(east[0] < -199.0 && east[east.len() - 1] > 199.0);
        assert!(
            east.windows(2)
                .all(|pair| pair[1] - pair[0] <= STEP_M + 0.01)
        );
    }

    #[test]
    fn a_path_is_not_drawn_where_it_lies_on_a_road_for_cars() {
        let world = world_with(|projection| {
            vec![
                // A road, 8 m wide.
                road(
                    projection,
                    1,
                    RoadClass::Primary,
                    &[[100.0, 300.0], [500.0, 300.0]],
                ),
                // A pavement mapped along it, 2 m from its centre line:
                // on the carriageway as drawn.
                road(
                    projection,
                    2,
                    RoadClass::Path,
                    &[[100.0, 302.0], [500.0, 302.0]],
                ),
                // A path that crosses the road.
                road(
                    projection,
                    3,
                    RoadClass::Path,
                    &[[300.0, 200.0], [300.0, 400.0]],
                ),
                // A cycleway beside the road, clear of it.
                road(
                    projection,
                    4,
                    RoadClass::Cycleway,
                    &[[100.0, 310.0], [500.0, 310.0]],
                ),
                // A minor road that crosses it: roads for cars overlap.
                road(
                    projection,
                    5,
                    RoadClass::Minor,
                    &[[400.0, 200.0], [400.0, 400.0]],
                ),
            ]
        });
        let all = vertices(&world);
        let unpaved: Vec<&([f64; 3], [f32; 4])> =
            all.iter().filter(|(_, color)| *color == UNPAVED).collect();
        // Nothing of the pavement; the crossing path stops at the edges of
        // the road and goes on beyond it.
        assert!(!unpaved.is_empty());
        for (position, _) in &unpaved {
            assert!((position[0] - 300.0).abs() < 1.0, "{position:?}");
            assert!((position[1] - 300.0).abs() >= 4.0 - 0.01, "{position:?}");
        }
        let north: Vec<f64> = unpaved.iter().map(|(position, _)| position[1]).collect();
        assert!(north.iter().any(|&north| north < 210.0));
        assert!(north.iter().any(|&north| north > 390.0));
        // The pieces that stop at the road come close to its edge.
        let nearest = north
            .iter()
            .map(|north| (north - 300.0).abs())
            .fold(f64::MAX, f64::min);
        assert!(nearest <= 4.0 + STEP_M, "{nearest}");
        // The cycleway is all there, and so is the minor road, which lies
        // lower than the primary road where they cross.
        let at = |east: f64, north: f64| {
            all.iter()
                .filter(|(position, _)| {
                    (position[0] - east).abs() < 6.0 && (position[1] - north).abs() < 6.0
                })
                .map(|(position, _)| position[2])
                .collect::<Vec<f64>>()
        };
        assert!(!at(300.0, 310.0).is_empty());
        let crossing = at(400.0, 300.0);
        let (low, high) = crossing
            .iter()
            .fold((f64::MAX, f64::MIN), |(low, high), &up| {
                (low.min(up), high.max(up))
            });
        let step = lift_m(rank(RoadClass::Primary)) - lift_m(rank(RoadClass::Minor));
        assert!((high - low - step).abs() < 0.01, "{low} to {high}");
        assert!(step > 0.03);
    }

    #[test]
    fn points_on_and_beside_a_road_are_found() {
        let world = world_with(|projection| {
            vec![road(
                projection,
                1,
                RoadClass::Primary,
                &[[100.0, 300.0], [500.0, 300.0]],
            )]
        });
        let roads = &world.roads;
        // 8 m wide: 4 m either side of the centre line.
        assert!(roads.covers([300.0, 300.0], 0.0));
        assert!(roads.covers([300.0, 303.9], 0.0));
        assert!(!roads.covers([300.0, 304.1], 0.0));
        assert!(roads.covers([300.0, 305.9], 2.0));
        assert!(!roads.covers([300.0, 306.1], 2.0));
        // Beyond its ends it is not there.
        assert!(!roads.covers([90.0, 300.0], 0.0));
        assert!(roads.covers([97.0, 300.0], 0.0));
        assert!(!roads.covers([300.0, 500.0], 30.0));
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
        // Round the corner the pieces neither overlap nor leave a gap: the
        // road covers its length times its width, two legs of 100 m, 8 m
        // wide, less a little where the joint is narrower than a true
        // mitre.
        let mut area = 0.0f64;
        for y in -5..5 {
            for x in -5..5 {
                if let Some(mesh) = world.road_chunk_mesh(ChunkId { x, y }) {
                    area += mesh
                        .face_normals()
                        .map(|normal| f64::from(normal[1]) / 2.0)
                        .sum::<f64>();
                }
            }
        }
        assert!((1570.0..=1600.5).contains(&area), "{area} m²");
        // The outer edge of the joint is there, out along the diagonal.
        let reach = 4.0 * std::f64::consts::FRAC_1_SQRT_2;
        let all = vertices(&world);
        assert!(all.iter().any(|(position, _)| {
            (position[0] - 200.0 - reach).abs() < 0.01 && (position[1] - 300.0 + reach).abs() < 0.01
        }));
    }

    #[test]
    fn a_world_without_other_roads_has_none() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        assert!(!world.has_roads());
        assert!(world.road_chunk_mesh(ChunkId { x: 0, y: 0 }).is_none());
    }
}
