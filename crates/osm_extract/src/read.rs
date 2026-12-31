//! Reading region files.
//!
//! A region file lists all nodes, then all ways, then all relations. A way
//! only names its nodes, and a relation only names its ways, so nothing can
//! be decided in a single read. The file is read three times:
//!
//! 1. Relations, to learn which ways make up the multipolygons that matter
//!    (large forests and lakes are usually mapped this way); and nodes, to
//!    learn which nodes lie in the strip along the route.
//! 2. Ways, keeping those that matter and touch the strip, and the areas
//!    nearby that might cover it.
//! 3. Nodes again, for the positions of every node the kept ways use,
//!    including the ones outside the strip. Without those, an area that
//!    reaches beyond the strip would be cut along the wrong line.
//!
//! An area can cover part of the strip without having a corner in it (a
//! road through the middle of a large forest). So areas with a corner
//! anywhere near the strip are carried through to the end and then tested
//! against the strip itself; see [`Band::window_contains`].
//!
//! Each read decodes the file's blocks on all processor cores.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use osmpbf::{Element, ElementReader, RelMemberType};

use crate::band::Band;
use crate::classify::Tags;
use crate::model::{Area, AreaKind, Building, Coord, Line, LineKind, MapData, Point, PointKind};
use crate::rings::{assemble_rings, clip_ring};

/// Why map data could not be extracted.
#[derive(Debug)]
pub struct ExtractError {
    pub path: PathBuf,
    pub message: String,
}

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "could not read map data from {}: {}",
            self.path.display(),
            self.message
        )
    }
}

impl std::error::Error for ExtractError {}

/// A step of the extraction, for showing progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractProgress {
    /// Which region file is being read, counting from 0.
    pub file: usize,
    pub file_count: usize,
    /// Which of the three reads of that file is starting, counting from 0.
    pub pass: usize,
}

/// A multipolygon relation worth keeping.
struct Relation {
    id: i64,
    kind: AreaKind,
    building: Option<Building>,
    outer: Vec<i64>,
    inner: Vec<i64>,
}

/// A way worth keeping.
struct Way {
    id: i64,
    refs: Vec<i64>,
    /// What the way is on its own, from its own tags.
    area: Option<(AreaKind, Option<Building>)>,
    line: Option<LineAttributes>,
    /// Whether one of its nodes is in the strip.
    in_band: bool,
    /// Whether one of its nodes is in the window around the strip.
    in_window: bool,
}

struct LineAttributes {
    kind: LineKind,
    bridge: bool,
    tunnel: bool,
    width_m: Option<f32>,
}

/// Whether an area of this kind is kept only close to the route.
fn near_only_area(kind: AreaKind) -> bool {
    kind == AreaKind::Building
}

/// Whether a line of this kind is kept only close to the route.
fn near_only_line(kind: LineKind) -> bool {
    use crate::model::RoadClass::{Minor, Path as Footpath, Service, Track};
    matches!(
        kind,
        LineKind::Road(Minor | Service | Track | Footpath) | LineKind::TreeRow | LineKind::Stream
    )
}

/// The results of the first read.
#[derive(Default)]
struct FirstPass {
    relations: Vec<Relation>,
    /// Identifiers of nodes in the strip.
    band_nodes: Vec<i64>,
    /// Identifiers of nodes in the near part of the strip.
    near_nodes: Vec<i64>,
    /// Identifiers of nodes in the window around the strip, but not in the
    /// strip itself.
    window_nodes: Vec<i64>,
    trees: Vec<Point>,
}

/// Appends `b` to `a`, reusing whichever allocation is larger.
fn append<T>(mut a: Vec<T>, mut b: Vec<T>) -> Vec<T> {
    if a.len() < b.len() {
        std::mem::swap(&mut a, &mut b);
    }
    a.append(&mut b);
    a
}

fn read_error(path: &Path, error: impl fmt::Display) -> ExtractError {
    ExtractError {
        path: path.to_owned(),
        message: error.to_string(),
    }
}

/// Extracts the map data in `band` from the region files at `paths`.
///
/// With several files (a route that crosses a regional border), features
/// found in more than one are kept once.
pub fn extract(
    paths: &[PathBuf],
    band: &Band,
    progress: &(dyn Fn(ExtractProgress) + Sync),
) -> Result<MapData, ExtractError> {
    let mut data = MapData::default();
    for (file, path) in paths.iter().enumerate() {
        let step = |pass| {
            progress(ExtractProgress {
                file,
                file_count: paths.len(),
                pass,
            });
        };
        let part = extract_one(path, band, &step)?;
        data.areas.extend(part.areas);
        data.lines.extend(part.lines);
        data.points.extend(part.points);
    }
    data.sort();
    // The same feature can be in two overlapping region files.
    data.areas.dedup_by_key(|area| (area.kind as u8, area.id));
    data.lines.dedup_by_key(|line| line.id);
    data.points.dedup_by_key(|point| point.id);
    Ok(data)
}

fn extract_one(path: &Path, band: &Band, step: &dyn Fn(usize)) -> Result<MapData, ExtractError> {
    // --- First read: relations, and nodes in the strip. ---
    step(0);
    let first = ElementReader::from_path(path)
        .map_err(|error| read_error(path, error))?
        .par_map_reduce(
            |element| {
                let mut found = FirstPass::default();
                match element {
                    Element::DenseNode(node) => {
                        let (lat, lon) = (node.lat(), node.lon());
                        if !band.contains(lat, lon) && band.window_contains(lat, lon) {
                            found.window_nodes.push(node.id());
                        }
                        if band.contains(lat, lon) {
                            found.band_nodes.push(node.id());
                            if band.contains_near(lat, lon) {
                                found.near_nodes.push(node.id());
                                if node.tags().any(|tag| tag == ("natural", "tree")) {
                                    found.trees.push(Point {
                                        kind: PointKind::Tree,
                                        id: node.id(),
                                        position: Coord::from_degrees(lat, lon),
                                    });
                                }
                            }
                        }
                    }
                    Element::Node(node) => {
                        let (lat, lon) = (node.lat(), node.lon());
                        if !band.contains(lat, lon) && band.window_contains(lat, lon) {
                            found.window_nodes.push(node.id());
                        }
                        if band.contains(lat, lon) {
                            found.band_nodes.push(node.id());
                            if band.contains_near(lat, lon) {
                                found.near_nodes.push(node.id());
                                if node.tags().any(|tag| tag == ("natural", "tree")) {
                                    found.trees.push(Point {
                                        kind: PointKind::Tree,
                                        id: node.id(),
                                        position: Coord::from_degrees(lat, lon),
                                    });
                                }
                            }
                        }
                    }
                    Element::Relation(relation) => {
                        let tags = Tags::from_iter(relation.tags());
                        if tags.is_multipolygon()
                            && let Some(kind) = tags.area_kind()
                        {
                            let mut outer = Vec::new();
                            let mut inner = Vec::new();
                            for member in relation.members() {
                                if member.member_type != RelMemberType::Way {
                                    continue;
                                }
                                // A missing role means outer, by convention.
                                match member.role().unwrap_or("") {
                                    "inner" => inner.push(member.member_id),
                                    _ => outer.push(member.member_id),
                                }
                            }
                            found.relations.push(Relation {
                                id: relation.id(),
                                kind,
                                building: (kind == AreaKind::Building).then(|| tags.building()),
                                outer,
                                inner,
                            });
                        }
                    }
                    Element::Way(_) => {}
                }
                found
            },
            FirstPass::default,
            |a, b| FirstPass {
                relations: append(a.relations, b.relations),
                band_nodes: append(a.band_nodes, b.band_nodes),
                near_nodes: append(a.near_nodes, b.near_nodes),
                window_nodes: append(a.window_nodes, b.window_nodes),
                trees: append(a.trees, b.trees),
            },
        )
        .map_err(|error| read_error(path, error))?;
    let FirstPass {
        relations,
        mut band_nodes,
        mut near_nodes,
        mut window_nodes,
        trees,
    } = first;
    band_nodes.sort_unstable();
    near_nodes.sort_unstable();
    window_nodes.sort_unstable();
    let mut member_ways: Vec<i64> = relations
        .iter()
        .flat_map(|relation| relation.outer.iter().chain(&relation.inner).copied())
        .collect();
    member_ways.sort_unstable();
    member_ways.dedup();

    // --- Second read: ways. ---
    step(1);
    let in_sorted = |sorted: &[i64], id: i64| sorted.binary_search(&id).is_ok();
    let ways: Vec<Way> = ElementReader::from_path(path)
        .map_err(|error| read_error(path, error))?
        .par_map_reduce(
            |element| {
                let Element::Way(way) = element else {
                    return Vec::new();
                };
                let tags = Tags::from_iter(way.tags());
                let closed = {
                    let mut ids = way.refs();
                    let first = ids.next();
                    first.is_some() && first == ids.last()
                };
                let area = tags
                    .area_kind()
                    .filter(|_| closed)
                    .map(|kind| (kind, (kind == AreaKind::Building).then(|| tags.building())));
                let line = tags.line_kind().map(|kind| LineAttributes {
                    kind,
                    bridge: tags.is_bridge(),
                    tunnel: tags.is_tunnel(),
                    width_m: tags.width_m(),
                });
                let is_member = in_sorted(&member_ways, way.id());
                if area.is_none() && line.is_none() && !is_member {
                    return Vec::new();
                }
                // Near-only features are kept if they touch the near part
                // of the strip; the rest if they touch the strip at all.
                let wants_wide = is_member
                    || area
                        .as_ref()
                        .is_some_and(|(kind, _)| !near_only_area(*kind))
                    || line.as_ref().is_some_and(|line| !near_only_line(line.kind));
                let touches_band = way.refs().any(|id| in_sorted(&band_nodes, id));
                let touches_near = touches_band && way.refs().any(|id| in_sorted(&near_nodes, id));
                // An area that does not touch the strip may still cover
                // part of it. That is settled once positions are known.
                let might_cover = wants_wide
                    && !touches_band
                    && (is_member || area.is_some())
                    && way.refs().any(|id| in_sorted(&window_nodes, id));
                let keep = is_member || (wants_wide && touches_band) || touches_near || might_cover;
                if !keep {
                    return Vec::new();
                }
                vec![Way {
                    id: way.id(),
                    refs: way.refs().collect(),
                    area: area.filter(|(kind, _)| {
                        if near_only_area(*kind) {
                            touches_near
                        } else {
                            touches_band || might_cover
                        }
                    }),
                    line: line.filter(|line| {
                        if near_only_line(line.kind) {
                            touches_near
                        } else {
                            touches_band
                        }
                    }),
                    in_band: touches_band,
                    in_window: touches_band || might_cover,
                }]
            },
            Vec::new,
            append,
        )
        .map_err(|error| read_error(path, error))?;
    drop(band_nodes);
    drop(near_nodes);
    drop(window_nodes);
    let way_index: HashMap<i64, usize> = ways
        .iter()
        .enumerate()
        .map(|(index, way)| (way.id, index))
        .collect();

    // Keep the relations that come near the strip, and note which ways are
    // still needed.
    let relations: Vec<Relation> = relations
        .into_iter()
        .filter(|relation| {
            relation.outer.iter().chain(&relation.inner).any(|id| {
                way_index
                    .get(id)
                    .is_some_and(|&index| ways[index].in_window)
            })
        })
        .collect();
    let mut needed_way = vec![false; ways.len()];
    for (index, way) in ways.iter().enumerate() {
        needed_way[index] = way.area.is_some() || way.line.is_some();
    }
    for relation in &relations {
        for id in relation.outer.iter().chain(&relation.inner) {
            if let Some(&index) = way_index.get(id) {
                needed_way[index] = true;
            }
        }
    }
    let mut needed_nodes: Vec<i64> = ways
        .iter()
        .zip(&needed_way)
        .filter(|(_, needed)| **needed)
        .flat_map(|(way, _)| way.refs.iter().copied())
        .collect();
    needed_nodes.sort_unstable();
    needed_nodes.dedup();

    // --- Third read: the positions of the nodes that are needed. ---
    step(2);
    let mut positions: Vec<(i64, Coord)> = ElementReader::from_path(path)
        .map_err(|error| read_error(path, error))?
        .par_map_reduce(
            |element| {
                let (id, lat, lon) = match element {
                    Element::DenseNode(node) => (node.id(), node.lat(), node.lon()),
                    Element::Node(node) => (node.id(), node.lat(), node.lon()),
                    _ => return Vec::new(),
                };
                if in_sorted(&needed_nodes, id) {
                    vec![(id, Coord::from_degrees(lat, lon))]
                } else {
                    Vec::new()
                }
            },
            Vec::new,
            append,
        )
        .map_err(|error| read_error(path, error))?;
    positions.sort_unstable_by_key(|(id, _)| *id);
    let position_of = |id: i64| {
        positions
            .binary_search_by_key(&id, |(node, _)| *node)
            .ok()
            .map(|index| positions[index].1)
    };
    // A ring or line as positions. Nodes missing from the file (cut off at
    // the region's edge) are skipped.
    let coords =
        |refs: &[i64]| -> Vec<Coord> { refs.iter().filter_map(|&id| position_of(id)).collect() };

    // --- Put the features together. ---
    let [south, west, north, east] = band.bounds();
    let clip_bounds = [
        (south * 1e7).floor() as i64,
        (west * 1e7).floor() as i64,
        (north * 1e7).ceil() as i64,
        (east * 1e7).ceil() as i64,
    ];
    let clip = |refs: &[i64]| -> Option<Vec<Coord>> {
        let mut ring = coords(refs);
        // A ring that lost nodes may no longer be closed.
        if ring.len() >= 3 && ring.first() != ring.last() {
            ring.push(ring[0]);
        }
        clip_ring(&ring, clip_bounds)
    };

    let mut data = MapData {
        points: trees,
        ..MapData::default()
    };
    for way in &ways {
        // An area with no corner in the strip is kept only if it covers
        // part of it.
        let covers = |refs: &[i64]| way.in_band || band.covers_part_of(&[coords(refs)]);
        if let Some((kind, building)) = way.area
            && covers(&way.refs)
            && let Some(ring) = clip(&way.refs)
        {
            data.areas.push(Area {
                kind,
                id: way.id,
                outer: vec![ring],
                inner: Vec::new(),
                building,
            });
        }
        if let Some(line) = &way.line {
            let points = coords(&way.refs);
            if points.len() >= 2 {
                data.lines.push(Line {
                    kind: line.kind,
                    id: way.id,
                    points,
                    bridge: line.bridge,
                    tunnel: line.tunnel,
                    width_m: line.width_m,
                });
            }
        }
    }
    for relation in &relations {
        // The rings of the outline, as node identifiers.
        let joined = |members: &[i64]| -> Vec<Vec<i64>> {
            let member_refs: Vec<&[i64]> = members
                .iter()
                .filter_map(|id| way_index.get(id))
                .map(|&index| ways[index].refs.as_slice())
                .collect();
            assemble_rings(&member_refs)
        };
        let outer_rings = joined(&relation.outer);
        let inner_rings = joined(&relation.inner);
        let touches_band = relation
            .outer
            .iter()
            .chain(&relation.inner)
            .any(|id| way_index.get(id).is_some_and(|&index| ways[index].in_band));
        if !touches_band {
            let all: Vec<Vec<Coord>> = outer_rings
                .iter()
                .chain(&inner_rings)
                .map(|ring| coords(ring))
                .collect();
            if !band.covers_part_of(&all) {
                continue;
            }
        }
        let clipped = |rings: &[Vec<i64>]| -> Vec<Vec<Coord>> {
            rings.iter().filter_map(|ring| clip(ring)).collect()
        };
        let outer = clipped(&outer_rings);
        if outer.is_empty() {
            continue;
        }
        data.areas.push(Area {
            kind: relation.kind,
            // Relations and ways are numbered separately; negating keeps
            // their identifiers apart.
            id: -relation.id,
            outer,
            inner: clipped(&inner_rings),
            building: relation.building,
        });
    }
    data.sort();
    Ok(data)
}
