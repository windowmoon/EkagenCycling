//! Coordinates, distances and local projections.
//!
//! Everything here works in double precision and anywhere on Earth: both
//! hemispheres, across the 180° meridian, and at high latitudes. The poles
//! themselves are out of scope (spec 5.2).
//!
//! Distances use the WGS 84 ellipsoid through its radii of curvature at the
//! latitude in question. That is accurate to well under a metre for the
//! spans this application measures (consecutive route points, and positions
//! within a few tens of kilometres of a projection origin).

mod latlon;
mod projection;

pub use latlon::{InvalidCoordinate, LatLon, bearing_deg, distance_m, interpolate};
pub use projection::{LocalPoint, LocalProjection};

/// WGS 84 semi-major axis, in metres.
const WGS84_A: f64 = 6_378_137.0;

/// WGS 84 flattening.
const WGS84_F: f64 = 1.0 / 298.257_223_563;

/// Metres per radian of latitude (`north`) and of longitude (`east`) at the
/// given latitude, on the WGS 84 ellipsoid.
fn metres_per_radian(lat_deg: f64) -> (f64, f64) {
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let (sin, cos) = lat_deg.to_radians().sin_cos();
    let w2 = 1.0 - e2 * sin * sin;
    let w = w2.sqrt();
    // Meridional and prime-vertical radii of curvature.
    let meridional = WGS84_A * (1.0 - e2) / (w2 * w);
    let prime_vertical = WGS84_A / w;
    (meridional, prime_vertical * cos)
}

/// The difference `to - from` between two longitudes in degrees, taking the
/// short way round. The result is in `[-180, 180)`.
///
/// Never subtract longitudes directly: across the 180° meridian the plain
/// difference is off by 360°.
pub fn lon_delta_deg(from: f64, to: f64) -> f64 {
    (to - from + 180.0).rem_euclid(360.0) - 180.0
}

/// Brings a longitude in degrees into `[-180, 180)`.
pub fn normalize_lon_deg(lon: f64) -> f64 {
    (lon + 180.0).rem_euclid(360.0) - 180.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lon_delta_takes_the_short_way_round() {
        assert_eq!(lon_delta_deg(10.0, 30.0), 20.0);
        assert_eq!(lon_delta_deg(30.0, 10.0), -20.0);
        assert!((lon_delta_deg(179.9, -179.9) - 0.2).abs() < 1e-9);
        assert!((lon_delta_deg(-179.9, 179.9) + 0.2).abs() < 1e-9);
    }

    #[test]
    fn normalize_wraps_into_range() {
        assert_eq!(normalize_lon_deg(0.0), 0.0);
        assert_eq!(normalize_lon_deg(180.0), -180.0);
        assert_eq!(normalize_lon_deg(190.0), -170.0);
        assert_eq!(normalize_lon_deg(-190.0), 170.0);
    }

    #[test]
    fn a_degree_of_longitude_shrinks_with_latitude() {
        let (_, east_equator) = metres_per_radian(0.0);
        let (_, east_60) = metres_per_radian(60.0);
        // At 60° a degree of longitude is about half as long as at the
        // equator (spec 5.2).
        let ratio = east_60 / east_equator;
        assert!((ratio - 0.5).abs() < 0.002, "ratio was {ratio}");
    }

    #[test]
    fn a_degree_of_latitude_matches_reference_values() {
        // Reference lengths of one degree of latitude on WGS 84.
        for (lat, expected_m) in [(0.0, 110_574.0), (45.0, 111_132.0), (60.0, 111_412.0)] {
            let (north, _) = metres_per_radian(lat);
            let one_degree = north.to_radians();
            assert!(
                (one_degree - expected_m).abs() < 2.0,
                "at {lat}°: {one_degree} m"
            );
        }
    }
}
