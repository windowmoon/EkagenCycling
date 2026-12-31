//! A flat local coordinate system around an origin.

use crate::{LatLon, WGS84_A, WGS84_F, metres_per_radian};

/// A position in a [`LocalProjection`]'s plane, in metres from its origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalPoint {
    /// Metres east of the origin.
    pub east_m: f64,
    /// Metres north of the origin.
    pub north_m: f64,
}

/// Maps positions to the plane that touches the Earth at an origin, with
/// axes pointing east and north and units of metres.
///
/// This is a true tangent plane: positions on the ellipsoid are dropped
/// straight onto it (the east and north parts of the standard
/// east-north-up frame). Unlike scaling longitude by the cosine of one
/// latitude, it stays accurate at high latitudes, where meridians converge
/// quickly.
///
/// Distances measured in the plane are slightly shorter than on the ground.
/// The shortfall grows with the square of the distance from the origin:
/// about 1 part in 1,000,000 at 10 km and 3 parts in 100,000 at 50 km.
/// Callers that cover long routes are expected to use several origins
/// rather than one (spec 5.2).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalProjection {
    origin: LatLon,
    origin_ecef: [f64; 3],
    sin_lat: f64,
    cos_lat: f64,
    sin_lon: f64,
    cos_lon: f64,
}

/// Earth-centred coordinates, in metres, of a position on the ellipsoid.
fn ecef(position: LatLon) -> [f64; 3] {
    let e2 = WGS84_F * (2.0 - WGS84_F);
    let (sin_lat, cos_lat) = position.lat_deg().to_radians().sin_cos();
    let (sin_lon, cos_lon) = position.lon_deg().to_radians().sin_cos();
    let prime_vertical = WGS84_A / (1.0 - e2 * sin_lat * sin_lat).sqrt();
    [
        prime_vertical * cos_lat * cos_lon,
        prime_vertical * cos_lat * sin_lon,
        prime_vertical * (1.0 - e2) * sin_lat,
    ]
}

impl LocalProjection {
    /// Creates a projection centred on `origin`.
    pub fn new(origin: LatLon) -> Self {
        let (sin_lat, cos_lat) = origin.lat_deg().to_radians().sin_cos();
        let (sin_lon, cos_lon) = origin.lon_deg().to_radians().sin_cos();
        Self {
            origin,
            origin_ecef: ecef(origin),
            sin_lat,
            cos_lat,
            sin_lon,
            cos_lon,
        }
    }

    /// The position that maps to `(0, 0)`.
    pub fn origin(&self) -> LatLon {
        self.origin
    }

    /// Projects a position onto the plane.
    pub fn to_local(&self, position: LatLon) -> LocalPoint {
        let [x, y, z] = ecef(position);
        let (dx, dy, dz) = (
            x - self.origin_ecef[0],
            y - self.origin_ecef[1],
            z - self.origin_ecef[2],
        );
        LocalPoint {
            east_m: -self.sin_lon * dx + self.cos_lon * dy,
            north_m: -self.sin_lat * self.cos_lon * dx - self.sin_lat * self.sin_lon * dy
                + self.cos_lat * dz,
        }
    }

    /// The inverse of [`to_local`](Self::to_local): the position on the
    /// ellipsoid that projects to `point`.
    ///
    /// Returns `None` if no such position can be found, which only happens
    /// for points thousands of kilometres from the origin or next to a pole.
    pub fn to_latlon(&self, point: LocalPoint) -> Option<LatLon> {
        // There is no closed form, so start at the origin and repeatedly
        // correct the guess by the remaining error, converted to degrees
        // with the local scale. Near the origin this converges in a few
        // rounds.
        const TOLERANCE_M: f64 = 1e-6;
        let mut guess = self.origin;
        for _ in 0..20 {
            let projected = self.to_local(guess);
            let (east_error, north_error) = (
                point.east_m - projected.east_m,
                point.north_m - projected.north_m,
            );
            if east_error.hypot(north_error) < TOLERANCE_M {
                return Some(guess);
            }
            let (north_m_per_rad, east_m_per_rad) = metres_per_radian(guess.lat_deg());
            if east_m_per_rad < 1.0 {
                return None;
            }
            guess = LatLon::new(
                guess.lat_deg() + (north_error / north_m_per_rad).to_degrees(),
                guess.lon_deg() + (east_error / east_m_per_rad).to_degrees(),
            )
            .ok()?;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distance_m;

    fn p(lat: f64, lon: f64) -> LatLon {
        LatLon::new(lat, lon).expect("valid coordinate")
    }

    #[test]
    fn the_origin_maps_to_zero() {
        let projection = LocalProjection::new(p(38.26, 140.87));
        let local = projection.to_local(projection.origin());
        assert_eq!(local.east_m, 0.0);
        assert_eq!(local.north_m, 0.0);
    }

    #[test]
    fn axes_point_east_and_north_in_every_quadrant() {
        for (lat, lon) in [
            (35.0, 139.0),
            (35.0, -120.0),
            (-34.0, 151.0),
            (-23.0, -43.0),
        ] {
            let projection = LocalProjection::new(p(lat, lon));
            let north_east = projection.to_local(p(lat + 0.01, lon + 0.01));
            assert!(north_east.east_m > 0.0, "east at {lat},{lon}");
            assert!(north_east.north_m > 0.0, "north at {lat},{lon}");
        }
    }

    #[test]
    fn round_trips() {
        let projection = LocalProjection::new(p(-41.29, 174.78));
        let position = p(-41.25, 174.83);
        let back = projection
            .to_latlon(projection.to_local(position))
            .expect("in range");
        assert!((back.lat_deg() - position.lat_deg()).abs() < 1e-9);
        assert!((back.lon_deg() - position.lon_deg()).abs() < 1e-9);
    }

    #[test]
    fn works_across_the_antimeridian() {
        // Origin just west of 180°, position just east of it (Fiji).
        let projection = LocalProjection::new(p(-17.0, 179.95));
        let position = p(-17.0, -179.95);
        let local = projection.to_local(position);
        assert!(local.east_m > 0.0);
        assert!((local.east_m - 10_650.0).abs() < 20.0, "{}", local.east_m);
        let back = projection.to_latlon(local).expect("in range");
        assert!((back.lon_deg() - position.lon_deg()).abs() < 1e-9);
    }

    #[test]
    fn plane_distances_agree_with_ground_distances_nearby() {
        let projection = LocalProjection::new(p(60.17, 24.94));
        let a = p(60.20, 24.90);
        let b = p(60.15, 25.05);
        let (la, lb) = (projection.to_local(a), projection.to_local(b));
        let plane = (lb.east_m - la.east_m).hypot(lb.north_m - la.north_m);
        let ground = distance_m(a, b);
        // Within 10 km of the origin the two agree to centimetres, even at
        // this high latitude.
        assert!((plane - ground).abs() < 0.05, "{plane} vs {ground}");
    }
}
