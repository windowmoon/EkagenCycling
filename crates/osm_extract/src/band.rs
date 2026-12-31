//! The strip of land along a route that map data is kept for.

use std::collections::{BTreeMap, HashSet};

use ekagen_geo::{LatLon, distance_m, interpolate, lon_delta_deg};

use crate::model::Coord;

/// The size of the cells the strip is recorded in, in degrees of latitude:
/// about 110 m.
const CELL_DEG: f64 = 0.001;

/// How far beyond the strip's box a large area's outline is looked for, in
/// metres. See [`Band::window_contains`].
const WINDOW_MARGIN_M: f64 = 50_000.0;

/// The strip of land along a route, in two widths.
///
/// Land use is wanted as far as the terrain is drawn, because a forested
/// hillside is visible from a long way off. Buildings, minor roads and
/// single trees only matter close to the road. So the strip has a wide part
/// and a near part (spec 4.2, 4.5.1).
///
/// Membership is recorded on a grid of cells about 110 m across, so the
/// edges of the strip are that coarse. The strip errs on the side of
/// keeping too much.
#[derive(Debug, Clone, PartialEq)]
pub struct Band {
    wide: HashSet<(i32, i32)>,
    near: HashSet<(i32, i32)>,
    /// The cells of the wide part again, by row: for each row of latitude,
    /// the columns, sorted. Used to test whether an area covers the strip.
    rows: BTreeMap<i32, Vec<i32>>,
    /// The longitude all longitude offsets are measured from.
    reference_lon: f64,
    /// South, west, north, east of the wide part, in degrees. `west` may be
    /// greater than `east` if the strip crosses the 180° meridian.
    bounds: [f64; 4],
}

impl Band {
    /// The strip within `wide_m` metres of the line through `route`, with
    /// the part within `near_m` metres marked as near.
    ///
    /// # Panics
    ///
    /// Panics if `route` is empty.
    pub fn new(route: &[LatLon], near_m: f64, wide_m: f64) -> Self {
        assert!(!route.is_empty(), "a band needs a route");
        let mut wide = HashSet::new();
        let mut near = HashSet::new();
        let mut mark = |position: LatLon| {
            mark_around(&mut wide, position, wide_m);
            mark_around(&mut near, position, near_m.min(wide_m));
        };
        // Mark around points no more than 50 m apart, so that no cell
        // between two distant route points is missed.
        mark(route[0]);
        for pair in route.windows(2) {
            let steps = (distance_m(pair[0], pair[1]) / 50.0).ceil().max(1.0) as usize;
            for step in 1..=steps {
                mark(interpolate(pair[0], pair[1], step as f64 / steps as f64));
            }
        }

        let (mut south, mut north) = (f64::MAX, f64::MIN);
        for &(lat_cell, _) in &wide {
            south = south.min(f64::from(lat_cell) * CELL_DEG);
            north = north.max(f64::from(lat_cell + 1) * CELL_DEG);
        }
        // Longitudes relative to the first route point, so that a strip
        // across the 180° meridian has sensible bounds.
        let reference = route[0].lon_deg();
        let (mut west, mut east) = (f64::MAX, f64::MIN);
        for &(_, lon_cell) in &wide {
            let offset = lon_delta_deg(reference, f64::from(lon_cell) * CELL_DEG);
            west = west.min(offset);
            east = east.max(offset + CELL_DEG);
        }
        let mut rows: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
        for &(lat_cell, lon_cell) in &wide {
            rows.entry(lat_cell).or_default().push(lon_cell);
        }
        for columns in rows.values_mut() {
            columns.sort_unstable();
        }
        Self {
            wide,
            near,
            rows,
            reference_lon: reference,
            bounds: [south, reference + west, north, reference + east],
        }
    }

    /// Whether a position is in the strip.
    pub fn contains(&self, lat_deg: f64, lon_deg: f64) -> bool {
        self.wide.contains(&cell_of(lat_deg, lon_deg))
    }

    /// Whether a position is in the near part of the strip.
    pub fn contains_near(&self, lat_deg: f64, lon_deg: f64) -> bool {
        self.near.contains(&cell_of(lat_deg, lon_deg))
    }

    /// Whether a position is in the window: the box around the strip,
    /// widened by 50 km on every side.
    ///
    /// An area can cover part of the strip without having a single corner
    /// inside it: a road through the middle of a large forest, for example.
    /// To find such areas, the extraction also looks at every area with a
    /// corner in this window, and then tests it properly with
    /// [`covers_part_of`](Self::covers_part_of). An area that surrounds the
    /// strip with all of its outline more than 50 km away is missed; so is
    /// one whose outline crosses the strip in a sliver thinner than a cell.
    pub fn window_contains(&self, lat_deg: f64, lon_deg: f64) -> bool {
        let [south, west, north, east] = self.bounds;
        let lat_margin = WINDOW_MARGIN_M / 110_574.0;
        let widest_lat = south.abs().max(north.abs()).min(89.0);
        let lon_margin = WINDOW_MARGIN_M / (111_320.0 * widest_lat.to_radians().cos());
        let lon = self.reference_lon + lon_delta_deg(self.reference_lon, lon_deg);
        lat_deg >= south - lat_margin
            && lat_deg <= north + lat_margin
            && lon >= west - lon_margin
            && lon <= east + lon_margin
    }

    /// Whether the area enclosed by `rings` covers the centre of at least
    /// one cell of the strip.
    ///
    /// `rings` are closed rings taken together with the even-odd rule, so
    /// holes may be included.
    pub fn covers_part_of(&self, rings: &[Vec<Coord>]) -> bool {
        // Ring corners as (latitude, longitude continuous from the
        // reference), in degrees.
        let rings: Vec<Vec<[f64; 2]>> = rings
            .iter()
            .map(|ring| {
                ring.iter()
                    .map(|coord| {
                        [
                            coord.lat_deg(),
                            self.reference_lon + lon_delta_deg(self.reference_lon, coord.lon_deg()),
                        ]
                    })
                    .collect()
            })
            .collect();
        let (mut south, mut north) = (f64::MAX, f64::MIN);
        for point in rings.iter().flatten() {
            south = south.min(point[0]);
            north = north.max(point[0]);
        }
        if south > north {
            return false;
        }
        let first_row = (south / CELL_DEG).floor() as i32;
        let last_row = (north / CELL_DEG).floor() as i32;
        let mut crossings = Vec::new();
        for (&row, columns) in self.rows.range(first_row..=last_row) {
            // Where the line through the middle of this row of cells
            // crosses the rings.
            let lat = (f64::from(row) + 0.5) * CELL_DEG;
            crossings.clear();
            for ring in &rings {
                for pair in ring.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if (a[0] > lat) != (b[0] > lat) {
                        crossings.push(a[1] + (lat - a[0]) / (b[0] - a[0]) * (b[1] - a[1]));
                    }
                }
            }
            crossings.sort_by(f64::total_cmp);
            // Between each pair of crossings the line is inside the area.
            for span in crossings.as_chunks::<2>().0 {
                let covered = columns.iter().any(|&column| {
                    let cell_lon = (f64::from(column) + 0.5) * CELL_DEG;
                    let lon = self.reference_lon + lon_delta_deg(self.reference_lon, cell_lon);
                    lon >= span[0] && lon <= span[1]
                });
                if covered {
                    return true;
                }
            }
        }
        false
    }

    /// The box around the strip: south, west, north, east, in degrees.
    /// `west` and `east` are measured continuously from the start of the
    /// route, so across the 180° meridian `east` may exceed 180.
    pub fn bounds(&self) -> [f64; 4] {
        self.bounds
    }
}

fn cell_of(lat_deg: f64, lon_deg: f64) -> (i32, i32) {
    // Normalize the longitude so that both sides of the 180° meridian use
    // the same cells whichever way they are written.
    let lon = (lon_deg + 180.0).rem_euclid(360.0) - 180.0;
    (
        (lat_deg / CELL_DEG).floor() as i32,
        (lon / CELL_DEG).floor() as i32,
    )
}

/// Marks every cell that comes within `radius_m` of `centre`.
fn mark_around(cells: &mut HashSet<(i32, i32)>, centre: LatLon, radius_m: f64) {
    const METRES_PER_DEGREE_LAT: f64 = 110_574.0;
    let lat = centre.lat_deg();
    let metres_per_degree_lon = (111_320.0 * lat.to_radians().cos()).max(1.0);
    let cell_height_m = CELL_DEG * METRES_PER_DEGREE_LAT;
    let cell_width_m = CELL_DEG * metres_per_degree_lon;
    // A cell counts if its centre is within the radius plus half the
    // cell's diagonal, which covers every cell the circle touches.
    let reach_m = radius_m + cell_height_m.hypot(cell_width_m) / 2.0;
    let lat_reach = (reach_m / cell_height_m).ceil() as i32;
    let lon_reach = (reach_m / cell_width_m).ceil().min(180_000.0) as i32;
    let (lat_cell, lon_cell) = cell_of(lat, centre.lon_deg());
    let lon_cells = (360.0 / CELL_DEG).round() as i32;

    for d_lat in -lat_reach..=lat_reach {
        for d_lon in -lon_reach..=lon_reach {
            let cell_lat = (f64::from(lat_cell + d_lat) + 0.5) * CELL_DEG;
            let cell_lon = (f64::from(lon_cell + d_lon) + 0.5) * CELL_DEG;
            let north_m = (cell_lat - lat) * METRES_PER_DEGREE_LAT;
            let east_m = (cell_lon - centre.lon_deg()) * metres_per_degree_lon;
            if north_m.hypot(east_m) <= reach_m {
                // Wrap across the 180° meridian.
                let wrapped =
                    (lon_cell + d_lon + lon_cells / 2).rem_euclid(lon_cells) - lon_cells / 2;
                cells.insert((lat_cell + d_lat, wrapped));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    /// A route heading north for about 5.5 km along 140°E.
    fn northward() -> Vec<LatLon> {
        vec![p(38.0, 140.0), p(38.05, 140.0)]
    }

    /// Degrees of longitude for `metres` east at 38°N.
    fn east(metres: f64) -> f64 {
        metres / (111_320.0 * 38f64.to_radians().cos())
    }

    #[test]
    fn positions_near_the_route_are_in_the_band() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        // On the route, between its two points.
        assert!(band.contains(38.025, 140.0));
        assert!(band.contains_near(38.025, 140.0));
        // 2 km to the side: wide but not near.
        assert!(band.contains(38.025, 140.0 + east(2000.0)));
        assert!(!band.contains_near(38.025, 140.0 + east(2000.0)));
        // 5 km to the side: outside.
        assert!(!band.contains(38.025, 140.0 + east(5000.0)));
        // Beyond the end of the route.
        assert!(band.contains(38.06, 140.0));
        assert!(!band.contains(38.10, 140.0));
    }

    #[test]
    fn the_band_keeps_everything_within_the_width() {
        // Nothing within the stated width may be missed, whatever the
        // direction.
        let band = Band::new(&northward(), 500.0, 3000.0);
        for step in 0..=40 {
            let lat = 38.0 + 0.05 * f64::from(step) / 40.0;
            for metres in [-2990.0, -1500.0, 0.0, 1500.0, 2990.0] {
                assert!(
                    band.contains(lat, 140.0 + east(metres)),
                    "{lat}, {metres} m"
                );
            }
            for metres in [-490.0, 0.0, 490.0] {
                assert!(
                    band.contains_near(lat, 140.0 + east(metres)),
                    "{lat}, {metres} m"
                );
            }
        }
    }

    #[test]
    fn the_band_is_not_much_wider_than_asked() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        // The grid is about 110 m, so 400 m of slack is generous.
        assert!(!band.contains(38.025, 140.0 + east(3400.0)));
        assert!(!band.contains_near(38.025, 140.0 + east(900.0)));
    }

    #[test]
    fn the_band_follows_a_diagonal_route_not_its_bounding_box() {
        // From (38.0, 140.0) to (38.2, 140.25): about 31 km north-east.
        let band = Band::new(&[p(38.0, 140.0), p(38.2, 140.25)], 500.0, 3000.0);
        assert!(band.contains(38.1, 140.125), "the middle of the route");
        // The other two corners of the bounding box are far from the route.
        assert!(!band.contains(38.2, 140.0));
        assert!(!band.contains(38.0, 140.25));
    }

    #[test]
    fn bounds_surround_the_band() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        let [south, west, north, east_edge] = band.bounds();
        assert!(south < 38.0 - 0.02 && south > 38.0 - 0.04, "south {south}");
        assert!(
            north > 38.05 + 0.02 && north < 38.05 + 0.04,
            "north {north}"
        );
        assert!(
            west < 140.0 - east(3000.0) && west > 140.0 - east(3500.0),
            "west {west}"
        );
        assert!(east_edge > 140.0 + east(3000.0) && east_edge < 140.0 + east(3500.0));
    }

    fn rectangle(south: f64, west: f64, north: f64, east_edge: f64) -> Vec<Coord> {
        vec![
            Coord::from_degrees(south, west),
            Coord::from_degrees(south, east_edge),
            Coord::from_degrees(north, east_edge),
            Coord::from_degrees(north, west),
            Coord::from_degrees(south, west),
        ]
    }

    #[test]
    fn an_area_surrounding_the_band_covers_it() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        // A degree across: no corner anywhere near the route.
        let huge = rectangle(37.5, 139.5, 38.5, 140.5);
        assert!(band.covers_part_of(&[huge]));
    }

    #[test]
    fn an_area_beside_the_band_does_not_cover_it() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        let beside = rectangle(38.0, 140.0 + east(6000.0), 38.05, 140.0 + east(9000.0));
        assert!(!band.covers_part_of(&[beside]));
        assert!(!band.covers_part_of(&[]));
    }

    #[test]
    fn a_long_thin_area_across_the_band_covers_it() {
        // 300 m tall and 20 km wide: its corners are far outside the band.
        let band = Band::new(&northward(), 500.0, 3000.0);
        let strip = rectangle(
            38.02,
            140.0 - east(10_000.0),
            38.0227,
            140.0 + east(10_000.0),
        );
        assert!(band.covers_part_of(&[strip]));
    }

    #[test]
    fn a_hole_over_the_band_uncovers_it() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        let huge = rectangle(37.5, 139.5, 38.5, 140.5);
        // A hole larger than the band.
        let hole = rectangle(37.9, 139.9, 38.15, 140.1);
        assert!(!band.covers_part_of(&[huge, hole]));
    }

    #[test]
    fn the_window_reaches_fifty_kilometres_beyond_the_band() {
        let band = Band::new(&northward(), 500.0, 3000.0);
        assert!(band.window_contains(38.025, 140.0));
        assert!(band.window_contains(38.025, 140.0 + east(50_000.0)));
        assert!(!band.window_contains(38.025, 140.0 + east(56_000.0)));
        assert!(band.window_contains(38.0 - 0.4, 140.0));
        assert!(!band.window_contains(38.0 - 0.55, 140.0));
    }

    #[test]
    fn works_across_the_antimeridian() {
        let band = Band::new(&[p(-17.0, 179.98), p(-17.0, -179.98)], 500.0, 3000.0);
        assert!(band.contains(-17.0, 180.0));
        assert!(band.contains(-17.0, -180.0));
        assert!(band.contains(-17.0, 179.99));
        assert!(band.contains(-17.0, -179.99));
        assert!(!band.contains(-17.0, 179.5));
        let [_, west, _, east_edge] = band.bounds();
        assert!(west < 179.98 && east_edge > 180.02, "{west}..{east_edge}");
        // An area straddling the meridian, written with both signs.
        let across = vec![
            Coord::from_degrees(-17.5, 179.5),
            Coord::from_degrees(-17.5, -179.5),
            Coord::from_degrees(-16.5, -179.5),
            Coord::from_degrees(-16.5, 179.5),
            Coord::from_degrees(-17.5, 179.5),
        ];
        assert!(band.covers_part_of(&[across]));
        assert!(band.window_contains(-17.0, -179.9));
    }

    #[test]
    fn works_in_the_south_and_west_and_at_high_latitude() {
        let south = Band::new(&[p(-33.9, -70.6), p(-33.95, -70.6)], 500.0, 3000.0);
        assert!(south.contains(-33.92, -70.6));
        assert!(!south.contains(-33.92, -70.5));

        // At 69°N a degree of longitude is only about 40 km.
        let arctic = Band::new(&[p(69.0, 20.0), p(69.05, 20.0)], 500.0, 3000.0);
        let metres_per_degree = 111_320.0 * 69f64.to_radians().cos();
        assert!(arctic.contains(69.02, 20.0 + 2900.0 / metres_per_degree));
        assert!(!arctic.contains(69.02, 20.0 + 3600.0 / metres_per_degree));
    }
}
