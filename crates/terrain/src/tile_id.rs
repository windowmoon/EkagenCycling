//! Naming of one-degree elevation tiles.

use std::fmt;

use ekagen_geo::LatLon;

/// Identifies a one-degree tile by its south-west corner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TileId {
    /// Latitude of the southern edge, in whole degrees: -90 to 89.
    lat: i16,
    /// Longitude of the western edge, in whole degrees: -180 to 179.
    lon: i16,
}

impl TileId {
    /// The tile containing `position`.
    ///
    /// A position exactly on a tile edge belongs to the tile to its north
    /// or east, except at the north pole, which belongs to the last row.
    pub fn containing(position: LatLon) -> Self {
        // `floor`, not truncation: -0.5° is in the tile whose southern edge
        // is -1°, not 0°.
        let lat = (position.lat_deg().floor() as i16).min(89);
        let lon = position.lon_deg().floor() as i16;
        Self { lat, lon }
    }

    /// The tile whose south-west corner is at the given whole degrees, or
    /// `None` if that is not a place on Earth.
    pub fn from_corner(lat: i16, lon: i16) -> Option<Self> {
        ((-90..=89).contains(&lat) && (-180..=179).contains(&lon)).then_some(Self { lat, lon })
    }

    /// Latitude of the southern edge, in degrees.
    pub fn south_deg(self) -> f64 {
        f64::from(self.lat)
    }

    /// Longitude of the western edge, in degrees.
    pub fn west_deg(self) -> f64 {
        f64::from(self.lon)
    }

    /// The tile's name, such as `N38E140` or `S60W045`: hemisphere letters
    /// with a two-digit latitude and a three-digit longitude.
    pub fn name(self) -> String {
        self.to_string()
    }

    /// The name of the folder the tile is in on the server, such as `N38`.
    pub fn lat_folder(self) -> String {
        let (hemisphere, degrees) = if self.lat < 0 {
            ('S', -self.lat)
        } else {
            ('N', self.lat)
        };
        format!("{hemisphere}{degrees:02}")
    }

    /// The tiles needed to cover every position within `margin_m` metres of
    /// any of `positions`, in a fixed order without duplicates.
    pub fn covering(positions: impl IntoIterator<Item = LatLon>, margin_m: f64) -> Vec<Self> {
        // A degree of latitude is never shorter than this.
        const MIN_METRES_PER_DEGREE_LAT: f64 = 110_500.0;
        let margin_m = margin_m.max(0.0);
        let lat_margin = margin_m / MIN_METRES_PER_DEGREE_LAT;

        let mut tiles = std::collections::BTreeSet::new();
        for position in positions {
            let south = (position.lat_deg() - lat_margin).max(-90.0);
            let north = (position.lat_deg() + lat_margin).min(90.0);
            // A degree of longitude is shortest at whichever edge is
            // nearer a pole, so use that to convert the margin.
            let widest_lat = south.abs().max(north.abs()).min(89.9);
            let lon_margin = (margin_m / (111_000.0 * widest_lat.to_radians().cos())).min(180.0);
            let west = position.lon_deg() - lon_margin;
            let east = position.lon_deg() + lon_margin;

            let lat_from = south.floor() as i32;
            let lat_to = (north.floor() as i32).min(89);
            let lon_from = west.floor() as i32;
            let lon_to = east.floor() as i32;
            for lat in lat_from.max(-90)..=lat_to {
                for lon in lon_from..=lon_to {
                    // Wrap across the 180° meridian.
                    let wrapped = (lon + 180).rem_euclid(360) - 180;
                    tiles.insert(Self {
                        lat: lat as i16,
                        lon: wrapped as i16,
                    });
                }
            }
        }
        tiles.into_iter().collect()
    }
}

impl fmt::Display for TileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ew, lon) = if self.lon < 0 {
            ('W', -self.lon)
        } else {
            ('E', self.lon)
        };
        write!(f, "{}{ew}{lon:03}", self.lat_folder())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    fn names(tiles: &[TileId]) -> Vec<String> {
        tiles.iter().map(|tile| tile.name()).collect()
    }

    #[test]
    fn names_follow_the_south_west_corner() {
        // The examples given in the specification.
        assert_eq!(TileId::containing(p(38.26, 140.87)).name(), "N38E140");
        assert_eq!(TileId::containing(p(0.5, 0.5)).name(), "N00E000");
        assert_eq!(TileId::containing(p(-59.5, -44.5)).name(), "S60W045");
        assert_eq!(TileId::containing(p(38.26, 140.87)).lat_folder(), "N38");
        assert_eq!(TileId::containing(p(-59.5, -44.5)).lat_folder(), "S60");
    }

    #[test]
    fn negative_coordinates_round_towards_the_south_west() {
        assert_eq!(TileId::containing(p(-0.1, -0.1)).name(), "S01W001");
        assert_eq!(TileId::containing(p(-1.0, -1.0)).name(), "S01W001");
        assert_eq!(TileId::containing(p(-1.01, -1.01)).name(), "S02W002");
        assert_eq!(TileId::containing(p(-33.86, 151.21)).name(), "S34E151");
        assert_eq!(TileId::containing(p(40.71, -74.01)).name(), "N40W075");
    }

    #[test]
    fn edges_of_the_world_are_handled() {
        assert_eq!(TileId::containing(p(90.0, 0.0)).name(), "N89E000");
        assert_eq!(TileId::containing(p(-90.0, 0.0)).name(), "S90E000");
        assert_eq!(TileId::containing(p(0.0, 179.99)).name(), "N00E179");
        // 180° is the same meridian as -180°.
        assert_eq!(TileId::containing(p(0.0, 180.0)).name(), "N00W180");
        assert_eq!(TileId::from_corner(90, 0), None);
        assert_eq!(TileId::from_corner(0, 180), None);
        assert_eq!(
            TileId::from_corner(-90, -180).map(TileId::name).as_deref(),
            Some("S90W180")
        );
    }

    #[test]
    fn a_route_inside_one_tile_needs_one_tile() {
        let tiles = TileId::covering([p(38.4, 140.4), p(38.6, 140.6)], 3000.0);
        assert_eq!(names(&tiles), ["N38E140"]);
    }

    #[test]
    fn the_margin_pulls_in_neighbouring_tiles() {
        // 1 km from the corner where four tiles meet.
        let position = p(38.009, 140.011);
        assert_eq!(names(&TileId::covering([position], 0.0)), ["N38E140"]);
        assert_eq!(
            names(&TileId::covering([position], 3000.0)),
            ["N37E139", "N37E140", "N38E139", "N38E140"]
        );
    }

    #[test]
    fn covering_wraps_across_the_antimeridian() {
        let tiles = TileId::covering([p(-17.5, 179.99), p(-17.5, -179.99)], 3000.0);
        assert_eq!(names(&tiles), ["S18W180", "S18E179"]);
    }

    #[test]
    fn covering_has_no_duplicates_and_a_fixed_order() {
        let positions = [p(0.5, 0.5), p(0.6, 0.6), p(-0.5, 0.5), p(0.5, 0.5)];
        let tiles = TileId::covering(positions, 0.0);
        assert_eq!(names(&tiles), ["S01E000", "N00E000"]);
    }

    #[test]
    fn the_margin_is_wider_in_degrees_at_high_latitudes() {
        // 3 km is 0.027° of longitude at the equator but 0.078° at 69.7°N.
        let near_edge_equator = p(0.5, 10.05);
        let near_edge_arctic = p(69.7, 10.05);
        assert_eq!(TileId::covering([near_edge_equator], 3000.0).len(), 1);
        assert_eq!(
            names(&TileId::covering([near_edge_arctic], 3000.0)),
            ["N69E009", "N69E010"]
        );
    }
}
