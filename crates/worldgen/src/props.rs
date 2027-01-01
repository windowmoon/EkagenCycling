//! Things that stand about in the world for the fun of it: boats on the
//! water for a start (spec D-57).
//!
//! Where they are is decided the way trees are: the plane is divided into
//! cells numbered across the whole world, and a fixed random number of the
//! world's seed and the cell says whether something is there, what, and
//! which way it faces (spec 5.6). The application draws them with models
//! of the part set.

use crate::hash::{hash, unit};
use crate::landcover::Cover;
use crate::terrain::ChunkId;
use crate::world::{World, WorldPoint};

/// What a prop is. The application has one or more models for each kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PropKind {
    Boat,
    Ship,
    /// The engine at the head of a train of wagons.
    Locomotive,
    /// A wagon or carriage pulled by a locomotive.
    Wagon,
    /// The leading car of a set of railcars. Its `variant` is twice the
    /// number of its set.
    RailcarHead,
    /// A car that follows the leading car of a set of railcars. Its
    /// `variant` is twice the number of its set, plus which of the set's
    /// two following cars it is.
    Railcar,
    /// A tram, which runs alone.
    Tram,
}

/// Where to draw one prop.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PropPlacement {
    pub kind: PropKind,
    /// Where the prop stands or floats, relative to the origin returned
    /// with the placements, in render axes (x east, y up, z south).
    pub offset: [f32; 3],
    /// The turn about the vertical axis, in radians.
    pub yaw: f32,
    /// A random number for choosing among the models of the kind.
    pub variant: u32,
}

/// How one kind of prop is scattered.
struct Scatter {
    kind: PropKind,
    /// The size of the cells, in metres: at most one prop per cell.
    cell_m: f64,
    /// The chance that a cell with room has a prop.
    chance: f64,
    /// How far from the prop the water of a lake or a river must reach,
    /// in metres.
    room_m: f64,
    /// How far from the prop the sea must reach, in metres, and how deep
    /// it must be all the way. The shore in the elevation data is coarse,
    /// and a boat in the shallows looks stranded from the road.
    sea_room_m: f64,
    sea_depth_m: f64,
    /// Whether the prop also floats on lakes and rivers, or only on the
    /// sea.
    inland: bool,
    salt: u64,
}

const SCATTERS: [Scatter; 2] = [
    Scatter {
        kind: PropKind::Boat,
        cell_m: 70.0,
        chance: 0.2,
        room_m: 7.0,
        sea_room_m: 30.0,
        sea_depth_m: 2.0,
        inland: true,
        salt: 40,
    },
    Scatter {
        kind: PropKind::Ship,
        cell_m: 320.0,
        chance: 0.35,
        room_m: 50.0,
        sea_room_m: 100.0,
        sea_depth_m: 5.0,
        inland: false,
        salt: 50,
    },
];

/// Added to a scatter's salt for its different uses of random numbers.
const SALT_CHANCE: u64 = 0;
const SALT_EAST: u64 = 1;
const SALT_NORTH: u64 = 2;
const SALT_YAW: u64 = 3;
const SALT_VARIANT: u64 = 4;

/// How far below the water's surface a floating prop's origin sits, in
/// metres. The models have their keel at the origin.
const DRAUGHT_M: f64 = 0.4;

/// How far props keep from the road's centre line, in metres, beyond the
/// room they need: bridges cross water.
const ROAD_MARGIN_M: f64 = 15.0;

impl World {
    /// The props in a terrain chunk, in a fixed order, or `None` if there
    /// are none.
    pub fn prop_chunk(&self, id: ChunkId) -> Option<(WorldPoint, Vec<PropPlacement>)> {
        let seed = self.settings.seed;
        let size = self.terrain_chunk_size_m();
        let (west, south) = (f64::from(id.x) * size, f64::from(id.y) * size);
        let origin = self.scenery_origin(id);

        // Trains stand where the railways are.
        let mut placements = self.train_cars_in(id, origin);
        // Water is known from the map data or from terrain below the sea.
        let water_known = !self.landcover.is_empty() || self.has_terrain();
        let scatters: &[Scatter] = if water_known { &SCATTERS } else { &[] };
        for scatter in scatters {
            let cell = scatter.cell_m;
            let first_column = (west / cell).floor() as i64;
            let last_column = ((west + size) / cell).ceil() as i64;
            let first_row = (south / cell).floor() as i64;
            let last_row = ((south + size) / cell).ceil() as i64;
            for row in first_row..last_row {
                for column in first_column..last_column {
                    let random = |salt: u64| unit(hash(seed, column, row, scatter.salt + salt));
                    if random(SALT_CHANCE) >= scatter.chance {
                        continue;
                    }
                    let east_m = (column as f64 + random(SALT_EAST)) * cell;
                    let north_m = (row as f64 + random(SALT_NORTH)) * cell;
                    // A cell on the chunk's edge belongs to the chunk its
                    // prop is in.
                    if east_m < west
                        || east_m >= west + size
                        || north_m < south
                        || north_m >= south + size
                    {
                        continue;
                    }
                    let Some(surface_m) = self.water_surface_m(east_m, north_m, scatter) else {
                        continue;
                    };
                    if self
                        .road
                        .nearest_within([east_m, north_m], scatter.room_m + ROAD_MARGIN_M)
                        .is_some()
                    {
                        continue;
                    }
                    let place = WorldPoint {
                        east_m,
                        north_m,
                        up_m: surface_m - DRAUGHT_M,
                    };
                    placements.push(PropPlacement {
                        kind: scatter.kind,
                        offset: place.relative_to(origin),
                        yaw: (std::f64::consts::TAU * random(SALT_YAW)) as f32,
                        variant: (hash(seed, column, row, scatter.salt + SALT_VARIANT) >> 32)
                            as u32,
                    });
                }
            }
        }
        (!placements.is_empty()).then_some((origin, placements))
    }

    /// The height of the water's surface at a point, if there is water
    /// there and for `scatter.room_m` around it: the sea, or for props
    /// that float inland, a lake or a river of the map data.
    fn water_surface_m(&self, east_m: f64, north_m: f64, scatter: &Scatter) -> Option<f64> {
        // Points to look at around the prop: the middle, and two rings.
        let around = |room: f64| {
            let mut points = vec![[0.0, 0.0]];
            for (share, count) in [(0.5, 6), (1.0, 12)] {
                for step in 0..count {
                    let angle = std::f64::consts::TAU * f64::from(step) / f64::from(count);
                    points.push([room * share * angle.cos(), room * share * angle.sin()]);
                }
            }
            points
        };
        // The sea: ground well below sea level everywhere around. The
        // ground, not the raw terrain: near the road the ground is raised
        // to meet it.
        let sea_m = self.sea_level_m();
        let at_sea = self.has_terrain()
            && around(scatter.sea_room_m).iter().all(|offset| {
                self.terrain_m(east_m + offset[0], north_m + offset[1])
                    .is_some()
                    && self.ground_height_m(east_m + offset[0], north_m + offset[1])
                        < sea_m - scatter.sea_depth_m
            });
        if at_sea {
            return Some(sea_m);
        }
        let on_a_lake = scatter.inland
            && around(scatter.room_m).iter().all(|offset| {
                self.landcover
                    .at(east_m + offset[0], north_m + offset[1])
                    .cover
                    == Cover::Water
            });
        // Lakes are drawn on the ground, so that is where their surface is.
        on_a_lake.then(|| self.ground_height_m(east_m, north_m))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::landcover::test_support::{map_of, rectangle};
    use crate::world::WorldSettings;
    use crate::world::test_support::*;
    use ekagen_geo::LatLon;
    use ekagen_osm_extract::AreaKind;
    use ekagen_terrain::ElevationSource;
    use std::sync::Arc;

    /// A world whose road runs north along east = 0, with a lake from
    /// 100 m to 900 m east of it.
    fn lake_world(seed: u64) -> World {
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let map = map_of(vec![rectangle(
            &projection,
            AreaKind::Water,
            1,
            [100.0, -1000.0, 900.0, 1000.0],
        )]);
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

    fn all_props(world: &World) -> Vec<(ChunkId, WorldPoint, PropPlacement)> {
        let mut props = Vec::new();
        for y in -4..4 {
            for x in -2..5 {
                let id = ChunkId { x, y };
                if let Some((origin, placements)) = world.prop_chunk(id) {
                    props.extend(
                        placements
                            .into_iter()
                            .map(|placement| (id, origin, placement)),
                    );
                }
            }
        }
        props
    }

    #[test]
    fn boats_float_on_lakes_and_nowhere_else() {
        let world = lake_world(1);
        let props = all_props(&world);
        // 800 m × 2000 m of lake in 70 m cells, a fifth of them with a
        // boat: about 65.
        assert!((35..110).contains(&props.len()), "{} props", props.len());
        for (id, origin, placement) in &props {
            // No ships on a lake.
            assert_eq!(placement.kind, PropKind::Boat);
            let east_m = origin.east_m + f64::from(placement.offset[0]);
            let north_m = origin.north_m - f64::from(placement.offset[2]);
            assert!(
                (107.0..893.0).contains(&east_m),
                "a boat at {east_m} m east"
            );
            assert!((-993.0..993.0).contains(&north_m));
            assert_eq!(world.terrain_chunk_at(east_m, north_m), *id);
            // Afloat: a little below the surface.
            let up_m = origin.up_m + f64::from(placement.offset[1]);
            let surface_m = world.ground_height_m(east_m, north_m);
            assert!((up_m - (surface_m - DRAUGHT_M)).abs() < 0.01);
        }
        // They do not all point the same way or use the same model.
        let headings: std::collections::BTreeSet<i32> = props
            .iter()
            .map(|(_, _, placement)| (placement.yaw * 10.0) as i32)
            .collect();
        assert!(headings.len() > 20);
        let models: std::collections::BTreeSet<u32> = props
            .iter()
            .map(|(_, _, placement)| placement.variant % 25)
            .collect();
        assert!(models.len() > 10, "{} of 25 models", models.len());
    }

    #[test]
    fn the_seed_decides_where_the_boats_are() {
        assert_eq!(all_props(&lake_world(1)), all_props(&lake_world(1)));
        let (one, other) = (all_props(&lake_world(1)), all_props(&lake_world(2)));
        assert_ne!(one, other);
        assert!(one.len().abs_diff(other.len()) < one.len() / 2);
    }

    #[test]
    fn ships_sail_the_sea_and_boats_too() {
        // The road is on land at 20 m; from 500 m east of it the sea bed
        // is 30 m down.
        let route = straight_route(2000.0, 0.0);
        let terrain: Arc<dyn ElevationSource> = Arc::new(|position: LatLon| {
            Some(if position.lon_deg() > 140.0057 {
                -30.0
            } else {
                100.0
            })
        });
        let world = World::new(&route, terrain, None, WorldSettings::default());
        // The road is at 100 m like the land, so sea level is 0.
        assert!(world.sea_level_m().abs() < 0.01);
        let mut props = Vec::new();
        for y in -4..4 {
            for x in -2..12 {
                if let Some((origin, placements)) = world.prop_chunk(ChunkId { x, y }) {
                    props.extend(placements.into_iter().map(|placement| (origin, placement)));
                }
            }
        }
        let count = |kind: PropKind| props.iter().filter(|(_, p)| p.kind == kind).count();
        assert!(
            count(PropKind::Ship) >= 5,
            "{} ships",
            count(PropKind::Ship)
        );
        assert!(count(PropKind::Boat) > count(PropKind::Ship));
        for (origin, placement) in &props {
            let east_m = origin.east_m + f64::from(placement.offset[0]);
            // Well off the shore, which is 500 m east of the road.
            let room = if placement.kind == PropKind::Ship {
                100.0
            } else {
                30.0
            };
            assert!(
                east_m > 500.0 + room - 1.0,
                "{east_m} m east is too near the shore"
            );
            let up_m = origin.up_m + f64::from(placement.offset[1]);
            assert!((up_m + DRAUGHT_M).abs() < 0.01, "at {up_m} m");
        }
    }

    #[test]
    fn nothing_floats_on_dry_land_or_without_data() {
        let route = straight_route(2000.0, 0.0);
        let dry = world(&route, flat_terrain(100.0));
        assert!(all_props(&dry).is_empty());
        let nothing = world(&route, Arc::new(ekagen_terrain::NoElevation));
        assert!(all_props(&nothing).is_empty());
    }

    #[test]
    fn boats_keep_clear_of_the_road() {
        // A lake right across the road, as under a bridge.
        let route = straight_route(2000.0, 0.0);
        let projection = projection_of(&route);
        let map = map_of(vec![rectangle(
            &projection,
            AreaKind::Water,
            1,
            [-500.0, -500.0, 500.0, 500.0],
        )]);
        let world = World::new(
            &route,
            flat_terrain(100.0),
            Some(&map),
            WorldSettings::default(),
        );
        let props = all_props(&world);
        assert!(props.len() > 12);
        for (_, origin, placement) in &props {
            let east_m = origin.east_m + f64::from(placement.offset[0]);
            assert!(
                east_m.abs() >= 22.0 - 0.01,
                "a boat {east_m} m from the road"
            );
        }
    }
}
