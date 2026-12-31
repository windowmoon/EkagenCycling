//! One elevation tile in memory.

use std::fmt;

use ekagen_geo::LatLon;

use crate::TileId;

/// The number of samples along each side of a tile: one per arc second,
/// plus one because the first and last rows and columns sit on the edges
/// and are shared with the neighbouring tiles.
pub const SAMPLES_PER_SIDE: usize = 3601;

/// The size of an uncompressed tile file in bytes: 3601 × 3601 samples of
/// two bytes each.
pub const TILE_FILE_BYTES: usize = SAMPLES_PER_SIDE * SAMPLES_PER_SIDE * 2;

/// The sample value that marks a hole in the data.
const VOID: i16 = i16::MIN;

/// Why a tile file could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TileError {
    /// The file is not the size of a one-arc-second tile.
    WrongSize { bytes: usize },
}

impl fmt::Display for TileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongSize { bytes } => write!(
                f,
                "an elevation tile must be {TILE_FILE_BYTES} bytes, but this one is {bytes}"
            ),
        }
    }
}

impl std::error::Error for TileError {}

/// The elevations of one square degree.
pub struct Tile {
    id: TileId,
    /// Row by row from the north-west corner: rows run north to south, and
    /// each row runs west to east.
    samples: Vec<i16>,
}

impl Tile {
    /// Reads a tile from the contents of an uncompressed `.hgt` file:
    /// big-endian signed 16-bit metres.
    pub fn from_hgt_bytes(id: TileId, bytes: &[u8]) -> Result<Self, TileError> {
        if bytes.len() != TILE_FILE_BYTES {
            return Err(TileError::WrongSize { bytes: bytes.len() });
        }
        let samples = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| i16::from_be_bytes(*pair))
            .collect();
        Ok(Self { id, samples })
    }

    /// Builds a tile from a function of (row, column), counted from the
    /// north-west corner. For tests and synthetic terrain.
    pub fn from_fn(id: TileId, mut elevation: impl FnMut(usize, usize) -> i16) -> Self {
        let mut samples = Vec::with_capacity(SAMPLES_PER_SIDE * SAMPLES_PER_SIDE);
        for row in 0..SAMPLES_PER_SIDE {
            for column in 0..SAMPLES_PER_SIDE {
                samples.push(elevation(row, column));
            }
        }
        Self { id, samples }
    }

    /// Which tile this is.
    pub fn id(&self) -> TileId {
        self.id
    }

    fn sample(&self, row: usize, column: usize) -> Option<f64> {
        let value = self.samples[row * SAMPLES_PER_SIDE + column];
        (value != VOID).then(|| f64::from(value))
    }

    /// The elevation at `position` in metres, interpolated between the four
    /// surrounding samples.
    ///
    /// Returns `None` if the position is outside the tile, or if all four
    /// surrounding samples are holes. If only some are holes, the result is
    /// interpolated from the ones that are not.
    pub fn elevation_m(&self, position: LatLon) -> Option<f64> {
        let last = (SAMPLES_PER_SIDE - 1) as f64;
        // Fractions of the way east and north across the tile.
        let east = position.lon_deg() - self.id.west_deg();
        let north = position.lat_deg() - self.id.south_deg();
        if !(0.0..=1.0).contains(&east) || !(0.0..=1.0).contains(&north) {
            return None;
        }
        let x = east * last;
        let y = (1.0 - north) * last;
        let column = (x.floor() as usize).min(SAMPLES_PER_SIDE - 2);
        let row = (y.floor() as usize).min(SAMPLES_PER_SIDE - 2);
        let (fx, fy) = (x - column as f64, y - row as f64);

        let corners = [
            (self.sample(row, column), (1.0 - fx) * (1.0 - fy)),
            (self.sample(row, column + 1), fx * (1.0 - fy)),
            (self.sample(row + 1, column), (1.0 - fx) * fy),
            (self.sample(row + 1, column + 1), fx * fy),
        ];
        let mut weighted = 0.0;
        let mut weight = 0.0;
        let mut plain = 0.0;
        let mut known = 0.0;
        for (value, corner_weight) in corners {
            if let Some(value) = value {
                weighted += value * corner_weight;
                weight += corner_weight;
                plain += value;
                known += 1.0;
            }
        }
        if known == 0.0 {
            None
        } else if weight > 1e-9 {
            Some(weighted / weight)
        } else {
            // The position sits exactly on corners that are holes; fall
            // back to the average of the corners that have data.
            Some(plain / known)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    fn id(lat: f64, lon: f64) -> TileId {
        TileId::containing(p(lat, lon))
    }

    /// A tile whose elevation is `row + 2 * column`, which makes the layout
    /// easy to check.
    fn ramp(tile: TileId) -> Tile {
        Tile::from_fn(tile, |row, column| (row + 2 * column) as i16)
    }

    #[test]
    fn rows_run_north_to_south_and_columns_west_to_east() {
        let tile = ramp(id(38.5, 140.5));
        // North-west corner: row 0, column 0.
        assert_eq!(tile.elevation_m(p(39.0, 140.0)), Some(0.0));
        // South-west corner: last row.
        assert_eq!(tile.elevation_m(p(38.0, 140.0)), Some(3600.0));
        // North-east corner: last column.
        assert_eq!(tile.elevation_m(p(39.0, 141.0)), Some(7200.0));
        // South-east corner.
        assert_eq!(tile.elevation_m(p(38.0, 141.0)), Some(10_800.0));
    }

    #[test]
    fn the_layout_is_the_same_in_the_south_and_west() {
        // Tile S34W071 spans 34°S to 33°S and 71°W to 70°W.
        let tile = ramp(id(-33.5, -70.5));
        assert_eq!(tile.id().name(), "S34W071");
        assert_eq!(tile.elevation_m(p(-33.0, -71.0)), Some(0.0));
        assert_eq!(tile.elevation_m(p(-34.0, -71.0)), Some(3600.0));
        assert_eq!(tile.elevation_m(p(-33.0, -70.0)), Some(7200.0));
    }

    #[test]
    fn interpolates_between_samples() {
        let tile = ramp(id(0.5, 0.5));
        let step = 1.0 / 3600.0;
        // Halfway between columns 0 and 1 on the northern edge.
        let value = tile
            .elevation_m(p(1.0, step / 2.0))
            .expect("inside the tile");
        assert!((value - 1.0).abs() < 1e-6, "{value}");
        // A quarter of a row south and three quarters of a column east.
        let value = tile
            .elevation_m(p(1.0 - step * 0.25, step * 0.75))
            .expect("inside the tile");
        assert!((value - (0.25 + 1.5)).abs() < 1e-6, "{value}");
    }

    #[test]
    fn positions_outside_the_tile_have_no_elevation() {
        let tile = ramp(id(38.5, 140.5));
        assert_eq!(tile.elevation_m(p(37.99, 140.5)), None);
        assert_eq!(tile.elevation_m(p(39.01, 140.5)), None);
        assert_eq!(tile.elevation_m(p(38.5, 139.99)), None);
        assert_eq!(tile.elevation_m(p(38.5, 141.01)), None);
    }

    #[test]
    fn holes_are_filled_from_the_surrounding_samples() {
        // A hole at row 1, column 1 in otherwise flat terrain at 100 m.
        let tile = Tile::from_fn(id(0.5, 0.5), |row, column| {
            if (row, column) == (1, 1) {
                i16::MIN
            } else {
                100
            }
        });
        let step = 1.0 / 3600.0;
        // Right on the hole, and next to it.
        assert_eq!(tile.elevation_m(p(1.0 - step, step)), Some(100.0));
        assert_eq!(
            tile.elevation_m(p(1.0 - step * 0.5, step * 0.5)),
            Some(100.0)
        );
    }

    #[test]
    fn an_area_that_is_all_holes_has_no_elevation() {
        let tile = Tile::from_fn(id(0.5, 0.5), |_, _| i16::MIN);
        assert_eq!(tile.elevation_m(p(0.5, 0.5)), None);
    }

    #[test]
    fn reads_big_endian_bytes() {
        let mut bytes = vec![0u8; TILE_FILE_BYTES];
        // North-west sample: 0x0102 = 258 m. The next one east: -59 m.
        bytes[0..2].copy_from_slice(&258i16.to_be_bytes());
        bytes[2..4].copy_from_slice(&(-59i16).to_be_bytes());
        let tile = Tile::from_hgt_bytes(id(0.5, 0.5), &bytes).expect("the right size");
        assert_eq!(tile.elevation_m(p(1.0, 0.0)), Some(258.0));
        let second = tile
            .elevation_m(p(1.0, 1.0 / 3600.0))
            .expect("inside the tile");
        assert!((second + 59.0).abs() < 1e-6, "{second}");
    }

    #[test]
    fn rejects_files_of_the_wrong_size() {
        // A three-arc-second tile (1201 × 1201) is not supported.
        let result = Tile::from_hgt_bytes(id(0.5, 0.5), &vec![0u8; 1201 * 1201 * 2]);
        assert_eq!(
            result.err(),
            Some(TileError::WrongSize {
                bytes: 1201 * 1201 * 2
            })
        );
    }

    #[test]
    fn the_file_size_matches_the_specification() {
        assert_eq!(TILE_FILE_BYTES, 25_934_402);
    }
}
