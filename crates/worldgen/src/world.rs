//! The world as a whole: the road, the ground, and where the rider is.

use std::sync::Arc;

use ekagen_geo::{LatLon, LocalPoint, LocalProjection};
use ekagen_osm_extract::MapData;
use ekagen_route::Route;
use ekagen_terrain::ElevationSource;

use crate::buildings::{BuildingSettings, Buildings};
use crate::landcover::{Cover, CoverAt, Landcover};
use crate::rails::Rails;
use crate::road_index::RoadIndex;
use crate::side_roads::SideRoads;

/// The numbers that shape the world.
///
/// These are starting values, to be tuned by looking at real routes
/// (spec Q-19). The road width will come from the region profile and the
/// road type once those exist (spec 5.7).
#[derive(Debug, Clone, PartialEq)]
pub struct WorldSettings {
    /// The width of the road surface, in metres.
    pub road_width_m: f64,
    /// How far beyond the road's edge the ground stays level with the road,
    /// in metres.
    pub shoulder_m: f64,
    /// The distance over which the ground goes from road level to the real
    /// terrain, beyond the shoulder, in metres (spec 5.3).
    pub blend_m: f64,
    /// How far below the road surface the ground sits next to the road, in
    /// metres. Keeps the ground from poking through the road.
    pub road_clearance_m: f64,
    /// The spacing of the terrain grid, in metres.
    pub terrain_cell_m: f64,
    /// The number of grid cells along each side of a terrain chunk.
    pub terrain_chunk_cells: usize,
    /// The length of road in one road chunk, in metres.
    pub road_chunk_m: f64,
    /// The seed of everything random about the world. The same inputs and
    /// the same seed always give the same world (spec 5.6).
    pub seed: u64,
    /// The average distance between trees in a forest, in metres.
    pub tree_spacing_m: f64,
    /// The share of forest trees that are conifers, from 0 to 1. The rest
    /// are broadleaved. This will come from the region profile (spec 5.7).
    pub conifer_share: f64,
    /// How close to the road's centre line trees may stand, in metres.
    pub tree_clearance_m: f64,
    /// The colours of trees drawn as simple generated shapes.
    pub tree_colors: crate::vegetation::TreeColors,
    /// How buildings are made, and the parts to make them from.
    pub buildings: BuildingSettings,
}

impl Default for WorldSettings {
    fn default() -> Self {
        Self {
            road_width_m: 6.0,
            shoulder_m: 4.0,
            blend_m: 40.0,
            road_clearance_m: 0.15,
            terrain_cell_m: 10.0,
            terrain_chunk_cells: 32,
            road_chunk_m: 500.0,
            seed: 0,
            tree_spacing_m: 7.0,
            conifer_share: 0.5,
            tree_clearance_m: 6.0,
            tree_colors: crate::vegetation::TreeColors::default(),
            buildings: BuildingSettings::default(),
        }
    }
}

/// A position in the world: metres east and north of the world's origin,
/// and elevation in metres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WorldPoint {
    pub east_m: f64,
    pub north_m: f64,
    pub up_m: f64,
}

impl WorldPoint {
    /// The offset from `origin` to this point in render axes (x east, y up,
    /// z south), in single precision.
    ///
    /// The subtraction is done in double precision first, which is what
    /// keeps the result accurate far from the world's origin.
    pub fn relative_to(self, origin: WorldPoint) -> [f32; 3] {
        [
            (self.east_m - origin.east_m) as f32,
            (self.up_m - origin.up_m) as f32,
            -(self.north_m - origin.north_m) as f32,
        ]
    }
}

/// Where the rider is and which way the road goes there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// The point on the road surface, on the centre line.
    pub position: WorldPoint,
    /// The direction of travel as a unit vector in the plane:
    /// `[east, north]`.
    pub heading: [f64; 2],
}

/// How the ground is described at one point.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Ground {
    pub height_m: f64,
    /// 1 next to the road, falling to 0 where the terrain is untouched.
    pub road_influence: f64,
    /// What covers the ground here.
    pub cover: CoverAt,
}

/// The world along one route.
pub struct World {
    pub(crate) settings: WorldSettings,
    projection: LocalProjection,
    pub(crate) road: RoadIndex,
    /// The distance between consecutive road samples, in metres.
    spacing_m: f64,
    elevation: Arc<dyn ElevationSource>,
    /// Added to every terrain elevation, in metres. See
    /// [`World::terrain_offset_m`].
    terrain_offset_m: f64,
    /// Whether the elevation source has data anywhere along the route.
    has_terrain: bool,
    pub(crate) landcover: Landcover,
    pub(crate) buildings: Buildings,
    pub(crate) rails: Rails,
    pub(crate) side_roads: SideRoads,
}

impl World {
    /// Builds the world for `route` over the terrain given by `elevation`,
    /// covered as `map` says. Without map data the ground is plain.
    pub fn new(
        route: &Route,
        elevation: Arc<dyn ElevationSource>,
        map: Option<&MapData>,
        settings: WorldSettings,
    ) -> Self {
        let spacing_m = route.sample_spacing_m();
        let count = route.sample_count();
        // Put the origin in the middle of the route, to keep every part of
        // it as close to the origin as possible.
        let projection = LocalProjection::new(route.at(route.length_m() / 2.0).position);

        let mut points = Vec::with_capacity(count);
        let mut elevations_m = Vec::with_capacity(count);
        let mut differences_m = Vec::new();
        for index in 0..count {
            let sample = route.at(index as f64 * spacing_m);
            let local = projection.to_local(sample.position);
            points.push([local.east_m, local.north_m]);
            elevations_m.push(sample.elevation_m);
            // Compare the road with the terrain every 50 m or so.
            if index % 10 == 0
                && let Some(terrain_m) = elevation.elevation_m(sample.position)
            {
                differences_m.push(sample.elevation_m - terrain_m);
            }
        }
        let has_terrain = !differences_m.is_empty();
        let terrain_offset_m = median(&mut differences_m).unwrap_or(0.0);

        let chunk_size_m = settings.terrain_cell_m * settings.terrain_chunk_cells as f64;
        let buildings = map
            .map(|map| Buildings::new(map, &projection, chunk_size_m, &settings.buildings))
            .unwrap_or_default();

        let road = RoadIndex::new(points, elevations_m);
        let rails = map
            .map(|map| {
                Rails::new(
                    map,
                    &projection,
                    chunk_size_m,
                    settings.seed,
                    &road,
                    spacing_m,
                )
            })
            .unwrap_or_default();

        let side_roads = map
            .map(|map| SideRoads::new(map, &projection, chunk_size_m, &road))
            .unwrap_or_default();

        Self {
            side_roads,
            rails,
            buildings,
            settings,
            projection,
            road,
            spacing_m,
            elevation,
            terrain_offset_m,
            has_terrain,
            landcover: map
                .map(|map| Landcover::new(map, &projection))
                .unwrap_or_default(),
        }
    }

    /// Whether the world has any map data about what covers the ground.
    pub fn has_landcover(&self) -> bool {
        !self.landcover.is_empty()
    }

    /// What covers the ground at a point in the plane.
    pub fn cover_at(&self, east_m: f64, north_m: f64) -> Cover {
        self.landcover.at(east_m, north_m).cover
    }

    /// The settings the world was built with.
    pub fn settings(&self) -> &WorldSettings {
        &self.settings
    }

    /// The length of the road, in metres.
    pub fn length_m(&self) -> f64 {
        self.spacing_m * (self.road.points().len() - 1) as f64
    }

    /// Whether there is terrain data anywhere along the route. If not, the
    /// ground is shaped from the road alone (spec D-20).
    pub fn has_terrain(&self) -> bool {
        self.has_terrain
    }

    /// The amount added to every terrain elevation, in metres.
    ///
    /// Route files and elevation tiles often disagree by a constant: GPS
    /// devices and tiles measure height from different reference surfaces,
    /// and barometric devices drift. Left alone, the whole road would sit in
    /// a trench or on an embankment. So the terrain is shifted by the
    /// median difference between the road and the terrain along the route.
    /// The road itself is never moved: it must match the gradient the
    /// trainer follows.
    pub fn terrain_offset_m(&self) -> f64 {
        self.terrain_offset_m
    }

    /// The elevation at which the sea surface is drawn, in metres.
    pub fn sea_level_m(&self) -> f64 {
        self.terrain_offset_m
    }

    /// The geographic position of a point in the world's plane.
    pub fn to_latlon(&self, east_m: f64, north_m: f64) -> Option<LatLon> {
        self.projection.to_latlon(LocalPoint { east_m, north_m })
    }

    /// The rider's position and heading at `distance_m` along the road.
    /// Distances outside the road give its start or end.
    pub fn pose_at(&self, distance_m: f64) -> Pose {
        let points = self.road.points();
        let elevations = self.road.elevations_m();
        let last_segment = points.len() - 2;
        let scaled = if distance_m.is_finite() {
            distance_m.clamp(0.0, self.length_m()) / self.spacing_m
        } else {
            0.0
        };
        let index = (scaled.floor() as usize).min(last_segment);
        let t = (scaled - index as f64).clamp(0.0, 1.0);
        let (a, b) = (points[index], points[index + 1]);
        let along = [b[0] - a[0], b[1] - a[1]];
        let length = along[0].hypot(along[1]);
        let heading = if length > 0.0 {
            [along[0] / length, along[1] / length]
        } else {
            [0.0, 1.0]
        };
        Pose {
            position: WorldPoint {
                east_m: a[0] + along[0] * t,
                north_m: a[1] + along[1] * t,
                up_m: elevations[index] + (elevations[index + 1] - elevations[index]) * t,
            },
            heading,
        }
    }

    /// The terrain's elevation at a point in the plane, shifted to line up
    /// with the road, or `None` where there is no data.
    pub(crate) fn terrain_m(&self, east_m: f64, north_m: f64) -> Option<f64> {
        if !self.has_terrain {
            return None;
        }
        let position = self.to_latlon(east_m, north_m)?;
        Some(self.elevation.elevation_m(position)? + self.terrain_offset_m)
    }

    /// The height of the ground at a point in the plane.
    pub fn ground_height_m(&self, east_m: f64, north_m: f64) -> f64 {
        self.ground(east_m, north_m).height_m
    }

    pub(crate) fn ground(&self, east_m: f64, north_m: f64) -> Ground {
        let settings = &self.settings;
        let level_m = settings.road_width_m / 2.0 + settings.shoulder_m;
        let reach_m = level_m + settings.blend_m;
        let position = [east_m, north_m];
        let road = self.road.nearest_within(position, reach_m);
        let cover = self.landcover.at(east_m, north_m);

        match (self.terrain_m(east_m, north_m), road) {
            (Some(terrain_m), Some(road)) => {
                // 0 beside the road, 1 where the real terrain takes over.
                let t = smoothstep((road.distance_m - level_m) / settings.blend_m);
                let beside_road_m = road.elevation_m - settings.road_clearance_m;
                Ground {
                    height_m: beside_road_m + (terrain_m - beside_road_m) * t,
                    road_influence: 1.0 - t,
                    cover,
                }
            }
            (Some(terrain_m), None) => Ground {
                height_m: terrain_m,
                road_influence: 0.0,
                cover,
            },
            // No terrain data here: carry the road's height sideways
            // (spec 4.3).
            (None, road) => {
                let road = road.unwrap_or_else(|| self.road.nearest_anywhere(position));
                Ground {
                    height_m: road.elevation_m - settings.road_clearance_m,
                    road_influence: 1.0
                        - smoothstep((road.distance_m - level_m) / settings.blend_m),
                    cover,
                }
            }
        }
    }

    pub(crate) fn spacing_m(&self) -> f64 {
        self.spacing_m
    }
}

/// 0 for `t <= 0`, 1 for `t >= 1`, and a smooth S-curve in between.
fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The median of `values`, or `None` if there are none. Sorts in place.
fn median(values: &mut [f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use ekagen_route::{NormalizeSettings, RawPoint, RawRoute, RouteFormat};

    /// A straight route heading north from 38°N 140°E, about `length_m`
    /// long, climbing at `gradient` from 100 m.
    pub fn straight_route(length_m: f64, gradient: f64) -> Route {
        let count = (length_m / 10.0) as usize + 1;
        let points = (0..count)
            .map(|index| {
                let distance = index as f64 * 10.0;
                RawPoint {
                    position: LatLon::new(38.0 + distance / 111_000.0, 140.0)
                        .expect("valid coordinate"),
                    elevation_m: Some(100.0 + gradient * distance),
                }
            })
            .collect();
        let raw = RawRoute {
            format: RouteFormat::Gpx,
            name: None,
            points,
            elevation_from_terrain: false,
        };
        Route::from_raw(&raw, &NormalizeSettings::default()).expect("a rideable route")
    }

    /// Terrain that is `height_m` everywhere.
    pub fn flat_terrain(height_m: f64) -> Arc<dyn ElevationSource> {
        Arc::new(move |_: LatLon| Some(height_m))
    }

    pub fn world(route: &Route, elevation: Arc<dyn ElevationSource>) -> World {
        World::new(route, elevation, None, WorldSettings::default())
    }

    /// The projection a world built from `route` uses, for placing test
    /// map data in metres.
    pub fn projection_of(route: &Route) -> LocalProjection {
        LocalProjection::new(route.at(route.length_m() / 2.0).position)
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use ekagen_terrain::NoElevation;

    #[test]
    fn the_pose_follows_the_road() {
        let route = straight_route(2000.0, 0.05);
        let world = world(&route, flat_terrain(100.0));

        let start = world.pose_at(0.0);
        let later = world.pose_at(1000.0);

        // The route heads north and climbs 5%.
        assert!((later.position.north_m - start.position.north_m - 1000.0).abs() < 0.5);
        assert!((later.position.east_m - start.position.east_m).abs() < 0.01);
        assert!((later.position.up_m - start.position.up_m - 50.0).abs() < 0.1);
        assert!(later.heading[0].abs() < 1e-6);
        assert!((later.heading[1] - 1.0).abs() < 1e-9);
        assert!((world.length_m() - route.length_m()).abs() < 1e-6);
    }

    #[test]
    fn the_pose_matches_the_route_elevation_exactly() {
        // What the rider sees must match what the trainer is told.
        let route = straight_route(3000.0, 0.03);
        let world = world(&route, flat_terrain(0.0));
        for distance in [0.0, 2.5, 777.7, 1500.0, route.length_m()] {
            let seen = world.pose_at(distance).position.up_m;
            let felt = route.at(distance).elevation_m;
            assert!(
                (seen - felt).abs() < 1e-9,
                "at {distance}: {seen} vs {felt}"
            );
        }
    }

    #[test]
    fn poses_outside_the_road_are_clamped() {
        let route = straight_route(1000.0, 0.0);
        let world = world(&route, flat_terrain(100.0));
        assert_eq!(world.pose_at(-10.0), world.pose_at(0.0));
        assert_eq!(world.pose_at(1e9), world.pose_at(world.length_m()));
        assert_eq!(world.pose_at(f64::NAN), world.pose_at(0.0));
    }

    #[test]
    fn the_ground_meets_the_road_and_blends_into_the_terrain() {
        // A flat road at 100 m through terrain that is 30 m higher on
        // paper. The offset removes that constant, so use a slope instead:
        // terrain rising to the east.
        let route = straight_route(2000.0, 0.0);
        let slope: Arc<dyn ElevationSource> =
            Arc::new(|position: LatLon| Some(100.0 + (position.lon_deg() - 140.0) * 50_000.0));
        let world = world(&route, slope);
        let pose = world.pose_at(1000.0);
        let (east, north) = (pose.position.east_m, pose.position.north_m);
        let settings = WorldSettings::default();

        // Under the road and on the shoulder: just below the road surface.
        for offset in [0.0, 3.0, 6.5] {
            let height = world.ground_height_m(east + offset, north);
            assert!(
                (height - (100.0 - settings.road_clearance_m)).abs() < 1e-6,
                "at {offset} m: {height}"
            );
        }
        // Beyond the blend: the untouched terrain.
        let far = world.ground_height_m(east + 200.0, north);
        let terrain_there = world
            .terrain_m(east + 200.0, north)
            .expect("terrain everywhere");
        assert_eq!(far, terrain_there);
        assert!(far > 105.0, "the terrain rises to the east: {far}");
        // In between: between the two, and rising steadily.
        let near = world.ground_height_m(east + 15.0, north);
        let mid = world.ground_height_m(east + 30.0, north);
        assert!(near > 99.8 && near < mid && mid < far, "{near} {mid} {far}");
    }

    #[test]
    fn a_constant_difference_between_road_and_terrain_is_removed() {
        // The terrain data says 70 m where the route file says 100 m.
        let route = straight_route(2000.0, 0.0);
        let world = world(&route, flat_terrain(70.0));

        assert!((world.terrain_offset_m() - 30.0).abs() < 1e-6);
        assert!((world.sea_level_m() - 30.0).abs() < 1e-6);
        // Far from the road the ground is level with the road, not 30 m
        // below it.
        let pose = world.pose_at(1000.0);
        let far = world.ground_height_m(pose.position.east_m + 500.0, pose.position.north_m);
        assert!((far - 100.0).abs() < 1e-6, "{far}");
    }

    #[test]
    fn without_terrain_the_ground_extends_the_road_sideways() {
        let route = straight_route(2000.0, 0.05);
        let world = world(&route, Arc::new(NoElevation));
        assert!(!world.has_terrain());
        assert_eq!(world.terrain_offset_m(), 0.0);

        let pose = world.pose_at(1000.0);
        let clearance = WorldSettings::default().road_clearance_m;
        for offset in [0.0, 30.0, 300.0, 3000.0] {
            let height =
                world.ground_height_m(pose.position.east_m + offset, pose.position.north_m);
            assert!(
                (height - (pose.position.up_m - clearance)).abs() < 0.01,
                "at {offset} m: {height}"
            );
        }
    }

    #[test]
    fn terrain_with_holes_falls_back_to_the_road_there() {
        // Data only west of the road.
        let route = straight_route(2000.0, 0.0);
        let half: Arc<dyn ElevationSource> =
            Arc::new(|position: LatLon| (position.lon_deg() < 140.0005).then_some(100.0));
        let world = world(&route, half);
        assert!(world.has_terrain());
        let pose = world.pose_at(1000.0);
        let east = world.ground_height_m(pose.position.east_m + 400.0, pose.position.north_m);
        assert!((east - (100.0 - 0.15)).abs() < 0.01, "{east}");
    }

    #[test]
    fn the_median_ignores_outliers() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3.0]), Some(3.0));
        assert_eq!(median(&mut [1.0, 100.0, 2.0]), Some(2.0));
        assert_eq!(median(&mut [4.0, 1.0, 2.0, 3.0]), Some(2.5));
    }
}
