//! Geographic coordinates and the basic measurements between them.

use std::fmt;

use crate::{lon_delta_deg, metres_per_radian, normalize_lon_deg};

/// A position on Earth in WGS 84 degrees.
///
/// The latitude is always in `[-90, 90]` and the longitude in `[-180, 180)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LatLon {
    lat_deg: f64,
    lon_deg: f64,
}

/// A latitude or longitude that is not a usable number.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InvalidCoordinate {
    pub lat_deg: f64,
    pub lon_deg: f64,
}

impl fmt::Display for InvalidCoordinate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid coordinate: latitude {}, longitude {}",
            self.lat_deg, self.lon_deg
        )
    }
}

impl std::error::Error for InvalidCoordinate {}

impl LatLon {
    /// Creates a position.
    ///
    /// The latitude must be within `[-90, 90]`. Any finite longitude is
    /// accepted and wrapped into `[-180, 180)`, so both `190` and `-170`
    /// name the same meridian.
    pub fn new(lat_deg: f64, lon_deg: f64) -> Result<Self, InvalidCoordinate> {
        let valid = lat_deg.is_finite() && lon_deg.is_finite() && (-90.0..=90.0).contains(&lat_deg);
        if valid {
            Ok(Self {
                lat_deg,
                lon_deg: normalize_lon_deg(lon_deg),
            })
        } else {
            Err(InvalidCoordinate { lat_deg, lon_deg })
        }
    }

    /// The latitude in degrees, positive north.
    pub fn lat_deg(self) -> f64 {
        self.lat_deg
    }

    /// The longitude in degrees, positive east.
    pub fn lon_deg(self) -> f64 {
        self.lon_deg
    }
}

/// The offset from `a` to `b` in metres, as `(east, north)`, measured with
/// the scale at their middle latitude.
fn offset_m(a: LatLon, b: LatLon) -> (f64, f64) {
    let mid_lat = (a.lat_deg + b.lat_deg) / 2.0;
    let (north_per_rad, east_per_rad) = metres_per_radian(mid_lat);
    let east = lon_delta_deg(a.lon_deg, b.lon_deg).to_radians() * east_per_rad;
    let north = (b.lat_deg - a.lat_deg).to_radians() * north_per_rad;
    (east, north)
}

/// The distance between two positions in metres.
///
/// Intended for nearby positions, up to a few tens of kilometres apart,
/// where it is accurate to well under a metre. It is not a general geodesic
/// solver.
pub fn distance_m(a: LatLon, b: LatLon) -> f64 {
    let (east, north) = offset_m(a, b);
    east.hypot(north)
}

/// The initial compass bearing from `a` to `b` in degrees: 0 is north, 90 is
/// east. The result is in `[0, 360)`. Returns 0 if the positions coincide.
pub fn bearing_deg(a: LatLon, b: LatLon) -> f64 {
    let (east, north) = offset_m(a, b);
    if east == 0.0 && north == 0.0 {
        return 0.0;
    }
    east.atan2(north).to_degrees().rem_euclid(360.0)
}

/// The position a fraction `t` of the way from `a` to `b`, where `t = 0` is
/// `a` and `t = 1` is `b`. Takes the short way round across the 180°
/// meridian.
pub fn interpolate(a: LatLon, b: LatLon, t: f64) -> LatLon {
    LatLon {
        lat_deg: a.lat_deg + (b.lat_deg - a.lat_deg) * t,
        lon_deg: normalize_lon_deg(a.lon_deg + lon_delta_deg(a.lon_deg, b.lon_deg) * t),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    #[test]
    fn rejects_unusable_coordinates() {
        assert!(LatLon::new(90.1, 0.0).is_err());
        assert!(LatLon::new(-90.1, 0.0).is_err());
        assert!(LatLon::new(f64::NAN, 0.0).is_err());
        assert!(LatLon::new(0.0, f64::INFINITY).is_err());
    }

    #[test]
    fn wraps_longitudes() {
        assert_eq!(p(0.0, 190.0).lon_deg(), -170.0);
        assert_eq!(p(0.0, 180.0).lon_deg(), -180.0);
    }

    #[test]
    fn distance_matches_reference_values() {
        // One degree of longitude at the equator.
        let d = distance_m(p(0.0, 0.0), p(0.0, 1.0));
        assert!((d - 111_319.5).abs() < 1.0, "{d}");
        // 0.1° of latitude around 38°N (near Sendai).
        let d = distance_m(p(38.2, 140.9), p(38.3, 140.9));
        assert!((d - 11_100.0).abs() < 10.0, "{d}");
    }

    #[test]
    fn distance_is_symmetric_and_zero_for_the_same_point() {
        let a = p(-33.86, 151.21);
        let b = p(-33.90, 151.25);
        assert_eq!(distance_m(a, a), 0.0);
        assert!((distance_m(a, b) - distance_m(b, a)).abs() < 1e-9);
    }

    #[test]
    fn distance_works_across_the_antimeridian() {
        // 0.2° of longitude at the equator, straddling 180°.
        let d = distance_m(p(0.0, 179.9), p(0.0, -179.9));
        assert!((d - 22_263.9).abs() < 1.0, "{d}");
    }

    #[test]
    fn distance_works_in_the_south_and_west() {
        // Same shape of step in all four quadrants gives the same length.
        let reference = distance_m(p(35.0, 139.0), p(35.01, 139.01));
        for (lat_sign, lon_sign) in [(1.0, -1.0), (-1.0, 1.0), (-1.0, -1.0)] {
            let d = distance_m(
                p(35.0 * lat_sign, 139.0 * lon_sign),
                p(35.01 * lat_sign, 139.01 * lon_sign),
            );
            assert!((d - reference).abs() < 1e-6, "{d} vs {reference}");
        }
    }

    #[test]
    fn bearing_points_the_right_way() {
        let origin = p(10.0, 20.0);
        let cases = [
            (p(10.1, 20.0), 0.0),
            (p(10.0, 20.1), 90.0),
            (p(9.9, 20.0), 180.0),
            (p(10.0, 19.9), 270.0),
        ];
        for (target, expected) in cases {
            let bearing = bearing_deg(origin, target);
            assert!((bearing - expected).abs() < 1e-6, "{bearing} vs {expected}");
        }
        assert_eq!(bearing_deg(origin, origin), 0.0);
    }

    #[test]
    fn bearing_is_east_across_the_antimeridian() {
        let bearing = bearing_deg(p(0.0, 179.9), p(0.0, -179.9));
        assert!((bearing - 90.0).abs() < 1e-6, "{bearing}");
    }

    #[test]
    fn interpolation_crosses_the_antimeridian() {
        let mid = interpolate(p(0.0, 179.0), p(0.0, -179.0), 0.5);
        assert!((mid.lon_deg() + 180.0).abs() < 1e-9, "{}", mid.lon_deg());
        let quarter = interpolate(p(0.0, 179.0), p(2.0, -179.0), 0.25);
        assert!((quarter.lon_deg() - 179.5).abs() < 1e-9);
        assert!((quarter.lat_deg() - 0.5).abs() < 1e-9);
    }
}
