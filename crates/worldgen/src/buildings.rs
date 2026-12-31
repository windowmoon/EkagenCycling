//! Buildings.
//!
//! Every building outline in the map data becomes a building in the world,
//! in one of two ways (spec 5.5):
//!
//! - an outline that is close to a rectangle, and of a size that one of the
//!   building parts can be stretched to, is filled with that part;
//! - any other outline is extruded: walls straight up from the outline,
//!   with a flat roof.
//!
//! Which part a building gets, and the colours and the default height of an
//! extruded one, are decided by fixed random numbers from the world's seed
//! and the building's OpenStreetMap identifier (spec 5.6).
//!
//! Buildings are handed out by terrain chunk: a building belongs to the
//! chunk its centre is in.

use std::collections::BTreeMap;

use ekagen_geo::LocalProjection;
use ekagen_osm_extract::{AreaKind, BuildingClass, MapData};

use crate::hash::{hash, unit};
use crate::landcover::Cover;
use crate::mesh::MeshData;
use crate::terrain::ChunkId;
use crate::world::{World, WorldPoint};

/// Salts for the different uses of random numbers in this module.
const SALT_PART: u64 = 30;
const SALT_FACING: u64 = 31;
const SALT_HEIGHT: u64 = 32;
const SALT_WALL: u64 = 33;
const SALT_CLASS: u64 = 34;

/// A building part that outlines can be filled with: what the part set
/// says about it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuildingPart {
    pub class: BuildingClass,
    /// The size of the base across the front, in metres.
    pub width_m: f64,
    /// The size of the base from front to back, in metres.
    pub depth_m: f64,
    pub height_m: f64,
    /// The colours of the part's walls and roof, in linear RGB, for the
    /// plain block that stands in for it far away.
    pub wall: [f32; 3],
    pub roof: [f32; 3],
}

/// How the buildings of a chunk are drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuildingDetail {
    /// Parts as placements, the rest extruded.
    Parts,
    /// Everything as plain blocks in one mesh: for buildings far away.
    Blocks,
}

/// The numbers that decide how buildings are made.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildingSettings {
    /// The parts to choose from. Without any, every building is extruded.
    pub parts: Vec<BuildingPart>,
    /// The least share of its bounding rectangle an outline must fill to
    /// count as a rectangle.
    pub rectangularity: f64,
    /// The least and the greatest factor a part may be scaled by to fit an
    /// outline.
    pub min_scale: f64,
    pub max_scale: f64,
    /// How much more a part may be scaled along one side than along the
    /// other.
    pub max_stretch: f64,
    /// The most parts a large rectangular outline may be filled with, side
    /// by side. 1 turns this off.
    pub max_tiles: usize,
    /// The greatest factor a part may be scaled by when several fill an
    /// outline.
    pub tile_max_scale: f64,
    /// How many times the fewest parts that will do a layout of several
    /// parts may use. Above 1, large buildings are not all filled the same
    /// way.
    pub tile_slack: f64,
    /// The height of one floor, in metres, for buildings whose floors are
    /// counted in the map data.
    pub level_height_m: f64,
    /// Buildings whose outline comes closer than this to the edge of the
    /// road are left out, in metres.
    pub road_margin_m: f64,
    /// Outlines smaller than this are left out, in square metres: sheds
    /// and mapping slips.
    pub min_area_m2: f64,
    /// A building of unknown kind with a base larger than this is not
    /// taken for a house, in square metres.
    pub house_max_area_m2: f64,
}

impl Default for BuildingSettings {
    fn default() -> Self {
        Self {
            parts: Vec::new(),
            rectangularity: 0.7,
            min_scale: 0.5,
            max_scale: 2.0,
            max_stretch: 1.6,
            max_tiles: 40,
            tile_max_scale: 1.5,
            tile_slack: 1.5,
            level_height_m: 3.0,
            road_margin_m: 1.0,
            min_area_m2: 12.0,
            house_max_area_m2: 250.0,
        }
    }
}

/// Where to draw one building part.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BuildingPlacement {
    /// The index of the part in [`BuildingSettings::parts`].
    pub part: usize,
    /// The middle of the base, on the ground, relative to the origin of
    /// the chunk, in render axes (x east, y up, z south).
    pub offset: [f32; 3],
    /// The turn about the vertical axis, in radians, that points a model
    /// whose front faces +z the way this building faces.
    pub yaw: f32,
    /// What to scale the part by across its front, from front to back, and
    /// upwards.
    pub scale_width: f32,
    pub scale_depth: f32,
    pub scale_height: f32,
}

/// The buildings of one terrain chunk.
#[derive(Debug, Clone, PartialEq)]
pub struct BuildingChunk {
    pub origin: WorldPoint,
    /// Buildings drawn as parts.
    pub placements: Vec<BuildingPlacement>,
    /// All the extruded buildings as one mesh, if there are any.
    pub extruded: Option<MeshData>,
}

/// A rectangle around an outline, as tight as one aligned with one of the
/// outline's edges can be.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rectangle {
    center: [f64; 2],
    /// The direction of the long side, a unit vector (east, north).
    axis: [f64; 2],
    long_m: f64,
    short_m: f64,
}

/// One building outline, in the world plane.
#[derive(Debug, Clone, PartialEq)]
struct Footprint {
    id: i64,
    class: BuildingClass,
    levels: Option<f64>,
    height_m: Option<f64>,
    /// The corners, counter-clockwise seen from above, without repeating
    /// the first.
    ring: Vec<[f64; 2]>,
    area_m2: f64,
    bounds: Rectangle,
}

/// All the building outlines of a world.
#[derive(Debug, Default)]
pub(crate) struct Buildings {
    footprints: Vec<Footprint>,
    /// Footprints by the chunk their centre is in, in map data order.
    by_chunk: BTreeMap<ChunkId, Vec<u32>>,
}

impl Buildings {
    pub fn new(
        map: &MapData,
        projection: &LocalProjection,
        chunk_size_m: f64,
        settings: &BuildingSettings,
    ) -> Self {
        let mut buildings = Self::default();
        for area in &map.areas {
            if area.kind != AreaKind::Building {
                continue;
            }
            let details = area.building;
            // Each outer ring is a building of its own. Courtyards (inner
            // rings) are roofed over.
            for outer in &area.outer {
                let mut ring: Vec<[f64; 2]> = outer
                    .iter()
                    .filter_map(|coord| coord.to_latlon())
                    .map(|position| {
                        let local = projection.to_local(position);
                        [local.east_m, local.north_m]
                    })
                    .collect();
                if ring.len() > 1 && ring.first() == ring.last() {
                    ring.pop();
                }
                ring.dedup();
                if ring.len() < 3 {
                    continue;
                }
                let signed = signed_area(&ring);
                if signed < 0.0 {
                    ring.reverse();
                }
                let area_m2 = signed.abs();
                if area_m2 < settings.min_area_m2 {
                    continue;
                }
                let Some(bounds) = bounding_rectangle(&ring) else {
                    continue;
                };
                let chunk = ChunkId {
                    x: (bounds.center[0] / chunk_size_m).floor() as i32,
                    y: (bounds.center[1] / chunk_size_m).floor() as i32,
                };
                let index = buildings.footprints.len() as u32;
                buildings.footprints.push(Footprint {
                    id: area.id,
                    class: details.map_or(BuildingClass::Unknown, |details| details.class),
                    levels: details
                        .and_then(|details| details.levels)
                        .map(f64::from)
                        .filter(|levels| levels.is_finite() && *levels > 0.0),
                    height_m: details
                        .and_then(|details| details.height_m)
                        .map(f64::from)
                        .filter(|height| height.is_finite() && *height > 0.0),
                    ring,
                    area_m2,
                    bounds,
                });
                buildings.by_chunk.entry(chunk).or_default().push(index);
            }
        }
        buildings
    }

    pub fn is_empty(&self) -> bool {
        self.footprints.is_empty()
    }
}

/// Why an outline cannot be filled with a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Misfit {
    NotRectangular,
    /// The part set has no part of the building's kind.
    NoPartOfKind,
    /// No part can be stretched to the outline within the limits.
    WrongSize,
}

/// How the buildings of a world are made, in numbers of outlines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BuildingStats {
    pub outlines: usize,
    /// Left out because they reach the road.
    pub on_the_road: usize,
    /// Filled with one part.
    pub parts: usize,
    /// Filled with several parts side by side.
    pub tiled: usize,
    /// Extruded because the outline is not close to a rectangle.
    pub not_rectangular: usize,
    /// Extruded because there is no part of the building's kind.
    pub no_part_of_kind: usize,
    /// Extruded because no part can be stretched to the outline.
    pub wrong_size: usize,
    /// Outlines (not on the road) whose kind the map data does not say.
    pub kind_unknown: usize,
}

/// How a rectangular outline is filled with parts: a grid of the same
/// part.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    part: usize,
    /// The number of parts along the long side of the outline and across
    /// it.
    along: usize,
    across: usize,
    scale_width: f64,
    scale_depth: f64,
    /// Whether the part's width runs along the long side of the outline.
    width_along: bool,
}

/// One part of a building, in the world plane.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Cell {
    part: usize,
    center: [f64; 2],
    /// The way the front faces, a unit vector (east, north).
    front: [f64; 2],
    scale_width: f64,
    scale_depth: f64,
    scale_height: f64,
}

impl World {
    /// Whether the map data has any buildings.
    pub fn has_buildings(&self) -> bool {
        !self.buildings.is_empty()
    }

    /// The number of building outlines in the map data.
    pub fn building_count(&self) -> usize {
        self.buildings.footprints.len()
    }

    /// The buildings of a terrain chunk, or `None` if it has none.
    pub fn building_chunk(&self, id: ChunkId, detail: BuildingDetail) -> Option<BuildingChunk> {
        let indices = self.buildings.by_chunk.get(&id)?;
        let settings = &self.settings.buildings;
        let seed = self.settings.seed;
        let size = self.terrain_chunk_size_m();
        let (west, south) = (f64::from(id.x) * size, f64::from(id.y) * size);
        let origin = WorldPoint {
            east_m: west,
            north_m: south,
            up_m: self.ground_height_m(west + size / 2.0, south + size / 2.0),
        };

        let mut placements = Vec::new();
        let mut extruded = MeshData::default();
        for &index in indices {
            let footprint = &self.buildings.footprints[index as usize];
            if self.too_close_to_the_road(footprint) {
                continue;
            }
            // The building stands on the lowest ground under its outline
            // and makes up for the slope with height.
            let heights = footprint
                .ring
                .iter()
                .map(|corner| self.ground_height_m(corner[0], corner[1]));
            let (floor_m, top_ground_m) = heights.fold((f64::MAX, f64::MIN), |(low, high), h| {
                (low.min(h), high.max(h))
            });
            let class = self.class_of(footprint);
            let tagged_height_m = footprint.height_m.or(footprint
                .levels
                .map(|levels| levels * settings.level_height_m));
            match self.layout(footprint, class) {
                Ok(layout) => {
                    for cell in self.cells(footprint, &layout, tagged_height_m) {
                        let part = settings.parts[cell.part];
                        match detail {
                            BuildingDetail::Parts => {
                                let base = WorldPoint {
                                    east_m: cell.center[0],
                                    north_m: cell.center[1],
                                    up_m: floor_m,
                                };
                                placements.push(BuildingPlacement {
                                    part: cell.part,
                                    offset: base.relative_to(origin),
                                    // Render axes: x east, z south.
                                    yaw: cell.front[0].atan2(-cell.front[1]) as f32,
                                    scale_width: cell.scale_width as f32,
                                    scale_depth: cell.scale_depth as f32,
                                    scale_height: cell.scale_height as f32,
                                });
                            }
                            BuildingDetail::Blocks => {
                                // A block the size of the part.
                                let (front, side) = (cell.front, [cell.front[1], -cell.front[0]]);
                                let half_width = part.width_m * cell.scale_width / 2.0;
                                let half_depth = part.depth_m * cell.scale_depth / 2.0;
                                let corner = |across: f64, forward: f64| {
                                    [
                                        cell.center[0] + side[0] * across + front[0] * forward,
                                        cell.center[1] + side[1] * across + front[1] * forward,
                                    ]
                                };
                                let ring = [
                                    corner(-half_width, -half_depth),
                                    corner(half_width, -half_depth),
                                    corner(half_width, half_depth),
                                    corner(-half_width, half_depth),
                                ];
                                extrude(
                                    &mut extruded,
                                    &ring,
                                    part.wall.map(f64::from),
                                    part.roof.map(f64::from),
                                    floor_m,
                                    floor_m + part.height_m * cell.scale_height,
                                    origin,
                                    None,
                                );
                            }
                        }
                    }
                }
                Err(_) => {
                    let height_m = tagged_height_m.unwrap_or_else(|| {
                        let vary = 0.85 + 0.3 * unit(hash(seed, footprint.id, 0, SALT_HEIGHT));
                        default_height_m(class) * vary
                    });
                    let choice = hash(seed, footprint.id, 0, SALT_WALL);
                    let wall = if class == BuildingClass::Industrial {
                        INDUSTRIAL_WALLS[(choice % INDUSTRIAL_WALLS.len() as u64) as usize]
                    } else {
                        WALLS[(choice % WALLS.len() as u64) as usize]
                    };
                    // Windows only close up, and not on halls and sheds.
                    let windows = (detail == BuildingDetail::Parts
                        && class != BuildingClass::Industrial)
                        .then_some(settings.level_height_m);
                    extrude(
                        &mut extruded,
                        &footprint.ring,
                        wall,
                        ROOF,
                        floor_m,
                        top_ground_m + height_m,
                        origin,
                        windows,
                    );
                }
            }
        }
        if placements.is_empty() && extruded.indices.is_empty() {
            return None;
        }
        Some(BuildingChunk {
            origin,
            placements,
            extruded: (!extruded.indices.is_empty()).then_some(extruded),
        })
    }

    /// The road's surface comes first (spec 5.5): a building whose outline
    /// reaches it is left out.
    fn too_close_to_the_road(&self, footprint: &Footprint) -> bool {
        let limit = self.settings.road_width_m / 2.0 + self.settings.buildings.road_margin_m;
        let near = |point: [f64; 2]| self.road.nearest_within(point, limit).is_some();
        // Corners, and points along long walls, which could otherwise
        // straddle the road.
        footprint.ring.iter().enumerate().any(|(index, &a)| {
            let b = footprint.ring[(index + 1) % footprint.ring.len()];
            let length = (b[0] - a[0]).hypot(b[1] - a[1]);
            let steps = (length / limit).ceil().max(1.0) as usize;
            (0..steps).any(|step| {
                let t = step as f64 / steps as f64;
                near([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t])
            })
        }) || near(footprint.bounds.center)
    }

    /// The kind of a building. Where the map data does not say, it is
    /// guessed from the size of the base and the land the building is on.
    fn class_of(&self, footprint: &Footprint) -> BuildingClass {
        if footprint.class != BuildingClass::Unknown {
            return footprint.class;
        }
        let settings = &self.settings.buildings;
        let [east, north] = footprint.bounds.center;
        let chance = unit(hash(self.settings.seed, footprint.id, 0, SALT_CLASS));
        let small = footprint.area_m2 <= settings.house_max_area_m2;
        match self.landcover.at(east, north).cover {
            Cover::Industrial => BuildingClass::Industrial,
            Cover::Commercial if small => BuildingClass::Shop,
            Cover::Commercial if chance < 0.5 => BuildingClass::Office,
            Cover::Commercial => BuildingClass::Shop,
            _ if small => BuildingClass::House,
            Cover::Residential => BuildingClass::Apartments,
            _ if chance < 0.5 => BuildingClass::Apartments,
            _ => BuildingClass::Industrial,
        }
    }

    /// How an outline is filled with parts, or why it cannot be.
    ///
    /// One part is tried first. A rectangle too large for any part is
    /// filled with several of the same part side by side, as few as will
    /// do.
    fn layout(&self, footprint: &Footprint, class: BuildingClass) -> Result<Layout, Misfit> {
        let settings = &self.settings.buildings;
        let bounds = footprint.bounds;
        if footprint.area_m2 < settings.rectangularity * bounds.long_m * bounds.short_m {
            return Err(Misfit::NotRectangular);
        }
        // A building whose kind the map data does not say may be filled
        // with a part of another kind, if none of the guessed kind fits.
        let mut classes = vec![class];
        if footprint.class == BuildingClass::Unknown {
            for other in [
                BuildingClass::House,
                BuildingClass::Shop,
                BuildingClass::Apartments,
                BuildingClass::Industrial,
                BuildingClass::Office,
            ] {
                if other != class {
                    classes.push(other);
                }
            }
        }
        if !settings
            .parts
            .iter()
            .any(|part| classes.contains(&part.class))
        {
            return Err(Misfit::NoPartOfKind);
        }

        let pick = hash(self.settings.seed, footprint.id, 0, SALT_PART);
        // The parts of the given kinds that can be stretched to a cell of
        // a grid, as layouts.
        let fit = |along: usize, across: usize, classes: &[BuildingClass]| -> Vec<Layout> {
            let max_scale = if along * across == 1 {
                settings.max_scale
            } else {
                settings.tile_max_scale
            };
            let size_along = bounds.long_m / along as f64;
            let size_across = bounds.short_m / across as f64;
            let (long_m, short_m) = (size_along.max(size_across), size_along.min(size_across));
            settings
                .parts
                .iter()
                .enumerate()
                .filter(|(_, part)| classes.contains(&part.class))
                .filter_map(|(part, described)| {
                    let wide = described.width_m >= described.depth_m;
                    let (scale_width, scale_depth) = if wide {
                        (long_m / described.width_m, short_m / described.depth_m)
                    } else {
                        (short_m / described.width_m, long_m / described.depth_m)
                    };
                    // A little slack, so that an outline exactly at a limit
                    // is not turned away by rounding.
                    let in_range = |scale: f64| {
                        scale >= settings.min_scale - 1e-6 && scale <= max_scale + 1e-6
                    };
                    let stretch = (scale_width / scale_depth).max(scale_depth / scale_width);
                    (in_range(scale_width)
                        && in_range(scale_depth)
                        && stretch <= settings.max_stretch + 1e-6)
                        .then_some(Layout {
                            part,
                            along,
                            across,
                            scale_width,
                            scale_depth,
                            // The part's width runs along the longer side
                            // of its cell.
                            width_along: wide == (size_along >= size_across),
                        })
                })
                .collect()
        };

        // One part, of the building's kind if any fits.
        for &class in &classes {
            let fitting = fit(1, 1, &[class]);
            if !fitting.is_empty() {
                return Ok(fitting[(pick % fitting.len() as u64) as usize]);
            }
        }

        // Several parts: grids with the fewest parts first.
        let mut grids = Vec::new();
        for along in 1..=settings.max_tiles {
            for across in 1..=settings.max_tiles / along {
                if along * across > 1 {
                    grids.push((along * across, along, across));
                }
            }
        }
        grids.sort_unstable();
        // Every layout that uses no more than a set multiple of the fewest
        // parts that will do is a candidate, whatever the kind of its part
        // (among the kinds allowed): otherwise all large buildings of a
        // town would be rows of the same few parts.
        let mut candidates: Vec<Layout> = Vec::new();
        let mut fewest = None;
        for (count, along, across) in grids {
            if fewest
                .is_some_and(|fewest: usize| count as f64 > fewest as f64 * settings.tile_slack)
            {
                break;
            }
            let fitting = fit(along, across, &classes);
            if !fitting.is_empty() {
                fewest.get_or_insert(count);
                candidates.extend(fitting);
            }
        }
        // With at most two parts from front to back, every part has its
        // front on the outside of the building. Such layouts come first.
        let outward = |layout: &Layout| {
            let deep = if layout.width_along {
                layout.across
            } else {
                layout.along
            };
            deep <= 2
        };
        if candidates.iter().any(outward) {
            candidates.retain(outward);
        }
        if !candidates.is_empty() {
            return Ok(candidates[(pick % candidates.len() as u64) as usize]);
        }
        Err(Misfit::WrongSize)
    }

    /// The parts of a building laid out as `layout` says.
    fn cells(
        &self,
        footprint: &Footprint,
        layout: &Layout,
        tagged_height_m: Option<f64>,
    ) -> Vec<Cell> {
        let settings = &self.settings.buildings;
        let bounds = footprint.bounds;
        let part = settings.parts[layout.part];
        let across_axis = [-bounds.axis[1], bounds.axis[0]];
        // The front is along the part's depth.
        let (front, half_depth) = if layout.width_along {
            (across_axis, bounds.short_m / 2.0)
        } else {
            (bounds.axis, bounds.long_m / 2.0)
        };
        // The building as a whole faces the road if it is near, otherwise
        // either way.
        let road_distance = |sign: f64| {
            let point = [
                bounds.center[0] + sign * front[0] * half_depth,
                bounds.center[1] + sign * front[1] * half_depth,
            ];
            self.road
                .nearest_within(point, 150.0)
                .map(|nearest| nearest.distance_m)
        };
        let flip = match (road_distance(1.0), road_distance(-1.0)) {
            (Some(ahead), Some(behind)) if ahead != behind => behind < ahead,
            _ => hash(self.settings.seed, footprint.id, 0, SALT_FACING) & 1 == 1,
        };
        let facing = if flip { -1.0 } else { 1.0 };

        let scale_height = match tagged_height_m {
            Some(height_m) => height_m / part.height_m,
            None => (layout.scale_width * layout.scale_depth).sqrt(),
        };
        let mut cells = Vec::with_capacity(layout.along * layout.across);
        for row in 0..layout.across {
            for column in 0..layout.along {
                let along_m = ((column as f64 + 0.5) / layout.along as f64 - 0.5) * bounds.long_m;
                let across_m = ((row as f64 + 0.5) / layout.across as f64 - 0.5) * bounds.short_m;
                // Parts off the middle line face outwards.
                let forward_m = if layout.width_along {
                    across_m
                } else {
                    along_m
                };
                let sign = if forward_m.abs() > 1e-6 {
                    forward_m.signum()
                } else {
                    facing
                };
                cells.push(Cell {
                    part: layout.part,
                    center: [
                        bounds.center[0] + bounds.axis[0] * along_m + across_axis[0] * across_m,
                        bounds.center[1] + bounds.axis[1] * along_m + across_axis[1] * across_m,
                    ],
                    front: [front[0] * sign, front[1] * sign],
                    scale_width: layout.scale_width,
                    scale_depth: layout.scale_depth,
                    scale_height,
                });
            }
        }
        cells
    }

    /// How the buildings of the whole world are made, for the log: it
    /// shows whether the parts and the limits suit the map data.
    pub fn building_stats(&self) -> BuildingStats {
        let mut stats = BuildingStats::default();
        for footprint in &self.buildings.footprints {
            stats.outlines += 1;
            if self.too_close_to_the_road(footprint) {
                stats.on_the_road += 1;
                continue;
            }
            match self.layout(footprint, self.class_of(footprint)) {
                Ok(layout) if layout.along * layout.across == 1 => stats.parts += 1,
                Ok(_) => stats.tiled += 1,
                Err(Misfit::NotRectangular) => stats.not_rectangular += 1,
                Err(Misfit::NoPartOfKind) => stats.no_part_of_kind += 1,
                Err(Misfit::WrongSize) => stats.wrong_size += 1,
            }
            if footprint.class == BuildingClass::Unknown {
                stats.kind_unknown += 1;
            }
        }
        stats
    }
}

/// The height of an extruded building when the map data gives none, in
/// metres.
fn default_height_m(class: BuildingClass) -> f64 {
    match class {
        BuildingClass::House | BuildingClass::Unknown => 6.0,
        BuildingClass::Shop => 5.0,
        BuildingClass::Apartments => 12.0,
        BuildingClass::Office => 16.0,
        BuildingClass::Industrial => 8.0,
    }
}

/// Wall colours to choose from, in linear RGB.
const WALLS: [[f64; 3]; 5] = [
    [0.78, 0.76, 0.70],
    [0.70, 0.62, 0.50],
    [0.62, 0.66, 0.70],
    [0.80, 0.68, 0.56],
    [0.58, 0.58, 0.56],
];
const INDUSTRIAL_WALLS: [[f64; 3]; 3] =
    [[0.55, 0.60, 0.64], [0.62, 0.60, 0.55], [0.48, 0.52, 0.50]];
const ROOF: [f64; 3] = [0.20, 0.21, 0.23];

/// The colour of window bands, in linear RGB.
const GLASS: [f64; 3] = [0.07, 0.10, 0.15];

/// Adds an extruded outline to `mesh`: walls from a metre below the floor
/// to `top_m`, and a flat roof. `ring` runs counter-clockwise. With
/// `windows`, each floor of that height gets a dark band along every wall.
fn extrude(
    mesh: &mut MeshData,
    ring: &[[f64; 2]],
    wall: [f64; 3],
    roof: [f64; 3],
    floor_m: f64,
    top_m: f64,
    origin: WorldPoint,
    windows: Option<f64>,
) {
    let color = |rgb: [f64; 3]| [rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, 1.0];
    let at = |corner: [f64; 2], up_m: f64| {
        WorldPoint {
            east_m: corner[0],
            north_m: corner[1],
            up_m,
        }
        .relative_to(origin)
    };

    // Walls. The ring runs counter-clockwise, so the outside of the edge
    // from `a` to `b` is to its right.
    for (index, &a) in ring.iter().enumerate() {
        let b = ring[(index + 1) % ring.len()];
        let (east, north) = (b[0] - a[0], b[1] - a[1]);
        let length = east.hypot(north);
        if length <= 0.0 {
            continue;
        }
        let (out_east, out_north) = (north / length, -east / length);
        // Outward, in render axes (x east, z south).
        let normal = [out_east as f32, 0.0, -out_north as f32];
        let bottom_m = floor_m - 1.0;
        // Counter-clockwise seen from outside.
        let corners = [at(a, bottom_m), at(b, bottom_m), at(b, top_m), at(a, top_m)];
        let first = corners.map(|corner| mesh.push_vertex(corner, normal, color(wall)))[0];
        mesh.push_quad(first, first + 1, first + 2, first + 3);

        // Windows: a row per floor, just proud of the wall, clear of the
        // corners.
        let Some(level_m) = windows else {
            continue;
        };
        const MARGIN_M: f64 = 0.8;
        if length < 2.0 * MARGIN_M + 1.0 {
            continue;
        }
        // As many windows as fit, evenly spread.
        const WINDOW_M: f64 = 1.4;
        const GAP_M: f64 = 1.0;
        let usable = length - 2.0 * MARGIN_M;
        let count = ((usable + GAP_M) / (WINDOW_M + GAP_M)).floor().max(1.0);
        let pitch = usable / count;
        let width = WINDOW_M.min(pitch);
        let (unit_east, unit_north) = (east / length, north / length);
        let mut sill_m = floor_m + 0.9;
        while sill_m + 1.3 <= top_m - 0.4 {
            for window in 0..count as usize {
                let start = MARGIN_M + pitch * window as f64 + (pitch - width) / 2.0;
                let point = |along_m: f64| {
                    [
                        a[0] + unit_east * along_m + out_east * 0.04,
                        a[1] + unit_north * along_m + out_north * 0.04,
                    ]
                };
                let (left, right) = (point(start), point(start + width));
                let corners = [
                    at(left, sill_m),
                    at(right, sill_m),
                    at(right, sill_m + 1.3),
                    at(left, sill_m + 1.3),
                ];
                let first = corners.map(|corner| mesh.push_vertex(corner, normal, color(GLASS)))[0];
                mesh.push_quad(first, first + 1, first + 2, first + 3);
            }
            sill_m += level_m.max(2.0);
        }
    }

    // Roof.
    let first = mesh.positions.len() as u32;
    for &corner in ring {
        mesh.push_vertex(at(corner, top_m), [0.0, 1.0, 0.0], color(roof));
    }
    for [a, b, c] in triangulate(ring) {
        mesh.indices
            .extend_from_slice(&[first + a, first + b, first + c]);
    }
}

/// Twice the cross product of `b - a` and `c - a`: positive if `a b c`
/// turns left.
fn cross(a: [f64; 2], b: [f64; 2], c: [f64; 2]) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

/// The area of a ring: positive if it runs counter-clockwise.
fn signed_area(ring: &[[f64; 2]]) -> f64 {
    let mut twice = 0.0;
    for (index, a) in ring.iter().enumerate() {
        let b = ring[(index + 1) % ring.len()];
        twice += a[0] * b[1] - b[0] * a[1];
    }
    twice / 2.0
}

/// The smallest rectangle around a ring among those aligned with one of
/// its edges. For a rectangular outline this is the outline itself.
fn bounding_rectangle(ring: &[[f64; 2]]) -> Option<Rectangle> {
    let mut best: Option<(f64, Rectangle)> = None;
    for (index, a) in ring.iter().enumerate() {
        let b = ring[(index + 1) % ring.len()];
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        if length < 0.01 {
            continue;
        }
        let u = [(b[0] - a[0]) / length, (b[1] - a[1]) / length];
        let v = [-u[1], u[0]];
        let (mut low_u, mut high_u, mut low_v, mut high_v) =
            (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for point in ring {
            let along = point[0] * u[0] + point[1] * u[1];
            let across = point[0] * v[0] + point[1] * v[1];
            low_u = low_u.min(along);
            high_u = high_u.max(along);
            low_v = low_v.min(across);
            high_v = high_v.max(across);
        }
        let (size_u, size_v) = (high_u - low_u, high_v - low_v);
        let area = size_u * size_v;
        // Strictly smaller only, so that the first of equal candidates
        // wins whatever the platform.
        if best.as_ref().is_none_or(|(least, _)| area < *least - 1e-9) {
            let (middle_u, middle_v) = ((low_u + high_u) / 2.0, (low_v + high_v) / 2.0);
            let center = [
                middle_u * u[0] + middle_v * v[0],
                middle_u * u[1] + middle_v * v[1],
            ];
            let rectangle = if size_u >= size_v {
                Rectangle {
                    center,
                    axis: u,
                    long_m: size_u,
                    short_m: size_v,
                }
            } else {
                Rectangle {
                    center,
                    axis: v,
                    long_m: size_v,
                    short_m: size_u,
                }
            };
            best = Some((area, rectangle));
        }
    }
    best.map(|(_, rectangle)| rectangle)
        .filter(|rectangle| rectangle.short_m > 0.0)
}

/// Cuts a counter-clockwise ring into triangles (ear clipping). Returns
/// indices into the ring, each triangle counter-clockwise.
fn triangulate(ring: &[[f64; 2]]) -> Vec<[u32; 3]> {
    let mut remaining: Vec<u32> = (0..ring.len() as u32).collect();
    let mut triangles = Vec::with_capacity(ring.len().saturating_sub(2));
    let point = |index: u32| ring[index as usize];
    while remaining.len() > 3 {
        let count = remaining.len();
        let ear = (0..count).find(|&position| {
            let previous = remaining[(position + count - 1) % count];
            let current = remaining[position];
            let next = remaining[(position + 1) % count];
            let (a, b, c) = (point(previous), point(current), point(next));
            if cross(a, b, c) <= 0.0 {
                return false; // A reflex or flat corner.
            }
            // No other corner may lie inside the ear.
            !remaining.iter().any(|&other| {
                if other == previous || other == current || other == next {
                    return false;
                }
                let p = point(other);
                cross(a, b, p) >= 0.0 && cross(b, c, p) >= 0.0 && cross(c, a, p) >= 0.0
            })
        });
        // An outline that crosses itself may have no ear left. Cut off any
        // corner so that the loop ends; the roof is then slightly wrong
        // rather than missing.
        let position = ear.unwrap_or(0);
        let previous = remaining[(position + count - 1) % count];
        let next = remaining[(position + 1) % count];
        triangles.push([previous, remaining[position], next]);
        remaining.remove(position);
    }
    if let [a, b, c] = remaining[..] {
        triangles.push([a, b, c]);
    }
    triangles
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landcover::test_support::{map_of, rectangle};
    use crate::world::WorldSettings;
    use crate::world::test_support::*;
    use ekagen_geo::LocalPoint;
    use ekagen_osm_extract::{Area, Building, Coord};

    fn building(
        projection: &LocalProjection,
        id: i64,
        class: BuildingClass,
        corners: &[[f64; 2]],
    ) -> Area {
        let mut ring: Vec<Coord> = corners
            .iter()
            .map(|corner| {
                let position = projection
                    .to_latlon(LocalPoint {
                        east_m: corner[0],
                        north_m: corner[1],
                    })
                    .expect("near the origin");
                Coord::from_degrees(position.lat_deg(), position.lon_deg())
            })
            .collect();
        ring.push(ring[0]);
        Area {
            kind: AreaKind::Building,
            id,
            outer: vec![ring],
            inner: Vec::new(),
            building: Some(Building {
                class,
                levels: None,
                height_m: None,
            }),
        }
    }

    /// A box with its south-west corner at `at`.
    fn box_at(at: [f64; 2], east_m: f64, north_m: f64) -> Vec<[f64; 2]> {
        vec![
            at,
            [at[0] + east_m, at[1]],
            [at[0] + east_m, at[1] + north_m],
            [at[0], at[1] + north_m],
        ]
    }

    const HOUSE: BuildingPart = BuildingPart {
        class: BuildingClass::House,
        width_m: 10.0,
        depth_m: 7.0,
        height_m: 6.0,
        wall: [0.9, 0.9, 0.9],
        roof: [0.1, 0.5, 0.3],
    };

    fn settings_with(parts: Vec<BuildingPart>) -> WorldSettings {
        WorldSettings {
            buildings: BuildingSettings {
                parts,
                ..BuildingSettings::default()
            },
            ..WorldSettings::default()
        }
    }

    /// A world with a straight road north along east = 0 and the given
    /// buildings.
    fn world_with(areas: impl Fn(&LocalProjection) -> Vec<Area>, settings: WorldSettings) -> World {
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let map = map_of(areas(&projection));
        World::new(&route, flat_terrain(100.0), Some(&map), settings)
    }

    fn chunk_of(world: &World, east_m: f64, north_m: f64) -> BuildingChunk {
        world
            .building_chunk(
                world.terrain_chunk_at(east_m, north_m),
                BuildingDetail::Parts,
            )
            .expect("the chunk has buildings")
    }

    #[test]
    fn a_rectangle_of_the_right_size_gets_a_part() {
        // 11 m along the road, 8 m deep, 30 m east of it.
        let world = world_with(
            |projection| {
                vec![building(
                    projection,
                    7,
                    BuildingClass::House,
                    &box_at([30.0, 100.0], 8.0, 11.0),
                )]
            },
            settings_with(vec![HOUSE]),
        );
        assert!(world.has_buildings());
        let chunk = chunk_of(&world, 34.0, 105.0);
        assert!(chunk.extruded.is_none());
        let [placement] = chunk.placements[..] else {
            panic!("{:?}", chunk.placements);
        };
        assert_eq!(placement.part, 0);
        // The part's width goes along the long side.
        assert!((placement.scale_width - 1.1).abs() < 0.01);
        assert!((placement.scale_depth - 8.0 / 7.0).abs() < 0.01);
        assert!((placement.scale_height - (1.1f32 * 8.0 / 7.0).sqrt()).abs() < 0.01);
        // In the middle of the outline, on the ground.
        let middle = WorldPoint {
            east_m: 34.0,
            north_m: 105.5,
            up_m: world.ground_height_m(34.0, 105.5),
        }
        .relative_to(chunk.origin);
        for axis in 0..3 {
            assert!(
                (placement.offset[axis] - middle[axis]).abs() < 0.1,
                "{placement:?}"
            );
        }
        // The front faces the road, which is to the west: a +z front
        // turned to -x.
        let (sin, cos) = placement.yaw.sin_cos();
        assert!(
            (sin + 1.0).abs() < 0.01 && cos.abs() < 0.01,
            "yaw {}",
            placement.yaw
        );
    }

    #[test]
    fn buildings_on_the_other_side_face_the_road_too() {
        let world = world_with(
            |projection| {
                vec![building(
                    projection,
                    7,
                    BuildingClass::House,
                    &box_at([-38.0, 100.0], 8.0, 11.0),
                )]
            },
            settings_with(vec![HOUSE]),
        );
        let chunk = chunk_of(&world, -34.0, 105.0);
        let (sin, cos) = chunk.placements[0].yaw.sin_cos();
        assert!((sin - 1.0).abs() < 0.01 && cos.abs() < 0.01);
    }

    #[test]
    fn other_outlines_are_extruded() {
        let l_shape = vec![
            [30.0, 100.0],
            [50.0, 100.0],
            [50.0, 108.0],
            [38.0, 108.0],
            [38.0, 120.0],
            [30.0, 120.0],
        ];
        let world = world_with(
            |projection| {
                vec![
                    building(projection, 1, BuildingClass::House, &l_shape),
                    // A rectangle far too large for the part.
                    building(
                        projection,
                        2,
                        BuildingClass::House,
                        &box_at([100.0, 100.0], 60.0, 40.0),
                    ),
                    // A rectangle of another kind than the part.
                    building(
                        projection,
                        3,
                        BuildingClass::Office,
                        &box_at([30.0, 200.0], 8.0, 11.0),
                    ),
                ]
            },
            WorldSettings {
                buildings: BuildingSettings {
                    parts: vec![HOUSE],
                    max_tiles: 1,
                    ..BuildingSettings::default()
                },
                ..WorldSettings::default()
            },
        );
        let chunk = chunk_of(&world, 34.0, 105.0);
        assert!(chunk.placements.is_empty());
        let mesh = chunk.extruded.expect("extruded buildings");
        // Walls: two triangles per edge. Roofs: corners minus two. The
        // rest are window bands.
        let plain = (6 * 2 + 4) + (4 * 2 + 2) + (4 * 2 + 2);
        assert!(mesh.triangle_count() > plain, "no windows");
        let glass = mesh
            .colors
            .iter()
            .filter(|color| color[0] < 0.1 && color[2] > color[0])
            .count();
        assert_eq!(mesh.triangle_count(), plain + glass / 2);

        // Every triangle faces the way its vertices say, and roofs face up.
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
        // The L-shaped roof covers the area of the L: 20×8 + 8×12 = 256 m²,
        // and the others their boxes.
        let roof_area: f32 = mesh
            .face_normals()
            .filter(|normal| normal[1].abs() > normal[0].abs().max(normal[2].abs()))
            .map(|normal| normal[1] / 2.0)
            .sum();
        assert!(
            (roof_area - (256.0 + 2400.0 + 88.0)).abs() < 2.0,
            "{roof_area}"
        );
    }

    #[test]
    fn heights_come_from_the_map_data() {
        let world = world_with(
            |projection| {
                let mut tall = building(
                    projection,
                    1,
                    BuildingClass::Office,
                    &box_at([30.0, 100.0], 20.0, 20.0),
                );
                tall.building.as_mut().unwrap().levels = Some(10.0);
                let mut house = building(
                    projection,
                    2,
                    BuildingClass::House,
                    &box_at([30.0, 200.0], 8.0, 11.0),
                );
                house.building.as_mut().unwrap().height_m = Some(9.0);
                vec![tall, house]
            },
            settings_with(vec![HOUSE]),
        );
        let chunk = chunk_of(&world, 34.0, 105.0);
        let ground = world.ground_height_m(40.0, 110.0);
        let mesh = chunk.extruded.unwrap();
        let top = mesh
            .positions
            .iter()
            .map(|position| position[1])
            .fold(f32::MIN, f32::max);
        let expected = (ground + 30.0 - chunk.origin.up_m) as f32;
        assert!((top - expected).abs() < 0.2, "{top} vs {expected}");
        // The 6 m part is stretched to 9 m.
        assert!((chunk.placements[0].scale_height - 1.5).abs() < 0.01);
    }

    #[test]
    fn nothing_is_built_on_the_road() {
        let world = world_with(
            |projection| {
                vec![
                    // Across the road.
                    building(
                        projection,
                        1,
                        BuildingClass::House,
                        &box_at([-10.0, 100.0], 20.0, 10.0),
                    ),
                    // A long hall that spans the road without a corner on it.
                    building(
                        projection,
                        2,
                        BuildingClass::Industrial,
                        &box_at([-100.0, 200.0], 200.0, 30.0),
                    ),
                    // Too small to be a building.
                    building(
                        projection,
                        3,
                        BuildingClass::House,
                        &box_at([40.0, 100.0], 2.0, 2.0),
                    ),
                ]
            },
            settings_with(vec![HOUSE]),
        );
        for x in -2..2 {
            for y in -2..4 {
                assert!(
                    world
                        .building_chunk(ChunkId { x, y }, BuildingDetail::Parts)
                        .is_none()
                );
            }
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_buildings() {
        let houses = |projection: &LocalProjection| {
            (0..40)
                .map(|index| {
                    building(
                        projection,
                        index,
                        BuildingClass::Unknown,
                        &box_at(
                            [
                                30.0 + 15.0 * (index % 8) as f64,
                                20.0 + 20.0 * (index / 8) as f64,
                            ],
                            9.0,
                            8.0 + (index % 5) as f64,
                        ),
                    )
                })
                .collect::<Vec<_>>()
        };
        let parts = vec![
            HOUSE,
            BuildingPart {
                width_m: 9.0,
                depth_m: 9.0,
                ..HOUSE
            },
            BuildingPart {
                width_m: 8.0,
                depth_m: 11.0,
                ..HOUSE
            },
        ];
        let build = |seed: u64| {
            let world = world_with(
                houses,
                WorldSettings {
                    seed,
                    ..settings_with(parts.clone())
                },
            );
            chunk_of(&world, 34.0, 25.0)
        };
        assert_eq!(build(1), build(1));
        let (one, other) = (build(1), build(2));
        // The same buildings in the same places, with other parts.
        assert_eq!(one.placements.len(), other.placements.len());
        assert!(one.placements.len() >= 30);
        let parts_of = |chunk: &BuildingChunk| -> Vec<usize> {
            chunk
                .placements
                .iter()
                .map(|placement| placement.part)
                .collect()
        };
        assert_ne!(parts_of(&one), parts_of(&other));
        for (a, b) in one.placements.iter().zip(&other.placements) {
            assert_eq!(a.offset, b.offset);
        }
        // More than one of the parts is in use.
        let used: std::collections::BTreeSet<usize> = parts_of(&one).into_iter().collect();
        assert!(used.len() >= 2, "{used:?}");
    }

    #[test]
    fn unknown_buildings_follow_the_land_they_stand_on() {
        let world = world_with(
            |projection| {
                vec![
                    rectangle(
                        projection,
                        AreaKind::Industrial,
                        100,
                        [20.0, 0.0, 300.0, 300.0],
                    ),
                    building(
                        projection,
                        1,
                        BuildingClass::Unknown,
                        &box_at([30.0, 100.0], 30.0, 30.0),
                    ),
                ]
            },
            settings_with(Vec::new()),
        );
        let footprint = &world.buildings.footprints[0];
        assert_eq!(world.class_of(footprint), BuildingClass::Industrial);

        // A small one on unmapped land is a house; a large one is not.
        let world = world_with(
            |projection| {
                vec![
                    building(
                        projection,
                        1,
                        BuildingClass::Unknown,
                        &box_at([30.0, 100.0], 10.0, 10.0),
                    ),
                    building(
                        projection,
                        2,
                        BuildingClass::Unknown,
                        &box_at([60.0, 100.0], 40.0, 40.0),
                    ),
                ]
            },
            settings_with(Vec::new()),
        );
        let classes: Vec<BuildingClass> = world
            .buildings
            .footprints
            .iter()
            .map(|footprint| world.class_of(footprint))
            .collect();
        assert_eq!(classes[0], BuildingClass::House);
        assert_ne!(classes[1], BuildingClass::House);
    }

    #[test]
    fn the_stats_say_why_buildings_are_extruded() {
        let l_shape = vec![
            [30.0, 300.0],
            [50.0, 300.0],
            [50.0, 304.0],
            [34.0, 304.0],
            [34.0, 320.0],
            [30.0, 320.0],
        ];
        let world = world_with(
            |projection| {
                vec![
                    building(
                        projection,
                        1,
                        BuildingClass::House,
                        &box_at([30.0, 100.0], 8.0, 11.0),
                    ),
                    building(projection, 2, BuildingClass::House, &l_shape),
                    building(
                        projection,
                        3,
                        BuildingClass::House,
                        &box_at([100.0, 100.0], 60.0, 40.0),
                    ),
                    building(
                        projection,
                        4,
                        BuildingClass::Office,
                        &box_at([30.0, 200.0], 8.0, 11.0),
                    ),
                    building(
                        projection,
                        5,
                        BuildingClass::House,
                        &box_at([-10.0, 400.0], 20.0, 10.0),
                    ),
                    // Of unknown kind: taken for a house, which fits.
                    building(
                        projection,
                        6,
                        BuildingClass::Unknown,
                        &box_at([30.0, 500.0], 9.0, 12.0),
                    ),
                ]
            },
            settings_with(vec![HOUSE]),
        );
        assert_eq!(
            world.building_stats(),
            BuildingStats {
                outlines: 6,
                on_the_road: 1,
                parts: 2,
                tiled: 1,
                not_rectangular: 1,
                no_part_of_kind: 1,
                wrong_size: 0,
                kind_unknown: 1,
            }
        );
    }

    #[test]
    fn a_building_of_unknown_kind_takes_a_part_of_another_kind() {
        // A large hall of unknown kind is guessed not to be a house, but
        // the only part that fits it is one.
        let hall = BuildingPart {
            width_m: 30.0,
            depth_m: 20.0,
            ..HOUSE
        };
        let world = world_with(
            |projection| {
                vec![building(
                    projection,
                    1,
                    BuildingClass::Unknown,
                    &box_at([30.0, 100.0], 22.0, 30.0),
                )]
            },
            settings_with(vec![hall]),
        );
        let footprint = &world.buildings.footprints[0];
        assert_ne!(world.class_of(footprint), BuildingClass::House);
        assert_eq!(chunk_of(&world, 40.0, 110.0).placements.len(), 1);
    }

    #[test]
    fn a_large_rectangle_is_filled_with_several_parts() {
        let terrace = BuildingPart {
            width_m: 12.0,
            depth_m: 10.0,
            ..HOUSE
        };
        // 45 m along the road, 20 m deep: far too large for one part.
        let world = world_with(
            |projection| {
                vec![building(
                    projection,
                    1,
                    BuildingClass::House,
                    &box_at([40.0, 100.0], 20.0, 45.0),
                )]
            },
            WorldSettings {
                buildings: BuildingSettings {
                    parts: vec![terrace],
                    tile_slack: 1.0,
                    ..BuildingSettings::default()
                },
                ..WorldSettings::default()
            },
        );
        let chunk = chunk_of(&world, 50.0, 122.0);
        assert!(chunk.extruded.is_none());
        // As few parts as will do: two rows of three, each 15 m wide and
        // 10 m deep.
        assert_eq!(chunk.placements.len(), 6);
        for placement in &chunk.placements {
            assert!((placement.scale_width - 1.25).abs() < 1e-3, "{placement:?}");
            assert!((placement.scale_depth - 1.0).abs() < 1e-3, "{placement:?}");
        }
        // The parts are spread over the outline: their middles average to
        // its middle, and no two share a place.
        let middle = WorldPoint {
            east_m: 50.0,
            north_m: 122.5,
            up_m: chunk.origin.up_m,
        }
        .relative_to(chunk.origin);
        let mean = |axis: usize| chunk.placements.iter().map(|p| p.offset[axis]).sum::<f32>() / 6.0;
        assert!((mean(0) - middle[0]).abs() < 0.1 && (mean(2) - middle[2]).abs() < 0.1);
        for (index, a) in chunk.placements.iter().enumerate() {
            for b in &chunk.placements[index + 1..] {
                let apart = (a.offset[0] - b.offset[0]).hypot(a.offset[2] - b.offset[2]);
                assert!(apart > 9.9, "{apart} m apart");
            }
        }
        // The two rows face away from each other, east and west.
        let facing = |sine: f32| {
            chunk
                .placements
                .iter()
                .filter(|placement| (placement.yaw.sin() - sine).abs() < 0.01)
                .count()
        };
        assert_eq!((facing(-1.0), facing(1.0)), (3, 3));

        // A layout is the same every time.
        let footprint = &world.buildings.footprints[0];
        assert_eq!(
            world.layout(footprint, BuildingClass::House),
            world.layout(footprint, BuildingClass::House)
        );
    }

    #[test]
    fn large_buildings_of_unknown_kind_are_not_all_alike() {
        let part = |class: BuildingClass, width_m: f64, depth_m: f64| BuildingPart {
            class,
            width_m,
            depth_m,
            ..HOUSE
        };
        let parts = vec![
            part(BuildingClass::House, 10.0, 7.0),
            part(BuildingClass::Apartments, 13.0, 9.0),
            part(BuildingClass::Industrial, 14.0, 10.0),
            part(BuildingClass::Shop, 11.0, 7.0),
            part(BuildingClass::Office, 9.0, 9.0),
        ];
        // Forty halls, 50 m × 22 m, in two columns east of the road.
        let world = world_with(
            |projection| {
                (0..40)
                    .map(|index| {
                        building(
                            projection,
                            index + 1,
                            BuildingClass::Unknown,
                            &box_at(
                                [
                                    40.0 + 40.0 * (index % 2) as f64,
                                    -900.0 + 60.0 * (index / 2) as f64,
                                ],
                                22.0,
                                50.0,
                            ),
                        )
                    })
                    .collect()
            },
            settings_with(parts),
        );
        let stats = world.building_stats();
        assert_eq!((stats.tiled, stats.parts), (40, 0));
        let used: std::collections::BTreeSet<usize> = world
            .buildings
            .footprints
            .iter()
            .map(|footprint| {
                world
                    .layout(footprint, world.class_of(footprint))
                    .expect("fits")
                    .part
            })
            .collect();
        assert!(used.len() >= 3, "only the parts {used:?} are used");

        // A building whose kind is known keeps to parts of that kind.
        let mut known = world.buildings.footprints[0].clone();
        known.class = BuildingClass::Industrial;
        assert_eq!(
            world
                .layout(&known, BuildingClass::Industrial)
                .unwrap()
                .part,
            2
        );
    }

    #[test]
    fn far_away_every_building_is_a_block() {
        let world = world_with(
            |projection| {
                vec![
                    building(
                        projection,
                        1,
                        BuildingClass::House,
                        &box_at([30.0, 100.0], 8.0, 11.0),
                    ),
                    building(
                        projection,
                        2,
                        BuildingClass::Office,
                        &box_at([60.0, 100.0], 20.0, 20.0),
                    ),
                ]
            },
            settings_with(vec![HOUSE]),
        );
        let id = world.terrain_chunk_at(34.0, 105.0);
        let near = world.building_chunk(id, BuildingDetail::Parts).unwrap();
        let far = world.building_chunk(id, BuildingDetail::Blocks).unwrap();
        assert_eq!(near.placements.len(), 1);
        assert!(far.placements.is_empty());
        let mesh = far.extruded.unwrap();
        // Two plain boxes: four walls and a roof each, no windows.
        assert_eq!(mesh.triangle_count(), 2 * (4 * 2 + 2));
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
        // The house's block has the part's colours and its size: 11 m ×
        // 8 m, and as tall as the scaled part.
        let roof = [0.1f32, 0.5, 0.3, 1.0];
        let house_roof: Vec<[f32; 3]> = mesh
            .positions
            .iter()
            .zip(&mesh.colors)
            .filter(|(_, color)| **color == roof)
            .map(|(position, _)| *position)
            .collect();
        assert_eq!(house_roof.len(), 4);
        let span = |axis: usize| {
            let values = house_roof.iter().map(|position| position[axis]);
            values.clone().fold(f32::MIN, f32::max) - values.fold(f32::MAX, f32::min)
        };
        assert!((span(0) - 8.0).abs() < 0.05 && (span(2) - 11.0).abs() < 0.05);
        let top = house_roof[0][1] - near.placements[0].offset[1];
        assert!(
            (top - 6.0 * near.placements[0].scale_height).abs() < 0.05,
            "{top}"
        );
    }

    #[test]
    fn a_world_without_buildings_has_none() {
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        assert!(!world.has_buildings());
        assert!(
            world
                .building_chunk(ChunkId { x: 0, y: 0 }, BuildingDetail::Parts)
                .is_none()
        );
    }

    #[test]
    fn the_bounding_rectangle_follows_a_turned_outline() {
        // A 20 m × 10 m rectangle turned 30° from east.
        let (sin, cos) = 30f64.to_radians().sin_cos();
        let turn = |point: [f64; 2]| {
            [
                point[0] * cos - point[1] * sin,
                point[0] * sin + point[1] * cos,
            ]
        };
        let ring: Vec<[f64; 2]> = [[0.0, 0.0], [20.0, 0.0], [20.0, 10.0], [0.0, 10.0]]
            .into_iter()
            .map(turn)
            .collect();
        let rectangle = bounding_rectangle(&ring).unwrap();
        assert!((rectangle.long_m - 20.0).abs() < 1e-9);
        assert!((rectangle.short_m - 10.0).abs() < 1e-9);
        let middle = turn([10.0, 5.0]);
        assert!((rectangle.center[0] - middle[0]).abs() < 1e-9);
        assert!((rectangle.center[1] - middle[1]).abs() < 1e-9);
        // The axis is along the long side, either way round.
        assert!((rectangle.axis[0].abs() - cos).abs() < 1e-9);
        assert!((rectangle.axis[1].abs() - sin).abs() < 1e-9);
        assert!((signed_area(&ring) - 200.0).abs() < 1e-9);
    }

    #[test]
    fn triangulation_covers_concave_outlines() {
        let comb = [
            [0.0, 0.0],
            [10.0, 0.0],
            [10.0, 10.0],
            [8.0, 10.0],
            [8.0, 2.0],
            [6.0, 2.0],
            [6.0, 10.0],
            [4.0, 10.0],
            [4.0, 2.0],
            [2.0, 2.0],
            [2.0, 10.0],
            [0.0, 10.0],
        ];
        let triangles = triangulate(&comb);
        assert_eq!(triangles.len(), comb.len() - 2);
        let mut area = 0.0;
        for [a, b, c] in triangles {
            let twice = cross(comb[a as usize], comb[b as usize], comb[c as usize]);
            assert!(twice > 0.0, "a triangle is turned over or flat");
            area += twice / 2.0;
        }
        assert!((area - signed_area(&comb)).abs() < 1e-9);
    }
}
