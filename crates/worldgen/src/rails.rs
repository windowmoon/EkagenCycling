//! Railways: the track, and trains standing on it (spec D-57).
//!
//! The track follows the railway lines of the map data: a bed of ballast
//! with two rails, laid on the ground. Tunnels are left out. On a bridge
//! the track runs straight from one end to the other.
//!
//! The map data cuts a railway into many short lines, at every bridge,
//! crossing and switch. For trains, lines that meet end to end are joined
//! into stretches first. Trains are then decided per stretch by fixed
//! random numbers of the world's seed and the OpenStreetMap identifier of
//! one of its lines (spec 5.6): whether there is a train, where, which way
//! it faces and what it is made of.
//! Their cars are props, drawn by the application with models of the part
//! set.

use std::collections::BTreeMap;

use ekagen_geo::LocalProjection;
use ekagen_osm_extract::{LineKind, MapData};

use crate::drape::Surface;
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
/// A stretch of railway is divided into sections of about this length, in
/// metres, each of which may have a train standing in it.
const SECTION_M: f64 = 700.0;
/// The chance that a section has a train.
const TRAIN_CHANCE: f64 = 0.2;
/// The chance that a stretch that comes near the road has a train waiting
/// there, where the rider can see it: a route that only crosses railways
/// would otherwise hardly ever show a train.
const TRAIN_CHANCE_NEAR_ROAD: f64 = 0.85;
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
        let mut ways: Vec<Way> = Vec::new();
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
            ways.push(Way {
                index,
                id: line.id,
                first: (line.points[0].lat_e7, line.points[0].lon_e7),
                last: {
                    let last = line.points[line.points.len() - 1];
                    (last.lat_e7, last.lon_e7)
                },
            });
            rails.lines.push(RailLine {
                id: line.id,
                points,
                bridge: line.bridge,
            });
        }
        // Trains stand on stretches of lines joined end to end.
        for stretch in stretches(&ways) {
            let seed_id = ways[stretch[0].0].id;
            // The points of the stretch, each with the line it belongs to.
            let mut points: Vec<([f64; 2], u32)> = Vec::new();
            for &(way, reversed) in &stretch {
                let line = ways[way].index;
                let line_points = &rails.lines[line as usize].points;
                let ordered: Box<dyn Iterator<Item = &[f64; 2]>> = if reversed {
                    Box::new(line_points.iter().rev())
                } else {
                    Box::new(line_points.iter())
                };
                // The first point of a line is the last of the one before.
                let skip = usize::from(!points.is_empty());
                points.extend(ordered.skip(skip).map(|point| (*point, line)));
            }
            // The point of the stretch nearest the road, if it comes near.
            let nearest = points
                .iter()
                .enumerate()
                .filter_map(|(point, (position, _))| {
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
            for car in trains_on(seed_id, &points, seed, near_road) {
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

/// What a train is made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Makeup {
    /// A locomotive pulling wagons or carriages.
    Hauled,
    /// A set of railcars: one leading car with a cab, and cars that
    /// follow it.
    Set,
    /// A tram, alone.
    Tram,
}

impl Makeup {
    /// The fewest cars such a train can have.
    fn least_cars(self) -> usize {
        match self {
            Self::Hauled | Self::Set => 2,
            Self::Tram => 1,
        }
    }
}

/// A railway line of the map data, as far as joining lines goes.
struct Way {
    /// Its index among the lines of the world.
    index: u32,
    id: i64,
    /// Its ends, as the map data gives them, for telling which lines meet.
    first: (i32, i32),
    last: (i32, i32),
}

/// Joins lines that meet end to end into stretches. A stretch is a list
/// of lines in order, each with whether it is run through backwards. Lines
/// are joined only where exactly two of them meet: a switch ends a
/// stretch.
fn stretches(ways: &[Way]) -> Vec<Vec<(usize, bool)>> {
    // The line ends at each place: (line, whether it is the line's last
    // end).
    let mut ends: BTreeMap<(i32, i32), Vec<(usize, bool)>> = BTreeMap::new();
    for (way, line) in ways.iter().enumerate() {
        ends.entry(line.first).or_default().push((way, false));
        ends.entry(line.last).or_default().push((way, true));
    }
    // The other line at a place where exactly two meet.
    let other_at = |place: (i32, i32), way: usize| -> Option<(usize, bool)> {
        match ends.get(&place)?.as_slice() {
            [a, b] if a.0 == way && b.0 != way => Some(*b),
            [a, b] if b.0 == way && a.0 != way => Some(*a),
            _ => None,
        }
    };
    // Start from the lines in the order of their identifiers, so that the
    // stretches do not depend on the order of the map data.
    let mut order: Vec<usize> = (0..ways.len()).collect();
    order.sort_by_key(|&way| (ways[way].id, way));
    let mut used = vec![false; ways.len()];
    let mut found = Vec::new();
    for start in order {
        if used[start] {
            continue;
        }
        used[start] = true;
        let mut stretch = std::collections::VecDeque::from([(start, false)]);
        // Onwards from the end of the stretch.
        loop {
            let &(way, reversed) = stretch.back().expect("a stretch has a line");
            let place = if reversed {
                ways[way].first
            } else {
                ways[way].last
            };
            let Some((next, at_its_last_end)) = other_at(place, way) else {
                break;
            };
            if used[next] {
                break;
            }
            used[next] = true;
            // Entered at its last end, it is run through backwards.
            stretch.push_back((next, at_its_last_end));
        }
        // And back from its beginning.
        loop {
            let &(way, reversed) = stretch.front().expect("a stretch has a line");
            let place = if reversed {
                ways[way].last
            } else {
                ways[way].first
            };
            let Some((previous, at_its_last_end)) = other_at(place, way) else {
                break;
            };
            if used[previous] {
                break;
            }
            used[previous] = true;
            // Left at its last end, it is run through forwards.
            stretch.push_front((previous, !at_its_last_end));
        }
        found.push(stretch.into_iter().collect());
    }
    found
}

/// The cars of the trains standing on a stretch of railway.
///
/// `points` are the points of the stretch with the line each belongs to.
/// `near_road` is the index of the point nearest the road, if the stretch
/// comes near it.
fn trains_on(id: i64, points: &[([f64; 2], u32)], seed: u64, near_road: Option<usize>) -> Vec<Car> {
    // Distances along the stretch.
    let mut along = vec![0.0];
    for pair in points.windows(2) {
        let step = (pair[1].0[0] - pair[0].0[0]).hypot(pair[1].0[1] - pair[0].0[1]);
        along.push(along[along.len() - 1] + step);
    }
    let length = along[along.len() - 1];
    // Room for two cars at the least, clear of the ends.
    if length < 3.0 * CAR_PITCH_M {
        return Vec::new();
    }

    // Each train has a number within its stretch, for its random numbers.
    let random = |train: i64, salt: u64| unit(hash(seed, id, train, salt));
    // What a train is made of, and how many cars it would like to have.
    let wanted = |train: i64| {
        let makeup = random(train, SALT_MAKEUP);
        if makeup < 0.45 {
            (
                Makeup::Hauled,
                4 + (random(train, SALT_LENGTH) * 5.0) as usize,
            )
        } else if makeup < 0.9 {
            (Makeup::Set, 2 + (random(train, SALT_LENGTH) * 4.0) as usize)
        } else {
            (Makeup::Tram, 1)
        }
    };
    // As many cars as there is room for between two distances.
    let fitted = |count: usize, from: f64, to: f64| {
        let room = ((to - from) / CAR_PITCH_M).floor().max(0.0) as usize;
        count.min(room)
    };

    let mut cars = Vec::new();
    let mut add = |train: i64, makeup: Makeup, count: usize, start: f64| {
        let reversed = random(train, SALT_FACING) < 0.5;
        // One number for the whole train: the model of its locomotive, or
        // its set of railcars.
        let model = (hash(seed, id, train, SALT_MODEL) >> 33) as u32;
        for car in 0..count {
            let middle = start + (car as f64 + 0.5) * CAR_PITCH_M;
            // The piece of the stretch the middle of the car is on.
            let piece = along
                .partition_point(|&distance| distance <= middle)
                .clamp(1, points.len() - 1);
            let (a, b) = (points[piece - 1].0, points[piece].0);
            let span = (along[piece] - along[piece - 1]).max(1e-9);
            let t = (middle - along[piece - 1]) / span;
            let sign = if reversed { -1.0 } else { 1.0 };
            // The locomotive leads: it is the first car in the direction
            // the train faces.
            let leads = if reversed { car == 0 } else { car == count - 1 };
            let (kind, variant) = match (makeup, leads) {
                (Makeup::Hauled, true) => (PropKind::Locomotive, model),
                // Each wagon is a model of its own.
                (Makeup::Hauled, false) => (
                    PropKind::Wagon,
                    (hash(seed, id, train * 1000 + car as i64 + 1, SALT_MODEL) >> 32) as u32,
                ),
                // Only the leading car of a set has a cab. The others
                // alternate between the set's two following cars.
                (Makeup::Set, true) => (PropKind::RailcarHead, model * 2),
                (Makeup::Set, false) => (PropKind::Railcar, model * 2 + (car % 2) as u32),
                (Makeup::Tram, _) => (PropKind::Tram, model),
            };
            cars.push(Car {
                line: points[piece - 1].1,
                kind,
                position: [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t],
                facing: [sign * (b[0] - a[0]) / span, sign * (b[1] - a[1]) / span],
                variant,
            });
        }
    };

    let (first_start, end) = (CAR_PITCH_M / 2.0, length - CAR_PITCH_M / 2.0);
    // Train 0 waits near the road, a little way from it on one side or the
    // other, as far as the stretch allows.
    let mut waiting: Option<(f64, f64)> = None;
    if let Some(point) = near_road
        && random(0, SALT_TRAIN) < TRAIN_CHANCE_NEAR_ROAD
    {
        let (makeup, count) = wanted(0);
        let least = makeup.least_cars();
        let gap = WAITING_GAP_M.0 + random(0, SALT_WHERE) * (WAITING_GAP_M.1 - WAITING_GAP_M.0);
        let before = fitted(count, first_start, along[point] - gap);
        let after = fitted(count, along[point] + gap, end);
        let prefer_before = random(0, SALT_SIDE) < 0.5;
        // The preferred side, unless the other has room for a longer train.
        let use_before = if prefer_before {
            before >= least || after < least
        } else {
            !(after >= least || before < least)
        };
        let (count, start) = if use_before {
            (before, along[point] - gap - before as f64 * CAR_PITCH_M)
        } else {
            (after, along[point] + gap)
        };
        if count >= least {
            add(0, makeup, count, start);
            waiting = Some((start, start + count as f64 * CAR_PITCH_M));
        }
    }
    // Elsewhere, each section of the stretch may have a train. A section
    // with the waiting train, or with the place where it would wait, has
    // no other.
    let sections = ((length / SECTION_M).floor() as i64).max(1);
    let section_length = length / sections as f64;
    for section in 0..sections {
        let (from, to) = (
            (section as f64 * section_length).max(first_start),
            ((section + 1) as f64 * section_length).min(end),
        );
        let taken = near_road
            .is_some_and(|point| along[point] >= from - 100.0 && along[point] <= to + 100.0)
            || waiting.is_some_and(|(start, stop)| stop >= from - 100.0 && start <= to + 100.0);
        let train = section + 1;
        if taken || random(train, SALT_TRAIN) >= TRAIN_CHANCE {
            continue;
        }
        let (makeup, count) = wanted(train);
        let count = fitted(count, from, to);
        if count < makeup.least_cars() {
            continue;
        }
        let slack = to - from - count as f64 * CAR_PITCH_M;
        add(
            train,
            makeup,
            count,
            from + random(train, SALT_WHERE) * slack,
        );
    }
    cars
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
    fn bed_height_m(&self, surface: &mut Surface, line: &RailLine, point: [f64; 2]) -> f64 {
        // The ground as it is drawn, so that the track sits on it.
        let mut ground = |point: [f64; 2]| surface.height_m(point[0], point[1]);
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
        let mut surface = Surface::new(self);
        for &(line, piece) in pieces {
            let line = &self.rails.lines[line as usize];
            let (a, b) = (line.points[piece as usize], line.points[piece as usize + 1]);
            let length = (b[0] - a[0]).hypot(b[1] - a[1]);
            if length <= 0.0 {
                continue;
            }
            // To the right of the direction of travel.
            let side = [(b[1] - a[1]) / length, -(b[0] - a[0]) / length];
            let heights = [
                self.bed_height_m(&mut surface, line, a),
                self.bed_height_m(&mut surface, line, b),
            ];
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
        let mut surface = Surface::new(self);
        cars.iter()
            .map(|car| {
                let line = &self.rails.lines[car.line as usize];
                let place = WorldPoint {
                    east_m: car.position[0],
                    north_m: car.position[1],
                    up_m: self.bed_height_m(&mut surface, line, car.position) + RAIL_HEIGHT_M,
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
        // About a fifth of the lines.
        assert!((20..65).contains(&trains.len()), "{} trains", trains.len());
        let (mut freight, mut sets, mut trams) = (0, 0, 0);
        for train in trains.values() {
            assert!((1..=8).contains(&train.len()), "{} cars", train.len());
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
            let facing_east = train[0].2.sin() > 0.0;
            let lead = if facing_east {
                east[east.len() - 1]
            } else {
                east[0]
            };
            if train.iter().all(|car| car.0 == PropKind::Tram) {
                // A tram runs alone.
                assert_eq!(train.len(), 1);
                trams += 1;
            } else if train.iter().any(|car| car.0 == PropKind::RailcarHead) {
                sets += 1;
                // A set: exactly one leading car, at the end the train
                // faces, and every car of the same set.
                let heads: Vec<_> = train
                    .iter()
                    .filter(|car| car.0 == PropKind::RailcarHead)
                    .collect();
                assert_eq!(heads.len(), 1);
                assert!((heads[0].1[0] - lead).abs() < 0.01);
                assert!(train.len() >= 2);
                for car in train {
                    assert!(matches!(car.0, PropKind::RailcarHead | PropKind::Railcar));
                    assert_eq!(car.3 / 2, heads[0].3 / 2);
                }
                assert_eq!(heads[0].3 % 2, 0);
            } else {
                freight += 1;
                // One locomotive, at the end the train faces.
                assert_eq!(locomotives.len(), 1);
                assert!((locomotives[0].1[0] - lead).abs() < 0.01);
                assert!(train.iter().filter(|car| car.0 == PropKind::Wagon).count() >= 1);
            }
        }
        // All three kinds of train turn up.
        assert!(
            freight > 2 && sets > 2 && trams > 0,
            "{freight} hauled, {sets} sets, {trams} trams"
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
            (150..190).contains(&trains.len()),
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
    fn short_lines_that_meet_end_to_end_carry_a_train_together() {
        // A hundred railways across the road, each cut into pieces of
        // 25 m, as the map data cuts them at crossings and bridges. No
        // piece has room for a train by itself. Every other railway is
        // given with its pieces in reverse order and direction.
        let lines = |projection: &LocalProjection| {
            let mut lines = Vec::new();
            for railway in 0..100i64 {
                let north = -900.0 + 18.0 * railway as f64;
                let mut pieces: Vec<Line> = (0..12i64)
                    .map(|piece| {
                        let west = -150.0 + 25.0 * piece as f64;
                        let ends = [[west, north], [west + 25.0, north]];
                        line(projection, railway * 100 + piece + 1, &ends)
                    })
                    .collect();
                if railway % 2 == 1 {
                    pieces.reverse();
                    for piece in &mut pieces {
                        piece.points.reverse();
                    }
                }
                lines.extend(pieces);
            }
            lines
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
        assert!((70..98).contains(&trains.len()), "{} trains", trains.len());
        for train in trains.values_mut() {
            // Evenly coupled across the joints. (A tram is one car.)
            train.sort_by(f64::total_cmp);
            for pair in train.windows(2) {
                assert!((pair[1] - pair[0] - CAR_PITCH_M).abs() < 0.01, "{pair:?}");
            }
        }
        assert!(trains.values().any(|train| train.len() >= 4));
        // The same railways in another order give the same trains.
        let shuffled = |projection: &LocalProjection| {
            let mut all = lines(projection);
            all.reverse();
            all
        };
        let (_, other) = everything(&world_with(shuffled, 1));
        let key = |car: &(PropKind, [f64; 3], f32, u32)| {
            (
                (car.1[1] * 10.0).round() as i64,
                (car.1[0] * 10.0).round() as i64,
            )
        };
        let mut a: Vec<_> = cars.iter().map(key).collect();
        let mut b: Vec<_> = other.iter().map(key).collect();
        a.sort_unstable();
        b.sort_unstable();
        assert_eq!(a, b);
    }

    #[test]
    fn a_switch_ends_a_stretch() {
        let way = |index: u32, id: i64, first: (i32, i32), last: (i32, i32)| Way {
            index,
            id,
            first,
            last,
        };
        // 0 and 1 meet at (1, 0); 1, 2 and 3 meet at (2, 0): a switch.
        let ways = [
            way(0, 10, (0, 0), (1, 0)),
            way(1, 11, (2, 0), (1, 0)),
            way(2, 12, (2, 0), (3, 0)),
            way(3, 13, (2, 0), (3, 1)),
        ];
        let found = stretches(&ways);
        assert_eq!(
            found,
            vec![
                vec![(0, false), (1, true)],
                vec![(2, false)],
                vec![(3, false)]
            ]
        );
        // A ring does not go round for ever.
        let ring = [
            way(0, 1, (0, 0), (1, 0)),
            way(1, 2, (1, 0), (1, 1)),
            way(2, 3, (1, 1), (0, 0)),
        ];
        assert_eq!(
            stretches(&ring),
            vec![vec![(0, false), (1, false), (2, false)]]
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
