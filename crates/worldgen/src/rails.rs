//! Railways: the track, and trains standing on it (spec D-57).
//!
//! The track follows the railway lines of the map data: a bed of ballast
//! with two rails, laid on the ground. Tunnels are left out. On a bridge
//! the track runs straight from one end to the other.
//!
//! Trains are decided per line by fixed random numbers of the world's seed
//! and the line's OpenStreetMap identifier (spec 5.6): whether a line has
//! a train, where along it, which way it faces and what it is made of.
//! Their cars are props, drawn by the application with models of the part
//! set.

use std::collections::BTreeMap;

use ekagen_geo::LocalProjection;
use ekagen_osm_extract::{LineKind, MapData};

use crate::hash::{hash, unit};
use crate::mesh::MeshData;
use crate::props::{PropKind, PropPlacement};
use crate::road_index::RoadIndex;
use crate::terrain::ChunkId;
use crate::world::{World, WorldPoint};

/// Salts for the different uses of random numbers in this module.
const SALT_TRAIN: u64 = 60;
const SALT_WHERE: u64 = 61;
const SALT_FACING: u64 = 62;
const SALT_MAKEUP: u64 = 63;
const SALT_LENGTH: u64 = 64;
const SALT_MODEL: u64 = 65;
const SALT_SIDE: u64 = 66;

/// The spacing of the points the track is built from, in metres.
const STEP_M: f64 = 8.0;
/// Half the width of the bed of ballast, in metres, and how far its top is
/// above the ground.
const BED_HALF_WIDTH_M: f64 = 1.7;
const BED_HEIGHT_M: f64 = 0.25;
/// How far each rail is from the centre line, its width, and how far its
/// top is above the bed, in metres.
const RAIL_OFFSET_M: f64 = 0.72;
const RAIL_WIDTH_M: f64 = 0.14;
const RAIL_HEIGHT_M: f64 = 0.15;

/// Colours, in linear RGB.
const BALLAST: [f32; 4] = [0.22, 0.20, 0.18, 1.0];
const RAIL: [f32; 4] = [0.10, 0.09, 0.09, 1.0];

/// The distance from one car of a train to the next, in metres. The
/// models of the part set are scaled to fit.
const CAR_PITCH_M: f64 = 10.4;
/// The chance that a line long enough has a train standing on it.
const TRAIN_CHANCE: f64 = 0.15;
/// The same for a line that comes near the road, where the rider can see
/// it: a route that only crosses railways would otherwise hardly ever
/// show a train. Such a train waits near the road.
const TRAIN_CHANCE_NEAR_ROAD: f64 = 0.7;
/// How near the road a line must come for that, in metres.
const NEAR_ROAD_M: f64 = 400.0;
/// How far a train near the road stands from the point of the line
/// nearest the road, at least and at most, in metres.
const WAITING_GAP_M: (f64, f64) = (15.0, 60.0);
/// No car stands closer to the road's centre line than this, in metres.
const ROAD_CLEARANCE_M: f64 = 12.0;
/// A line within this distance of the road is taken to cross it, for the
/// list of crossings in the log, in metres.
const CROSSING_M: f64 = 30.0;

/// One railway line in the world plane.
#[derive(Debug, Clone, PartialEq)]
struct RailLine {
    id: i64,
    /// Points every [`STEP_M`] or closer along the line.
    points: Vec<[f64; 2]>,
    bridge: bool,
}

/// One car of a train, before its height is known.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Car {
    line: u32,
    kind: PropKind,
    position: [f64; 2],
    /// The way the car faces, a unit vector (east, north).
    facing: [f64; 2],
    variant: u32,
}

/// All the railways of a world.
#[derive(Debug, Default)]
pub(crate) struct Rails {
    lines: Vec<RailLine>,
    /// The pieces of track by the chunk they start in: the line and the
    /// index of the piece's first point.
    track_by_chunk: BTreeMap<ChunkId, Vec<(u32, u32)>>,
    cars_by_chunk: BTreeMap<ChunkId, Vec<Car>>,
    /// Where along the road a railway crosses it or comes right up to it,
    /// in metres from the start, in order and at least 500 m apart.
    crossings_m: Vec<f64>,
}

impl Rails {
    pub fn new(
        map: &MapData,
        projection: &LocalProjection,
        chunk_size_m: f64,
        seed: u64,
        road: &RoadIndex,
        road_spacing_m: f64,
    ) -> Self {
        let chunk_of = |point: [f64; 2]| ChunkId {
            x: (point[0] / chunk_size_m).floor() as i32,
            y: (point[1] / chunk_size_m).floor() as i32,
        };
        let mut rails = Self::default();
        for line in &map.lines {
            if line.kind != LineKind::Railway || line.tunnel {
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
            let points = resample(&corners);
            if points.len() < 2 {
                continue;
            }
            let index = rails.lines.len() as u32;
            // Every point but the last begins a piece of track.
            for (piece, start) in points[..points.len() - 1].iter().enumerate() {
                rails
                    .track_by_chunk
                    .entry(chunk_of(*start))
                    .or_default()
                    .push((index, piece as u32));
            }
            // The point of the line nearest the road, if it comes near.
            let nearest = points
                .iter()
                .enumerate()
                .filter_map(|(point, position)| {
                    let (sample, distance_m) =
                        road.nearest_sample_within(*position, NEAR_ROAD_M)?;
                    Some((distance_m, point, sample))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
            if let Some((distance_m, _, sample)) = nearest
                && distance_m <= CROSSING_M
            {
                rails.crossings_m.push(sample as f64 * road_spacing_m);
            }
            let near_road = nearest.map(|(_, point, _)| point);
            for car in train_on(line.id, index, &points, seed, near_road) {
                if road
                    .nearest_within(car.position, ROAD_CLEARANCE_M)
                    .is_some()
                {
                    continue;
                }
                rails
                    .cars_by_chunk
                    .entry(chunk_of(car.position))
                    .or_default()
                    .push(car);
            }
            rails.lines.push(RailLine {
                id: line.id,
                points,
                bridge: line.bridge,
            });
        }
        // Double track and the pieces of a line meet the road at the same
        // place: keep one of each cluster.
        rails.crossings_m.sort_by(f64::total_cmp);
        let mut last = f64::NEG_INFINITY;
        rails.crossings_m.retain(|&crossing| {
            let keep = crossing - last >= 500.0;
            if keep {
                last = crossing;
            }
            keep
        });
        rails
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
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

/// The cars of the train standing on a line, if it has one.
///
/// `near_road` is the index of the point of the line nearest the road, if
/// the line comes near it.
fn train_on(
    id: i64,
    line: u32,
    points: &[[f64; 2]],
    seed: u64,
    near_road: Option<usize>,
) -> Vec<Car> {
    let random = |salt: u64| unit(hash(seed, id, 0, salt));
    let chance = if near_road.is_some() {
        TRAIN_CHANCE_NEAR_ROAD
    } else {
        TRAIN_CHANCE
    };
    if random(SALT_TRAIN) >= chance {
        return Vec::new();
    }
    // Distances along the line.
    let mut along = vec![0.0];
    for pair in points.windows(2) {
        let step = (pair[1][0] - pair[0][0]).hypot(pair[1][1] - pair[0][1]);
        along.push(along[along.len() - 1] + step);
    }
    let length = along[along.len() - 1];

    // Half the trains are a locomotive with wagons, half a set of railcars
    // that are all the same model.
    let freight = random(SALT_MAKEUP) < 0.5;
    let wanted = if freight {
        4 + (random(SALT_LENGTH) * 5.0) as usize
    } else {
        2 + (random(SALT_LENGTH) * 4.0) as usize
    };
    // As many cars as the line has room for, clear of its ends.
    let room = ((length - CAR_PITCH_M) / CAR_PITCH_M).floor();
    if room < 2.0 {
        return Vec::new();
    }
    let count = wanted.min(room as usize);
    let train_length = count as f64 * CAR_PITCH_M;
    let (first_start, last_start) = (CAR_PITCH_M / 2.0, length - train_length - CAR_PITCH_M / 2.0);
    let reversed = random(SALT_FACING) < 0.5;
    let start = match near_road {
        // Anywhere on the line.
        None => first_start + random(SALT_WHERE) * (last_start - first_start),
        // Waiting a little way from the road, on one side of it or the
        // other, as far as the line allows.
        Some(point) => {
            let gap = WAITING_GAP_M.0 + random(SALT_WHERE) * (WAITING_GAP_M.1 - WAITING_GAP_M.0);
            let before = along[point] - gap - train_length;
            let after = along[point] + gap;
            let (preferred, other) = if random(SALT_SIDE) < 0.5 {
                (before, after)
            } else {
                (after, before)
            };
            let fits = |start: f64| start >= first_start && start <= last_start;
            if fits(preferred) {
                preferred
            } else if fits(other) {
                other
            } else {
                preferred.clamp(first_start, last_start.max(first_start))
            }
        }
    };
    let set_model = (hash(seed, id, 0, SALT_MODEL) >> 32) as u32;

    (0..count)
        .map(|car| {
            let middle = start + (car as f64 + 0.5) * CAR_PITCH_M;
            // The piece of the line the middle of the car is on.
            let piece = along
                .partition_point(|&distance| distance <= middle)
                .clamp(1, points.len() - 1);
            let (a, b) = (points[piece - 1], points[piece]);
            let span = (along[piece] - along[piece - 1]).max(1e-9);
            let t = (middle - along[piece - 1]) / span;
            let sign = if reversed { -1.0 } else { 1.0 };
            // The locomotive leads: it is the first car in the direction
            // the train faces.
            let leads = if reversed { car == 0 } else { car == count - 1 };
            let (kind, variant) = if !freight {
                (PropKind::Railcar, set_model)
            } else if leads {
                (PropKind::Locomotive, set_model)
            } else {
                (
                    PropKind::Wagon,
                    (hash(seed, id, car as i64 + 1, SALT_MODEL) >> 32) as u32,
                )
            };
            Car {
                line,
                kind,
                position: [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
                facing: [sign * (b[0] - a[0]) / span, sign * (b[1] - a[1]) / span],
                variant,
            }
        })
        .collect()
}

impl World {
    /// Whether the map data has any railways.
    pub fn has_rails(&self) -> bool {
        !self.rails.is_empty()
    }

    /// The origin that the track and the props of a chunk are given
    /// relative to.
    pub fn scenery_origin(&self, id: ChunkId) -> WorldPoint {
        let size = self.terrain_chunk_size_m();
        let (west, south) = (f64::from(id.x) * size, f64::from(id.y) * size);
        WorldPoint {
            east_m: west,
            north_m: south,
            up_m: self.ground_height_m(west + size / 2.0, south + size / 2.0),
        }
    }

    /// The height of the top of the bed of ballast of a line at one of its
    /// points.
    fn bed_height_m(&self, line: &RailLine, point: [f64; 2]) -> f64 {
        let ground = |point: [f64; 2]| self.ground_height_m(point[0], point[1]);
        if !line.bridge {
            return ground(point) + BED_HEIGHT_M;
        }
        // A bridge runs straight from one end to the other, and never
        // under the ground.
        let (first, last) = (line.points[0], line.points[line.points.len() - 1]);
        let span = (last[0] - first[0]).hypot(last[1] - first[1]).max(1e-9);
        let t = ((point[0] - first[0]).hypot(point[1] - first[1]) / span).clamp(0.0, 1.0);
        let level = ground(first) + (ground(last) - ground(first)) * t;
        level.max(ground(point)) + BED_HEIGHT_M
    }

    /// The track in a terrain chunk as one mesh, relative to
    /// [`World::scenery_origin`], or `None` if there is none.
    pub fn rail_chunk_mesh(&self, id: ChunkId) -> Option<MeshData> {
        let pieces = self.rails.track_by_chunk.get(&id)?;
        let origin = self.scenery_origin(id);
        let mut mesh = MeshData::default();
        for &(line, piece) in pieces {
            let line = &self.rails.lines[line as usize];
            let (a, b) = (line.points[piece as usize], line.points[piece as usize + 1]);
            let length = (b[0] - a[0]).hypot(b[1] - a[1]);
            if length <= 0.0 {
                continue;
            }
            // To the right of the direction of travel.
            let side = [(b[1] - a[1]) / length, -(b[0] - a[0]) / length];
            let heights = [self.bed_height_m(line, a), self.bed_height_m(line, b)];
            let at = |end: usize, across_m: f64, up_m: f64| {
                let point = [a, b][end];
                WorldPoint {
                    east_m: point[0] + side[0] * across_m,
                    north_m: point[1] + side[1] * across_m,
                    up_m: heights[end] + up_m,
                }
                .relative_to(origin)
            };
            // A strip from `left` to `right` (metres to the right of the
            // centre line, and above the bed), facing up or outwards.
            let mut strip = |left: (f64, f64), right: (f64, f64), normal: [f32; 3], color| {
                let corners = [
                    at(0, left.0, left.1),
                    at(0, right.0, right.1),
                    at(1, right.0, right.1),
                    at(1, left.0, left.1),
                ];
                let first = corners.map(|corner| mesh.push_vertex(corner, normal, color))[0];
                mesh.push_quad(first, first + 1, first + 2, first + 3);
            };
            let up = [0.0, 1.0, 0.0];
            // Outwards, in render axes (x east, z south).
            let right = [side[0] as f32, 0.0, -side[1] as f32];
            let left = [-right[0], 0.0, -right[2]];
            let skirt = -(BED_HEIGHT_M + 0.6);
            strip(
                (-BED_HALF_WIDTH_M, 0.0),
                (BED_HALF_WIDTH_M, 0.0),
                up,
                BALLAST,
            );
            strip(
                (BED_HALF_WIDTH_M, 0.0),
                (BED_HALF_WIDTH_M + 0.5, skirt),
                right,
                BALLAST,
            );
            strip(
                (-BED_HALF_WIDTH_M - 0.5, skirt),
                (-BED_HALF_WIDTH_M, 0.0),
                left,
                BALLAST,
            );
            for offset in [-RAIL_OFFSET_M, RAIL_OFFSET_M] {
                strip(
                    (offset - RAIL_WIDTH_M / 2.0, RAIL_HEIGHT_M),
                    (offset + RAIL_WIDTH_M / 2.0, RAIL_HEIGHT_M),
                    up,
                    RAIL,
                );
            }
        }
        (!mesh.indices.is_empty()).then_some(mesh)
    }

    /// The cars of the trains standing in a terrain chunk, relative to
    /// [`World::scenery_origin`].
    pub(crate) fn train_cars_in(&self, id: ChunkId, origin: WorldPoint) -> Vec<PropPlacement> {
        let Some(cars) = self.rails.cars_by_chunk.get(&id) else {
            return Vec::new();
        };
        cars.iter()
            .map(|car| {
                let line = &self.rails.lines[car.line as usize];
                let place = WorldPoint {
                    east_m: car.position[0],
                    north_m: car.position[1],
                    up_m: self.bed_height_m(line, car.position) + RAIL_HEIGHT_M,
                };
                PropPlacement {
                    kind: car.kind,
                    offset: place.relative_to(origin),
                    // Render axes: x east, z south. The models face +z.
                    yaw: car.facing[0].atan2(-car.facing[1]) as f32,
                    variant: car.variant,
                }
            })
            .collect()
    }

    /// The number of railway lines and of train cars standing on them, for
    /// the log.
    pub fn rail_stats(&self) -> (usize, usize) {
        let cars = self.rails.cars_by_chunk.values().map(Vec::len).sum();
        (self.rails.lines.len(), cars)
    }

    /// Where along the road a railway crosses it or comes right up to it,
    /// in metres from the start. For the log: it tells where to go to see
    /// a train.
    pub fn rail_crossings_m(&self) -> &[f64] {
        &self.rails.crossings_m
    }

    /// The identifiers of the lines, for tests.
    #[cfg(test)]
    fn rail_ids(&self) -> Vec<i64> {
        self.rails.lines.iter().map(|line| line.id).collect()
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

    fn line(projection: &LocalProjection, id: i64, points: &[[f64; 2]]) -> Line {
        Line {
            kind: LineKind::Railway,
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

    fn world_with(lines: impl Fn(&LocalProjection) -> Vec<Line>, seed: u64) -> World {
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let mut map = map_of(Vec::new());
        map.lines = lines(&projection);
        World::new(
            &route,
            flat_terrain(100.0),
            Some(&map),
            WorldSettings {
                seed,
                ..WorldSettings::default()
            },
        )
    }

    /// Every chunk's track and train cars, with positions in the world.
    fn everything(world: &World) -> (usize, Vec<(PropKind, [f64; 3], f32, u32)>) {
        let mut triangles = 0;
        let mut cars = Vec::new();
        for y in -5..5 {
            for x in -5..5 {
                let id = ChunkId { x, y };
                if let Some(mesh) = world.rail_chunk_mesh(id) {
                    triangles += mesh.triangle_count();
                }
                let origin = world.scenery_origin(id);
                for car in world.train_cars_in(id, origin) {
                    cars.push((
                        car.kind,
                        [
                            origin.east_m + f64::from(car.offset[0]),
                            origin.north_m - f64::from(car.offset[2]),
                            origin.up_m + f64::from(car.offset[1]),
                        ],
                        car.yaw,
                        car.variant,
                    ));
                }
            }
        }
        (triangles, cars)
    }

    #[test]
    fn the_track_follows_the_line() {
        // 800 m east along north = 300, 200 m east of the road at its
        // nearest.
        let world = world_with(
            |projection| vec![line(projection, 7, &[[200.0, 300.0], [1000.0, 300.0]])],
            1,
        );
        assert!(world.has_rails());
        assert_eq!(world.rail_ids(), [7]);
        let (triangles, _) = everything(&world);
        // 100 pieces of 8 m (or 101 of a hair less, by rounding), ten
        // triangles each.
        assert!(
            triangles == 1000 || triangles == 1010,
            "{triangles} triangles"
        );

        let id = world.terrain_chunk_at(500.0, 300.0);
        let origin = world.scenery_origin(id);
        let mesh = world.rail_chunk_mesh(id).unwrap();
        let ground = world.ground_height_m(500.0, 300.0);
        for (position, normal) in mesh.positions.iter().zip(&mesh.normals) {
            let north_m = origin.north_m - f64::from(position[2]);
            let up_m = origin.up_m + f64::from(position[1]);
            // Within the bed and its skirts, on the ground.
            assert!((north_m - 300.0).abs() <= BED_HALF_WIDTH_M + 0.5 + 0.01);
            assert!(up_m <= ground + BED_HEIGHT_M + RAIL_HEIGHT_M + 0.01);
            assert!(up_m >= ground - 0.61);
            let length = normal.iter().map(|v| v * v).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 1e-5);
        }
        // Every triangle faces the way its vertices say.
        for (triangle, normal) in mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .zip(mesh.face_normals())
        {
            let stated = mesh.normals[triangle[0] as usize];
            let dot = normal[0] * stated[0] + normal[1] * stated[1] + normal[2] * stated[2];
            assert!(dot > 0.0, "triangle {triangle:?} faces the wrong way");
        }
    }

    #[test]
    fn tunnels_have_no_track_and_other_lines_are_not_railways() {
        let world = world_with(
            |projection| {
                let mut tunnel = line(projection, 1, &[[200.0, 300.0], [600.0, 300.0]]);
                tunnel.tunnel = true;
                let mut river = line(projection, 2, &[[200.0, 400.0], [600.0, 400.0]]);
                river.kind = LineKind::River;
                vec![tunnel, river]
            },
            1,
        );
        assert!(!world.has_rails());
        assert_eq!(everything(&world), (0, Vec::new()));
    }

    #[test]
    fn a_bridge_runs_straight_across_a_dip() {
        // Ground at 100 m, with a valley 20 m deep between 400 m and 600 m
        // east.
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let mut map = map_of(Vec::new());
        let mut bridge = line(&projection, 1, &[[300.0, 300.0], [700.0, 300.0]]);
        bridge.bridge = true;
        map.lines = vec![bridge];
        let valley = projection;
        let terrain: std::sync::Arc<dyn ekagen_terrain::ElevationSource> =
            std::sync::Arc::new(move |position: ekagen_geo::LatLon| {
                let east = valley.to_local(position).east_m;
                Some(if (400.0..600.0).contains(&east) {
                    80.0
                } else {
                    100.0
                })
            });
        let world = World::new(&route, terrain, Some(&map), WorldSettings::default());
        let id = world.terrain_chunk_at(500.0, 300.0);
        let origin = world.scenery_origin(id);
        let mesh = world.rail_chunk_mesh(id).unwrap();
        // The top of the bed stays level over the valley.
        let tops: Vec<f64> = mesh
            .positions
            .iter()
            .zip(&mesh.colors)
            .filter(|(_, color)| **color == RAIL)
            .map(|(position, _)| origin.up_m + f64::from(position[1]))
            .collect();
        assert!(!tops.is_empty());
        for top in tops {
            assert!(
                (top - (100.0 + BED_HEIGHT_M + RAIL_HEIGHT_M)).abs() < 0.05,
                "{top}"
            );
        }
    }

    #[test]
    fn some_lines_have_trains_standing_on_them() {
        // Two hundred parallel lines, 400 m long, too far from the road to
        // count as near it.
        let lines = |projection: &LocalProjection| {
            (0..200)
                .map(|index| {
                    let north = -900.0 + 9.0 * f64::from(index);
                    line(
                        projection,
                        i64::from(index) + 1,
                        &[[500.0, north], [900.0, north]],
                    )
                })
                .collect::<Vec<_>>()
        };
        let world = world_with(lines, 1);
        let (_, cars) = everything(&world);
        assert_eq!(world.rail_stats(), (200, cars.len()));

        // Group the cars by line: each line's are on one north value.
        let mut trains: BTreeMap<i64, Vec<&(PropKind, [f64; 3], f32, u32)>> = BTreeMap::new();
        for car in &cars {
            trains
                .entry((car.1[1] * 10.0).round() as i64)
                .or_default()
                .push(car);
        }
        // About 15% of the lines.
        assert!((15..50).contains(&trains.len()), "{} trains", trains.len());
        let mut freight = 0;
        for train in trains.values() {
            assert!((2..=8).contains(&train.len()), "{} cars", train.len());
            let mut east: Vec<f64> = train.iter().map(|car| car.1[0]).collect();
            east.sort_by(f64::total_cmp);
            // On the line, clear of its ends, evenly coupled.
            assert!(east[0] >= 500.0 + CAR_PITCH_M / 2.0 - 0.01);
            assert!(east[east.len() - 1] <= 900.0 - CAR_PITCH_M / 2.0 + 0.01);
            for pair in east.windows(2) {
                assert!((pair[1] - pair[0] - CAR_PITCH_M).abs() < 0.01);
            }
            // On the rails, all facing the same way along the line.
            let ground = world.ground_height_m(train[0].1[0], train[0].1[1]);
            for car in train {
                assert!((car.1[2] - (ground + BED_HEIGHT_M + RAIL_HEIGHT_M)).abs() < 0.01);
                assert_eq!(car.2, train[0].2);
                assert!(car.2.sin().abs() > 0.999);
            }
            let locomotives: Vec<_> = train
                .iter()
                .filter(|car| car.0 == PropKind::Locomotive)
                .collect();
            if train.iter().all(|car| car.0 == PropKind::Railcar) {
                // A set: every car is the same model.
                assert!(train.iter().all(|car| car.3 == train[0].3));
            } else {
                freight += 1;
                // One locomotive, at the end the train faces.
                assert_eq!(locomotives.len(), 1);
                let facing_east = train[0].2.sin() > 0.0;
                let lead = if facing_east {
                    east[east.len() - 1]
                } else {
                    east[0]
                };
                assert!((locomotives[0].1[0] - lead).abs() < 0.01);
                assert!(train.iter().filter(|car| car.0 == PropKind::Wagon).count() >= 1);
            }
        }
        assert!(
            freight > 2 && freight < trains.len() - 2,
            "{freight} freight trains"
        );

        // The same seed gives the same trains; another seed gives others.
        assert_eq!(everything(&world_with(lines, 1)).1, cars);
        assert_ne!(everything(&world_with(lines, 2)).1, cars);
    }

    #[test]
    fn trains_wait_near_where_the_line_meets_the_road() {
        // Two hundred lines across the road (which runs north along
        // east = 0), each 600 m long.
        let lines = |projection: &LocalProjection| {
            (0..200)
                .map(|index| {
                    let north = -900.0 + 9.0 * f64::from(index);
                    line(
                        projection,
                        i64::from(index) + 1,
                        &[[-300.0, north], [300.0, north]],
                    )
                })
                .collect::<Vec<_>>()
        };
        let world = world_with(lines, 1);
        let (_, cars) = everything(&world);
        let mut trains: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
        for car in &cars {
            trains
                .entry((car.1[1] * 10.0).round() as i64)
                .or_default()
                .push(car.1[0]);
        }
        // Most lines that meet the road have a train.
        assert!(
            (110..175).contains(&trains.len()),
            "{} trains",
            trains.len()
        );
        let (mut west, mut east) = (0, 0);
        for train in trains.values() {
            // On one side of the road, close to it but clear of it.
            let nearest = train
                .iter()
                .map(|east_m| east_m.abs())
                .fold(f64::MAX, f64::min);
            assert!(
                nearest >= ROAD_CLEARANCE_M,
                "a car {nearest} m from the road"
            );
            assert!(
                nearest <= WAITING_GAP_M.1 + CAR_PITCH_M,
                "a train {nearest} m away"
            );
            assert!(
                train
                    .iter()
                    .all(|east_m| east_m.signum() == train[0].signum())
            );
            if train[0] < 0.0 {
                west += 1;
            } else {
                east += 1;
            }
        }
        assert!(west > 20 && east > 20, "{west} west, {east} east");

        // The lines all meet the road within 1.8 km of it: the crossings
        // are listed once per 500 m or so.
        let crossings = world.rail_crossings_m();
        assert!((3..=5).contains(&crossings.len()), "{crossings:?}");
        assert!(crossings.windows(2).all(|pair| pair[1] - pair[0] >= 500.0));
        assert!(
            crossings
                .iter()
                .all(|crossing| (0.0..=2000.0).contains(crossing))
        );
    }

    #[test]
    fn short_lines_have_no_trains() {
        let lines = |projection: &LocalProjection| {
            (0..200)
                .map(|index| {
                    let north = -900.0 + 9.0 * f64::from(index);
                    line(
                        projection,
                        i64::from(index) + 1,
                        &[[200.0, north], [225.0, north]],
                    )
                })
                .collect::<Vec<_>>()
        };
        assert!(everything(&world_with(lines, 1)).1.is_empty());
    }
}
