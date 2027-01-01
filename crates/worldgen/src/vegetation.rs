//! Trees.
//!
//! Forests are filled with trees. This module decides where each tree
//! stands and what it is like, and offers two ways to draw the trees of a
//! terrain chunk:
//!
//! - as placements ([`World::vegetation_chunk_trees`]), for the application
//!   to draw each tree as an instance of a model from the part set;
//! - as one mesh of simple generated shapes
//!   ([`World::vegetation_chunk_mesh`]): a trunk with a cone (conifer) or a
//!   rounded crown (broadleaved). This is for trees too far away for a
//!   model to be worth its triangles, and for when there are no models.
//!
//! # Levels of detail
//!
//! Far away, only some of the trees are drawn. Which ones is decided per
//! tree by a fixed random number: a tree is drawn at a given level if its
//! number is below that level's density. Since the densities only ever
//! fall with distance, the trees drawn far away are a subset of those drawn
//! close up. Trees appear as the rider approaches; none ever move or swap.

use crate::hash::{hash, unit};
use crate::landcover::Cover;
use crate::mesh::{MeshData, normalize};
use crate::terrain::ChunkId;
use crate::world::{World, WorldPoint};

/// The share of trees drawn at each level of detail, nearest first.
pub const TREE_DENSITIES: [f64; 4] = [1.0, 0.4, 0.15, 0.08];

/// How far trees keep from the edge of a road of the map data, in metres.
const ROAD_EDGE_M: f64 = 1.5;

/// Salts for the different uses of random numbers in this module.
const SALT_KEEP: u64 = 10;
const SALT_JITTER_EAST: u64 = 11;
const SALT_JITTER_NORTH: u64 = 12;
const SALT_HEIGHT: u64 = 13;
const SALT_SPECIES: u64 = 14;
const SALT_SHADE: u64 = 15;
const SALT_TURN: u64 = 16;
const SALT_VARIANT: u64 = 17;

/// The colours of the simple generated trees, in linear RGB. The
/// application sets them to match the models it draws close up.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreeColors {
    pub trunk: [f64; 3],
    pub conifer: [f64; 3],
    pub broadleaf: [f64; 3],
}

impl Default for TreeColors {
    fn default() -> Self {
        Self {
            trunk: [0.13, 0.09, 0.06],
            conifer: [0.04, 0.12, 0.06],
            broadleaf: [0.10, 0.22, 0.06],
        }
    }
}

/// Where to draw one tree as a model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreePlacement {
    /// Where the trunk meets the ground, relative to the origin returned
    /// with the placements, in render axes (x east, y up, z south).
    pub offset: [f32; 3],
    pub height_m: f32,
    /// How far the tree is turned about its trunk, in radians.
    pub turn: f32,
    pub conifer: bool,
    /// A random number for choosing among the models of the tree's kind.
    pub variant: u32,
}

/// One tree, before it is turned into triangles.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Tree {
    /// Where the trunk meets the ground.
    pub base: WorldPoint,
    pub height_m: f64,
    pub conifer: bool,
    /// Brightness, around 1.
    pub shade: f64,
    /// How far the tree is turned about its trunk, in radians.
    pub turn: f64,
    /// A random number for choosing among models.
    pub variant: u32,
    /// The tree's own random number in `0..1`, compared with the density
    /// of a level of detail to decide whether the tree is drawn there.
    pub rank: f64,
}

impl World {
    /// The trees standing in a terrain chunk, in a fixed order.
    ///
    /// Trees grow where the map says forest, one per cell of a grid whose
    /// spacing is the tree spacing, moved off the cell's centre by a random
    /// amount. Cells are numbered across the whole world, so a tree's
    /// position does not depend on which chunk it is generated with.
    pub(crate) fn trees_in(&self, id: ChunkId) -> Vec<Tree> {
        if self.landcover.is_empty() {
            return Vec::new();
        }
        let settings = &self.settings;
        let seed = settings.seed;
        let spacing = settings.tree_spacing_m.max(1.0);
        let size = self.terrain_chunk_size_m();
        let (west, south) = (f64::from(id.x) * size, f64::from(id.y) * size);
        let first_column = (west / spacing).floor() as i64;
        let last_column = ((west + size) / spacing).ceil() as i64;
        let first_row = (south / spacing).floor() as i64;
        let last_row = ((south + size) / spacing).ceil() as i64;

        let mut trees = Vec::new();
        for row in first_row..last_row {
            for column in first_column..last_column {
                let random = |salt: u64| unit(hash(seed, column, row, salt));
                let east_m = (column as f64 + 0.1 + 0.8 * random(SALT_JITTER_EAST)) * spacing;
                let north_m = (row as f64 + 0.1 + 0.8 * random(SALT_JITTER_NORTH)) * spacing;
                // A cell on the chunk's edge belongs to the chunk its tree
                // stands in.
                if east_m < west
                    || east_m >= west + size
                    || north_m < south
                    || north_m >= south + size
                {
                    continue;
                }
                if self.landcover.at(east_m, north_m).cover != Cover::Forest {
                    continue;
                }
                if self
                    .road
                    .nearest_within([east_m, north_m], settings.tree_clearance_m)
                    .is_some()
                {
                    continue;
                }
                // No tree stands on a road, or with its trunk right at the
                // edge of one.
                if self.roads.covers([east_m, north_m], ROAD_EDGE_M) {
                    continue;
                }
                trees.push(Tree {
                    base: WorldPoint {
                        east_m,
                        north_m,
                        up_m: self.ground_height_m(east_m, north_m),
                    },
                    height_m: 7.0 + 11.0 * random(SALT_HEIGHT),
                    conifer: random(SALT_SPECIES) < settings.conifer_share,
                    shade: 0.8 + 0.4 * random(SALT_SHADE),
                    turn: std::f64::consts::TAU * random(SALT_TURN),
                    variant: (hash(seed, column, row, SALT_VARIANT) >> 32) as u32,
                    rank: random(SALT_KEEP),
                });
            }
        }
        trees
    }

    /// The trees drawn in a terrain chunk at a level of detail: 0 is every
    /// tree, higher levels fewer (see [`TREE_DENSITIES`]).
    fn trees_at_level(&self, id: ChunkId, level: usize) -> Vec<Tree> {
        let density = TREE_DENSITIES[level.min(TREE_DENSITIES.len() - 1)];
        self.trees_in(id)
            .into_iter()
            .filter(|tree| tree.rank < density)
            .collect()
    }

    /// Builds the mesh of the trees in a terrain chunk at a level of
    /// detail, as simple generated shapes. Returns `None` if there is
    /// nothing to draw.
    pub fn vegetation_chunk_mesh(
        &self,
        id: ChunkId,
        level: usize,
    ) -> Option<(WorldPoint, MeshData)> {
        let trees = self.trees_at_level(id, level);
        let origin = trees.first()?.base;
        let mut mesh = MeshData::default();
        for tree in &trees {
            add_tree(&mut mesh, tree, origin, &self.settings.tree_colors);
        }
        Some((origin, mesh))
    }

    /// The trees in a terrain chunk at a level of detail, for drawing as
    /// models: the same trees, in the same places, as
    /// [`World::vegetation_chunk_mesh`] draws. Returns `None` if there is
    /// nothing to draw.
    pub fn vegetation_chunk_trees(
        &self,
        id: ChunkId,
        level: usize,
    ) -> Option<(WorldPoint, Vec<TreePlacement>)> {
        let trees = self.trees_at_level(id, level);
        let origin = trees.first()?.base;
        let placements = trees
            .iter()
            .map(|tree| TreePlacement {
                offset: tree.base.relative_to(origin),
                height_m: tree.height_m as f32,
                turn: tree.turn as f32,
                conifer: tree.conifer,
                variant: tree.variant,
            })
            .collect();
        Some((origin, placements))
    }
}

/// Adds one tree's triangles to `mesh`.
fn add_tree(mesh: &mut MeshData, tree: &Tree, origin: WorldPoint, colors: &TreeColors) {
    let height = tree.height_m;
    let color = |base: [f64; 3]| {
        [
            (base[0] * tree.shade) as f32,
            (base[1] * tree.shade) as f32,
            (base[2] * tree.shade) as f32,
            1.0,
        ]
    };
    // A point at a height above the base and a distance from the trunk's
    // axis, at an angle round it, with its outward direction.
    let ring_point = |up: f64, radius: f64, step: usize, steps: usize| {
        let angle = tree.turn + std::f64::consts::TAU * step as f64 / steps as f64;
        let (sin, cos) = angle.sin_cos();
        let point = WorldPoint {
            east_m: tree.base.east_m + radius * cos,
            north_m: tree.base.north_m + radius * sin,
            up_m: tree.base.up_m + up,
        };
        // Outward, in render axes (x east, y up, z south).
        (point.relative_to(origin), [cos, 0.0, -sin])
    };
    let on_axis = |up: f64| {
        WorldPoint {
            up_m: tree.base.up_m + up,
            ..tree.base
        }
        .relative_to(origin)
    };

    // Trunk: a four-sided column from just below the ground, so that it
    // does not hover on a slope, to where the crown begins.
    const TRUNK_SIDES: usize = 4;
    let trunk_radius = 0.018 * height + 0.08;
    let trunk_top = if tree.conifer { 0.25 } else { 0.4 } * height;
    let trunk_color = color(colors.trunk);
    let first = mesh.positions.len() as u32;
    for step in 0..TRUNK_SIDES {
        for up in [-0.5, trunk_top] {
            let (position, outward) = ring_point(up, trunk_radius, step, TRUNK_SIDES);
            mesh.push_vertex(position, normalize(outward), trunk_color);
        }
    }
    for step in 0..TRUNK_SIDES as u32 {
        let next = (step + 1) % TRUNK_SIDES as u32;
        let (bottom, top) = (first + step * 2, first + step * 2 + 1);
        let (next_bottom, next_top) = (first + next * 2, first + next * 2 + 1);
        mesh.push_quad(bottom, next_bottom, next_top, top);
    }

    const CROWN_SIDES: usize = 6;
    if tree.conifer {
        // A cone from a quarter of the way up to the top.
        let crown_color = color(colors.conifer);
        let radius = 0.20 * height;
        let first = mesh.positions.len() as u32;
        for step in 0..CROWN_SIDES {
            let (position, outward) = ring_point(trunk_top, radius, step, CROWN_SIDES);
            // Tilt the direction up a little, as the cone's surface does.
            let normal = normalize([outward[0], 0.35, outward[2]]);
            mesh.push_vertex(position, normal, crown_color);
        }
        let apex = mesh.push_vertex(on_axis(height), [0.0, 1.0, 0.0], crown_color);
        for step in 0..CROWN_SIDES as u32 {
            let next = (step + 1) % CROWN_SIDES as u32;
            mesh.indices
                .extend_from_slice(&[first + step, first + next, apex]);
        }
    } else {
        // A rounded crown: a ring at its widest, with a point above and
        // below.
        let crown_color = color(colors.broadleaf);
        let radius = 0.28 * height;
        let middle = 0.68 * height;
        let first = mesh.positions.len() as u32;
        for step in 0..CROWN_SIDES {
            let (position, outward) = ring_point(middle, radius, step, CROWN_SIDES);
            mesh.push_vertex(position, normalize(outward), crown_color);
        }
        let top = mesh.push_vertex(on_axis(height), [0.0, 1.0, 0.0], crown_color);
        let bottom = mesh.push_vertex(on_axis(trunk_top * 0.9), [0.0, -1.0, 0.0], crown_color);
        for step in 0..CROWN_SIDES as u32 {
            let next = (step + 1) % CROWN_SIDES as u32;
            mesh.indices
                .extend_from_slice(&[first + step, first + next, top]);
            mesh.indices
                .extend_from_slice(&[first + next, first + step, bottom]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landcover::test_support::{map_of, rectangle};
    use crate::world::WorldSettings;
    use crate::world::test_support::*;
    use ekagen_osm_extract::AreaKind;

    /// A world whose road runs north through a forest that covers
    /// everything within 2 km.
    fn forest_world(settings: WorldSettings) -> World {
        let route = straight_route(2000.0, 0.02);
        let projection = projection_of(&route);
        let map = map_of(vec![rectangle(
            &projection,
            AreaKind::Forest,
            1,
            [-2000.0, -2000.0, 2000.0, 2000.0],
        )]);
        World::new(&route, flat_terrain(100.0), Some(&map), settings)
    }

    const BESIDE_ROAD: ChunkId = ChunkId { x: 0, y: 0 };

    #[test]
    fn a_forest_is_full_of_trees() {
        let world = forest_world(WorldSettings::default());
        let trees = world.trees_in(ChunkId { x: 2, y: 0 });
        // 320 m × 320 m at one tree per 7 m × 7 m is about 2090.
        assert!((1950..2200).contains(&trees.len()), "{} trees", trees.len());
        for tree in &trees {
            assert!((7.0..=18.0).contains(&tree.height_m));
            assert!((640.0..960.0).contains(&tree.base.east_m));
            assert!((0.0..320.0).contains(&tree.base.north_m));
        }
    }

    #[test]
    fn there_are_no_trees_outside_forests() {
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let map = map_of(vec![rectangle(
            &projection,
            AreaKind::Farmland,
            1,
            [-2000.0, -2000.0, 2000.0, 2000.0],
        )]);
        let farmland = World::new(
            &route,
            flat_terrain(100.0),
            Some(&map),
            WorldSettings::default(),
        );
        assert!(farmland.trees_in(BESIDE_ROAD).is_empty());
        assert!(farmland.vegetation_chunk_mesh(BESIDE_ROAD, 0).is_none());

        let no_map = world(&route, flat_terrain(100.0));
        assert!(no_map.trees_in(BESIDE_ROAD).is_empty());
    }

    #[test]
    fn trees_keep_off_the_road() {
        let world = forest_world(WorldSettings::default());
        let clearance = world.settings().tree_clearance_m;
        let mut near_road = 0;
        for y in -3..3 {
            for x in -1..1 {
                for tree in world.trees_in(ChunkId { x, y }) {
                    let position = [tree.base.east_m, tree.base.north_m];
                    if let Some(nearest) = world.road.nearest_within(position, 50.0) {
                        assert!(
                            nearest.distance_m >= clearance,
                            "a tree {} m from the road",
                            nearest.distance_m
                        );
                        near_road += 1;
                    }
                }
            }
        }
        assert!(
            near_road > 100,
            "the test looked at {near_road} trees near the road"
        );
    }

    #[test]
    fn trees_keep_off_the_roads_of_the_map_data() {
        use ekagen_geo::LocalPoint;
        use ekagen_osm_extract::{Coord, Line, LineKind, RoadClass};
        // A forest with a road through it, east to west, 400 m north of
        // the middle of the route.
        let route = straight_route(2000.0, 0.02);
        let projection = projection_of(&route);
        let mut map = map_of(vec![rectangle(
            &projection,
            AreaKind::Forest,
            1,
            [-2000.0, -2000.0, 2000.0, 2000.0],
        )]);
        let corner = |east_m: f64, north_m: f64| {
            let position = projection
                .to_latlon(LocalPoint { east_m, north_m })
                .expect("near the origin");
            Coord::from_degrees(position.lat_deg(), position.lon_deg())
        };
        map.lines = vec![Line {
            kind: LineKind::Road(RoadClass::Primary),
            id: 1,
            points: vec![corner(330.0, 400.0), corner(1000.0, 400.0)],
            bridge: false,
            tunnel: false,
            width_m: None,
        }];
        let world = World::new(
            &route,
            flat_terrain(100.0),
            Some(&map),
            WorldSettings::default(),
        );
        let trees = world.trees_in(ChunkId { x: 2, y: 1 });
        assert!(trees.len() > 1500, "{} trees", trees.len());
        // The road is 8 m wide: nothing within 5.5 m of its centre line,
        // and trees right up to that.
        let nearest = trees
            .iter()
            .map(|tree| (tree.base.north_m - 400.0).abs())
            .fold(f64::MAX, f64::min);
        assert!(
            (5.5..9.0).contains(&nearest),
            "the nearest tree is {nearest} m away"
        );
    }

    #[test]
    fn trees_stand_on_the_ground() {
        let world = forest_world(WorldSettings::default());
        for tree in world.trees_in(BESIDE_ROAD).iter().step_by(17) {
            let ground = world.ground_height_m(tree.base.east_m, tree.base.north_m);
            assert_eq!(tree.base.up_m, ground);
        }
    }

    #[test]
    fn placements_are_the_trees_of_the_mesh() {
        let world = forest_world(WorldSettings::default());
        let id = ChunkId { x: 2, y: 0 };
        for level in 0..TREE_DENSITIES.len() {
            let trees = world.trees_at_level(id, level);
            let (origin, placements) = world.vegetation_chunk_trees(id, level).unwrap();
            let (mesh_origin, _) = world.vegetation_chunk_mesh(id, level).unwrap();
            assert_eq!(origin, mesh_origin);
            assert_eq!(placements.len(), trees.len());
            for (placement, tree) in placements.iter().zip(&trees) {
                assert_eq!(placement.offset, tree.base.relative_to(origin));
                assert_eq!(placement.height_m, tree.height_m as f32);
                assert_eq!(placement.conifer, tree.conifer);
            }
        }
        // The numbers that choose the models are spread out.
        let (_, placements) = world.vegetation_chunk_trees(id, 0).unwrap();
        for models in [2u32, 11, 16] {
            let mut counts = vec![0usize; models as usize];
            for placement in &placements {
                counts[(placement.variant % models) as usize] += 1;
            }
            let expected = placements.len() / models as usize;
            assert!(
                counts
                    .iter()
                    .all(|&count| count > expected / 2 && count < expected * 2),
                "{counts:?}"
            );
        }
        assert!(
            world
                .vegetation_chunk_trees(ChunkId { x: 900, y: 900 }, 0)
                .is_none()
        );
    }

    #[test]
    fn the_simple_trees_take_their_colours_from_the_settings() {
        let colors = TreeColors {
            trunk: [1.0, 0.0, 0.0],
            conifer: [0.0, 1.0, 0.0],
            broadleaf: [0.0, 0.0, 1.0],
        };
        let world = forest_world(WorldSettings {
            tree_colors: colors,
            ..WorldSettings::default()
        });
        let (_, mesh) = world.vegetation_chunk_mesh(BESIDE_ROAD, 0).unwrap();
        // Every vertex is a shade of exactly one of the three colours.
        for color in &mesh.colors {
            let lit = color[..3].iter().filter(|&&value| value > 0.0).count();
            assert_eq!(lit, 1, "{color:?}");
        }
    }

    #[test]
    fn the_same_seed_gives_the_same_forest() {
        let first = forest_world(WorldSettings::default()).vegetation_chunk_mesh(BESIDE_ROAD, 0);
        let second = forest_world(WorldSettings::default()).vegetation_chunk_mesh(BESIDE_ROAD, 0);
        assert!(first.is_some());
        assert_eq!(first, second);
    }

    #[test]
    fn another_seed_gives_another_forest() {
        let one = forest_world(WorldSettings::default()).trees_in(BESIDE_ROAD);
        let other = forest_world(WorldSettings {
            seed: 12345,
            ..WorldSettings::default()
        })
        .trees_in(BESIDE_ROAD);
        assert_ne!(one, other);
        // About as many trees, in different places.
        let difference = one.len().abs_diff(other.len());
        assert!(
            difference < one.len() / 10,
            "{} vs {}",
            one.len(),
            other.len()
        );
    }

    #[test]
    fn a_tree_does_not_depend_on_the_chunk_it_is_generated_with() {
        // Trees close to the edge shared by two chunks: each belongs to
        // exactly one of them.
        let world = forest_world(WorldSettings::default());
        let west = world.trees_in(ChunkId { x: 1, y: 0 });
        let east = world.trees_in(ChunkId { x: 2, y: 0 });
        assert!(west.iter().all(|tree| tree.base.east_m < 640.0));
        assert!(east.iter().all(|tree| tree.base.east_m >= 640.0));
        // No gap and no doubling at the edge: the strip either side of it
        // is as dense as anywhere else.
        let near_edge = west.iter().filter(|tree| tree.base.east_m > 633.0).count()
            + east.iter().filter(|tree| tree.base.east_m < 647.0).count();
        assert!(
            (70..115).contains(&near_edge),
            "{near_edge} trees in the 14 m strip"
        );
    }

    #[test]
    fn distant_levels_draw_a_subset_of_the_nearer_ones() {
        let world = forest_world(WorldSettings::default());
        let id = ChunkId { x: 2, y: 0 };
        let all = world.trees_in(id);
        let drawn = |level: usize| -> Vec<Tree> {
            all.iter()
                .copied()
                .filter(|tree| tree.rank < TREE_DENSITIES[level])
                .collect()
        };
        let (near, mid, far) = (drawn(0), drawn(1), drawn(2));
        assert_eq!(near.len(), all.len());
        assert!(far.iter().all(|tree| mid.contains(tree)));
        assert!(mid.iter().all(|tree| near.contains(tree)));
        // Roughly the stated shares.
        let share = |part: &[Tree]| part.len() as f64 / all.len() as f64;
        assert!((share(&mid) - 0.4).abs() < 0.05, "{}", share(&mid));
        assert!((share(&far) - 0.15).abs() < 0.04, "{}", share(&far));

        let triangles = |level| {
            world
                .vegetation_chunk_mesh(id, level)
                .expect("the chunk has trees")
                .1
                .triangle_count()
        };
        assert!(triangles(0) > triangles(1) && triangles(1) > triangles(2));
    }

    #[test]
    fn the_share_of_conifers_follows_the_settings() {
        let share = |conifer_share: f64| {
            let world = forest_world(WorldSettings {
                conifer_share,
                ..WorldSettings::default()
            });
            let trees = world.trees_in(ChunkId { x: 2, y: 0 });
            trees.iter().filter(|tree| tree.conifer).count() as f64 / trees.len() as f64
        };
        assert_eq!(share(0.0), 0.0);
        assert_eq!(share(1.0), 1.0);
        assert!((share(0.5) - 0.5).abs() < 0.05);
    }

    #[test]
    fn tree_meshes_are_well_formed() {
        let world = forest_world(WorldSettings::default());
        let (origin, mesh) = world
            .vegetation_chunk_mesh(BESIDE_ROAD, 0)
            .expect("the chunk has trees");
        assert_eq!(mesh.positions.len(), mesh.normals.len());
        assert_eq!(mesh.positions.len(), mesh.colors.len());
        assert!(
            mesh.indices
                .iter()
                .all(|&index| (index as usize) < mesh.positions.len())
        );
        for normal in &mesh.normals {
            let length = normal.iter().map(|c| c * c).sum::<f32>().sqrt();
            assert!((length - 1.0).abs() < 1e-4);
        }
        // No triangle is degenerate.
        assert!(
            mesh.face_normals()
                .all(|n| n.iter().map(|c| c * c).sum::<f32>() > 1e-6)
        );
        // Everything is within the chunk, give or take a crown's width.
        for position in &mesh.positions {
            let east = origin.east_m + f64::from(position[0]);
            let north = origin.north_m - f64::from(position[2]);
            assert!((-6.0..326.0).contains(&east) && (-6.0..326.0).contains(&north));
        }
    }

    #[test]
    fn crowns_face_outwards() {
        // Seen from outside, every crown triangle must be wound
        // counter-clockwise, or it would be invisible.
        for conifer in [true, false] {
            let tree = Tree {
                base: WorldPoint {
                    east_m: 0.0,
                    north_m: 0.0,
                    up_m: 0.0,
                },
                height_m: 10.0,
                conifer,
                shade: 1.0,
                turn: 0.3,
                variant: 0,
                rank: 0.0,
            };
            let mut mesh = MeshData::default();
            add_tree(&mut mesh, &tree, tree.base, &TreeColors::default());
            for (triangle, normal) in mesh
                .indices
                .as_chunks::<3>()
                .0
                .iter()
                .zip(mesh.face_normals())
            {
                // The middle of the triangle, relative to the trunk's axis
                // at mid height.
                let mut centre = [0.0f32; 3];
                for &index in triangle {
                    for axis in 0..3 {
                        centre[axis] += mesh.positions[index as usize][axis] / 3.0;
                    }
                }
                centre[1] -= 5.0;
                let outward = normal[0] * centre[0] + normal[1] * centre[1] + normal[2] * centre[2];
                assert!(outward > 0.0, "conifer={conifer}: a triangle faces inwards");
            }
        }
    }
}
