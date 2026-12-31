//! What covers the ground: forest, farmland, water and so on.

use std::collections::HashMap;

use ekagen_geo::LocalProjection;
use ekagen_osm_extract::{AreaKind, MapData};

/// What covers the ground at a point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Cover {
    /// Nothing is mapped here.
    Unknown,
    Forest,
    Farmland,
    Orchard,
    Vineyard,
    Grass,
    Scrub,
    Sand,
    Rock,
    Wetland,
    Glacier,
    Water,
    Residential,
    Commercial,
    Industrial,
}

impl Cover {
    fn from_area(kind: AreaKind) -> Option<Self> {
        Some(match kind {
            AreaKind::Forest => Self::Forest,
            AreaKind::Farmland => Self::Farmland,
            AreaKind::Orchard => Self::Orchard,
            AreaKind::Vineyard => Self::Vineyard,
            AreaKind::Grass => Self::Grass,
            AreaKind::Scrub => Self::Scrub,
            AreaKind::Sand => Self::Sand,
            AreaKind::Rock => Self::Rock,
            AreaKind::Wetland => Self::Wetland,
            AreaKind::Glacier => Self::Glacier,
            AreaKind::Water => Self::Water,
            AreaKind::Residential => Self::Residential,
            AreaKind::Commercial => Self::Commercial,
            AreaKind::Industrial => Self::Industrial,
            // Buildings are objects standing on the ground, not ground.
            AreaKind::Building => return None,
        })
    }

    /// Which cover wins where mapped areas overlap. Specific things beat
    /// general zones: a pond in a wood in a residential area is water.
    fn priority(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Residential => 1,
            Self::Commercial | Self::Industrial => 2,
            Self::Farmland | Self::Grass => 4,
            Self::Scrub | Self::Sand | Self::Rock | Self::Wetland => 5,
            Self::Orchard | Self::Vineyard => 6,
            Self::Forest => 7,
            Self::Glacier => 8,
            Self::Water => 9,
        }
    }
}

/// The size of the lookup grid's cells, in metres.
const CELL_M: f64 = 256.0;

struct Patch {
    cover: Cover,
    /// The OpenStreetMap identifier, to break ties and to vary the look of
    /// one field from the next.
    id: i64,
    /// Outer rings and holes together; a point is inside if it is inside an
    /// odd number of them. Positions are in the world plane: [east, north].
    rings: Vec<Vec<[f64; 2]>>,
    /// West, south, east, north.
    bounds: [f64; 4],
}

impl Patch {
    fn contains(&self, point: [f64; 2]) -> bool {
        let [west, south, east, north] = self.bounds;
        if point[0] < west || point[0] > east || point[1] < south || point[1] > north {
            return false;
        }
        let mut inside = false;
        for ring in &self.rings {
            let mut previous = match ring.last() {
                Some(last) => *last,
                None => continue,
            };
            for &current in ring {
                if (current[1] > point[1]) != (previous[1] > point[1]) {
                    let x = previous[0]
                        + (point[1] - previous[1]) / (current[1] - previous[1])
                            * (current[0] - previous[0]);
                    if point[0] < x {
                        inside = !inside;
                    }
                }
                previous = current;
            }
        }
        inside
    }
}

/// The ground cover along a route, ready for lookups by position.
#[derive(Default)]
pub(crate) struct Landcover {
    patches: Vec<Patch>,
    /// Patch indices by grid cell. Used for lookups only; results never
    /// depend on the map's iteration order.
    cells: HashMap<(i32, i32), Vec<u32>>,
}

/// The cover at a point, and the identifier of the area it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CoverAt {
    pub cover: Cover,
    pub id: i64,
}

impl Landcover {
    /// Builds the lookup from map data, placing it in the world plane.
    pub fn new(map: &MapData, projection: &LocalProjection) -> Self {
        let mut patches = Vec::new();
        for area in &map.areas {
            let Some(cover) = Cover::from_area(area.kind) else {
                continue;
            };
            let rings: Vec<Vec<[f64; 2]>> = area
                .outer
                .iter()
                .chain(&area.inner)
                .map(|ring| {
                    ring.iter()
                        .filter_map(|coord| coord.to_latlon())
                        .map(|position| {
                            let local = projection.to_local(position);
                            [local.east_m, local.north_m]
                        })
                        .collect::<Vec<_>>()
                })
                .filter(|ring: &Vec<[f64; 2]>| ring.len() >= 3)
                .collect();
            let mut bounds = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
            for point in rings.iter().flatten() {
                bounds[0] = bounds[0].min(point[0]);
                bounds[1] = bounds[1].min(point[1]);
                bounds[2] = bounds[2].max(point[0]);
                bounds[3] = bounds[3].max(point[1]);
            }
            if rings.is_empty() {
                continue;
            }
            patches.push(Patch {
                cover,
                id: area.id,
                rings,
                bounds,
            });
        }

        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (index, patch) in patches.iter().enumerate() {
            let [west, south, east, north] = patch.bounds;
            let (x0, y0) = cell_of([west, south]);
            let (x1, y1) = cell_of([east, north]);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    cells.entry((x, y)).or_default().push(index as u32);
                }
            }
        }
        Self { patches, cells }
    }

    /// Whether anything is mapped at all.
    pub fn is_empty(&self) -> bool {
        self.patches.is_empty()
    }

    /// The cover at a point in the world plane.
    pub fn at(&self, east_m: f64, north_m: f64) -> CoverAt {
        let point = [east_m, north_m];
        let unknown = CoverAt {
            cover: Cover::Unknown,
            id: 0,
        };
        let Some(candidates) = self.cells.get(&cell_of(point)) else {
            return unknown;
        };
        candidates
            .iter()
            .map(|&index| &self.patches[index as usize])
            .filter(|patch| patch.contains(point))
            .map(|patch| CoverAt {
                cover: patch.cover,
                id: patch.id,
            })
            // The highest priority wins; among equals, the lowest
            // identifier, so that the answer is always the same.
            .max_by(|a, b| {
                a.cover
                    .priority()
                    .cmp(&b.cover.priority())
                    .then(b.id.cmp(&a.id))
            })
            .unwrap_or(unknown)
    }
}

fn cell_of(point: [f64; 2]) -> (i32, i32) {
    (
        (point[0] / CELL_M).floor() as i32,
        (point[1] / CELL_M).floor() as i32,
    )
}

#[cfg(test)]
pub(crate) mod test_support {
    use ekagen_geo::{LatLon, LocalPoint, LocalProjection};
    use ekagen_osm_extract::{Area, AreaKind, Coord, MapData};

    /// A rectangular area given in metres east and north of `projection`'s
    /// origin: `[west, south, east, north]`.
    pub fn rectangle(
        projection: &LocalProjection,
        kind: AreaKind,
        id: i64,
        bounds: [f64; 4],
    ) -> Area {
        let corner = |east_m: f64, north_m: f64| {
            let position: LatLon = projection
                .to_latlon(LocalPoint { east_m, north_m })
                .expect("near the origin");
            Coord::from_degrees(position.lat_deg(), position.lon_deg())
        };
        let [west, south, east, north] = bounds;
        let ring = vec![
            corner(west, south),
            corner(east, south),
            corner(east, north),
            corner(west, north),
            corner(west, south),
        ];
        Area {
            kind,
            id,
            outer: vec![ring],
            inner: Vec::new(),
            building: None,
        }
    }

    pub fn map_of(areas: Vec<Area>) -> MapData {
        MapData {
            areas,
            ..MapData::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use ekagen_geo::LatLon;

    fn projection() -> LocalProjection {
        LocalProjection::new(LatLon::new(38.0, 140.0).expect("valid coordinate"))
    }

    fn cover(landcover: &Landcover, east: f64, north: f64) -> Cover {
        landcover.at(east, north).cover
    }

    #[test]
    fn finds_the_area_a_point_is_in() {
        let projection = projection();
        let map = map_of(vec![
            rectangle(
                &projection,
                AreaKind::Forest,
                1,
                [100.0, 100.0, 600.0, 400.0],
            ),
            rectangle(
                &projection,
                AreaKind::Farmland,
                2,
                [-500.0, -300.0, -100.0, 0.0],
            ),
        ]);
        let landcover = Landcover::new(&map, &projection);

        assert_eq!(cover(&landcover, 300.0, 200.0), Cover::Forest);
        assert_eq!(landcover.at(300.0, 200.0).id, 1);
        assert_eq!(cover(&landcover, -300.0, -100.0), Cover::Farmland);
        assert_eq!(cover(&landcover, 0.0, 0.0), Cover::Unknown);
        assert_eq!(cover(&landcover, 601.0, 200.0), Cover::Unknown);
        assert_eq!(cover(&landcover, 5000.0, 5000.0), Cover::Unknown);
    }

    #[test]
    fn specific_cover_beats_general_zones_where_they_overlap() {
        let projection = projection();
        let map = map_of(vec![
            rectangle(
                &projection,
                AreaKind::Residential,
                1,
                [0.0, 0.0, 1000.0, 1000.0],
            ),
            rectangle(
                &projection,
                AreaKind::Forest,
                2,
                [200.0, 200.0, 800.0, 800.0],
            ),
            rectangle(
                &projection,
                AreaKind::Water,
                3,
                [400.0, 400.0, 600.0, 600.0],
            ),
        ]);
        let landcover = Landcover::new(&map, &projection);

        assert_eq!(cover(&landcover, 100.0, 100.0), Cover::Residential);
        assert_eq!(cover(&landcover, 300.0, 300.0), Cover::Forest);
        assert_eq!(cover(&landcover, 500.0, 500.0), Cover::Water);
    }

    #[test]
    fn holes_are_not_part_of_an_area() {
        let projection = projection();
        let mut lake = rectangle(&projection, AreaKind::Water, 1, [0.0, 0.0, 900.0, 900.0]);
        let island = rectangle(
            &projection,
            AreaKind::Water,
            0,
            [300.0, 300.0, 600.0, 600.0],
        );
        lake.inner = island.outer;
        let landcover = Landcover::new(&map_of(vec![lake]), &projection);

        assert_eq!(cover(&landcover, 100.0, 100.0), Cover::Water);
        assert_eq!(cover(&landcover, 450.0, 450.0), Cover::Unknown);
    }

    #[test]
    fn overlapping_areas_of_equal_rank_give_the_same_answer_every_time() {
        let projection = projection();
        let a = rectangle(&projection, AreaKind::Farmland, 7, [0.0, 0.0, 500.0, 500.0]);
        let b = rectangle(&projection, AreaKind::Grass, 3, [0.0, 0.0, 500.0, 500.0]);
        let one = Landcover::new(&map_of(vec![a.clone(), b.clone()]), &projection);
        let other = Landcover::new(&map_of(vec![b, a]), &projection);

        // The lower identifier wins, whichever order the areas came in.
        assert_eq!(one.at(250.0, 250.0).id, 3);
        assert_eq!(other.at(250.0, 250.0).id, 3);
    }

    #[test]
    fn buildings_are_not_ground_cover() {
        let projection = projection();
        let map = map_of(vec![rectangle(
            &projection,
            AreaKind::Building,
            1,
            [0.0, 0.0, 20.0, 20.0],
        )]);
        let landcover = Landcover::new(&map, &projection);
        assert!(landcover.is_empty());
        assert_eq!(cover(&landcover, 10.0, 10.0), Cover::Unknown);
    }

    #[test]
    fn large_areas_are_found_far_from_their_corners() {
        let projection = projection();
        let map = map_of(vec![rectangle(
            &projection,
            AreaKind::Forest,
            1,
            [-5000.0, -5000.0, 5000.0, 5000.0],
        )]);
        let landcover = Landcover::new(&map, &projection);
        for (east, north) in [(0.0, 0.0), (-4900.0, 4900.0), (1234.0, -3210.0)] {
            assert_eq!(cover(&landcover, east, north), Cover::Forest);
        }
        assert_eq!(cover(&landcover, 5100.0, 0.0), Cover::Unknown);
    }
}
