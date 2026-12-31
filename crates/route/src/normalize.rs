//! Turning raw route points into a route that can be ridden.

use ekagen_geo::{LatLon, bearing_deg, distance_m, interpolate};

use crate::{RawPoint, RawRoute, RouteError};

/// The numbers that control normalization.
///
/// These are starting values, to be tuned on real routes (spec Q-19). They
/// are kept together here so that they can be moved to a settings file
/// without touching the algorithm.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizeSettings {
    /// Points closer than this to the previous kept point are dropped, in
    /// metres. Removes duplicates and GPS jitter while standing still.
    pub min_point_spacing_m: f64,
    /// The spacing of the resampled route, in metres. The actual spacing is
    /// adjusted slightly so that the samples divide the route evenly.
    pub sample_spacing_m: f64,
    /// The width of the moving average applied to the elevation along the
    /// route, in metres. Removes elevation noise before the gradient is
    /// taken.
    pub elevation_smoothing_m: f64,
    /// The same, for routes whose elevation was filled in from terrain data
    /// because the file had none. Terrain data follows the hillside rather
    /// than the road, so it needs much stronger smoothing (spec 5.3).
    pub terrain_elevation_smoothing_m: f64,
}

impl Default for NormalizeSettings {
    fn default() -> Self {
        Self {
            min_point_spacing_m: 1.0,
            sample_spacing_m: 5.0,
            elevation_smoothing_m: 40.0,
            terrain_elevation_smoothing_m: 150.0,
        }
    }
}

/// Where a route's elevation came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevationSource {
    /// From the route file.
    File,
    /// The route file has no elevation; it was taken from terrain data and
    /// smoothed strongly. The gradient is only a rough guide.
    Terrain,
    /// The route file has no elevation. The route is treated as flat, and
    /// the user should be told (spec 4.3).
    Missing,
}

/// The state of the route at one distance along it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoutePoint {
    pub position: LatLon,
    /// Smoothed elevation in metres.
    pub elevation_m: f64,
    /// Gradient as a ratio: 0.05 is a 5% climb, -0.05 a 5% descent. This is
    /// the value the trainer resistance follows.
    pub gradient: f64,
    /// Direction of travel in degrees: 0 is north, 90 is east.
    pub heading_deg: f64,
}

/// A route ready for riding: evenly spaced samples with smoothed elevation
/// and gradient, addressed by distance from the start.
#[derive(Debug, Clone, PartialEq)]
pub struct Route {
    name: Option<String>,
    elevation_source: ElevationSource,
    /// The distance between consecutive samples, in metres.
    spacing_m: f64,
    positions: Vec<LatLon>,
    /// Smoothed elevation at each sample, in metres.
    elevations_m: Vec<f64>,
    /// Gradient at each sample, as a ratio.
    gradients: Vec<f64>,
    /// Total climbing from the start to each sample, in metres.
    ascents_m: Vec<f64>,
}

impl Route {
    /// Normalizes raw route points.
    pub fn from_raw(raw: &RawRoute, settings: &NormalizeSettings) -> Result<Self, RouteError> {
        let points = drop_close_points(&raw.points, settings.min_point_spacing_m);
        if points.is_empty() {
            return Err(RouteError::NoPoints);
        }

        // Distance from the start to each remaining point.
        let mut distances_m = Vec::with_capacity(points.len());
        let mut total_m = 0.0;
        distances_m.push(0.0);
        for pair in points.windows(2) {
            total_m += distance_m(pair[0].position, pair[1].position);
            distances_m.push(total_m);
        }
        if points.len() < 2 || total_m < settings.sample_spacing_m {
            return Err(RouteError::TooShort { length_m: total_m });
        }

        let (raw_elevations_m, elevation_source) = match fill_elevations(&points) {
            Some(elevations) if raw.elevation_from_terrain => {
                (elevations, ElevationSource::Terrain)
            }
            Some(elevations) => (elevations, ElevationSource::File),
            None => (vec![0.0; points.len()], ElevationSource::Missing),
        };

        // Resample at an even spacing that divides the route exactly.
        let intervals = (total_m / settings.sample_spacing_m).round().max(1.0) as usize;
        let spacing_m = total_m / intervals as f64;
        let mut positions = Vec::with_capacity(intervals + 1);
        let mut sampled_elevations_m = Vec::with_capacity(intervals + 1);
        let mut segment = 0;
        for index in 0..=intervals {
            let target_m = (index as f64 * spacing_m).min(total_m);
            while segment + 2 < points.len() && distances_m[segment + 1] < target_m {
                segment += 1;
            }
            let span_m = distances_m[segment + 1] - distances_m[segment];
            let t = ((target_m - distances_m[segment]) / span_m).clamp(0.0, 1.0);
            positions.push(interpolate(
                points[segment].position,
                points[segment + 1].position,
                t,
            ));
            sampled_elevations_m.push(lerp(
                raw_elevations_m[segment],
                raw_elevations_m[segment + 1],
                t,
            ));
        }

        let smoothing_m = match elevation_source {
            ElevationSource::Terrain => settings.terrain_elevation_smoothing_m,
            ElevationSource::File | ElevationSource::Missing => settings.elevation_smoothing_m,
        };
        let half_window = (smoothing_m / 2.0 / spacing_m).round() as usize;
        let elevations_m = moving_average(&sampled_elevations_m, half_window);
        let gradients = gradients(&elevations_m, spacing_m);

        let mut ascents_m = Vec::with_capacity(elevations_m.len());
        let mut ascent_m = 0.0;
        ascents_m.push(0.0);
        for pair in elevations_m.windows(2) {
            ascent_m += (pair[1] - pair[0]).max(0.0);
            ascents_m.push(ascent_m);
        }

        Ok(Self {
            name: raw.name.clone(),
            elevation_source,
            spacing_m,
            positions,
            elevations_m,
            gradients,
            ascents_m,
        })
    }

    /// The route's name, if it has one.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Where the elevation came from.
    pub fn elevation_source(&self) -> ElevationSource {
        self.elevation_source
    }

    /// The length of the route in metres.
    pub fn length_m(&self) -> f64 {
        self.spacing_m * (self.positions.len() - 1) as f64
    }

    /// The total climbing over the whole route, in metres.
    pub fn total_ascent_m(&self) -> f64 {
        *self.ascents_m.last().expect("a route has samples")
    }

    /// The distance between consecutive samples, in metres.
    pub fn sample_spacing_m(&self) -> f64 {
        self.spacing_m
    }

    /// The number of samples, including both ends.
    pub fn sample_count(&self) -> usize {
        self.positions.len()
    }

    /// The route at `distance_m` from the start. Distances before the start
    /// or past the end give the start or the end.
    pub fn at(&self, distance_m: f64) -> RoutePoint {
        let (index, t) = self.locate(distance_m);
        let (a, b) = (self.positions[index], self.positions[index + 1]);
        RoutePoint {
            position: interpolate(a, b, t),
            elevation_m: lerp(self.elevations_m[index], self.elevations_m[index + 1], t),
            gradient: lerp(self.gradients[index], self.gradients[index + 1], t),
            heading_deg: bearing_deg(a, b),
        }
    }

    /// The climbing from the start up to `distance_m`, in metres. Only the
    /// uphill parts count; descending never reduces it.
    pub fn ascent_at(&self, distance_m: f64) -> f64 {
        let (index, t) = self.locate(distance_m);
        lerp(self.ascents_m[index], self.ascents_m[index + 1], t)
    }

    /// The sample interval containing `distance_m`, as the index of its
    /// first sample and the fraction of the way through it.
    fn locate(&self, distance_m: f64) -> (usize, f64) {
        let last_interval = self.positions.len() - 2;
        let distance_m = if distance_m.is_finite() {
            distance_m.clamp(0.0, self.length_m())
        } else {
            0.0
        };
        let scaled = distance_m / self.spacing_m;
        let index = (scaled.floor() as usize).min(last_interval);
        (index, (scaled - index as f64).clamp(0.0, 1.0))
    }
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Keeps the first point and every later point at least `min_spacing_m`
/// from the last kept one. The final point is always kept, so the route
/// still ends where the file says it does.
fn drop_close_points(points: &[RawPoint], min_spacing_m: f64) -> Vec<RawPoint> {
    let mut kept: Vec<RawPoint> = Vec::with_capacity(points.len());
    for &point in points {
        match kept.last() {
            Some(last) if distance_m(last.position, point.position) < min_spacing_m => {}
            _ => kept.push(point),
        }
    }
    if let (Some(&last_raw), Some(last_kept)) = (points.last(), kept.last())
        && last_raw.position != last_kept.position
    {
        if kept.len() > 1 {
            // Replace the last kept point so the spacing rule still holds.
            kept.pop();
        }
        kept.push(last_raw);
    }
    kept
}

/// The elevation of every point, with gaps filled in from the neighbours.
/// Returns `None` if no point has an elevation.
///
/// Gaps are filled by straight lines between the nearest points that do
/// have one, by point index. Gaps at either end repeat the nearest value.
fn fill_elevations(points: &[RawPoint]) -> Option<Vec<f64>> {
    let known: Vec<(usize, f64)> = points
        .iter()
        .enumerate()
        .filter_map(|(index, point)| point.elevation_m.map(|elevation| (index, elevation)))
        .collect();
    let (&(first_index, first), &(last_index, last)) = (known.first()?, known.last()?);

    let mut filled = vec![0.0; points.len()];
    filled[..=first_index].fill(first);
    filled[last_index..].fill(last);
    for pair in known.windows(2) {
        let ((from_index, from), (to_index, to)) = (pair[0], pair[1]);
        let span = (to_index - from_index) as f64;
        for (offset, value) in filled[from_index..=to_index].iter_mut().enumerate() {
            *value = lerp(from, to, offset as f64 / span);
        }
    }
    Some(filled)
}

/// A centred moving average over `half_window` samples on each side. Near
/// the ends the window shrinks symmetrically, so the end values are kept
/// exactly and no artificial slope appears there.
fn moving_average(values: &[f64], half_window: usize) -> Vec<f64> {
    let mut prefix = Vec::with_capacity(values.len() + 1);
    let mut sum = 0.0;
    prefix.push(0.0);
    for value in values {
        sum += value;
        prefix.push(sum);
    }
    (0..values.len())
        .map(|index| {
            let reach = half_window.min(index).min(values.len() - 1 - index);
            let (from, to) = (index - reach, index + reach + 1);
            (prefix[to] - prefix[from]) / (to - from) as f64
        })
        .collect()
}

/// The slope at each sample: a central difference in the middle, and a
/// one-sided difference at the two ends.
fn gradients(elevations_m: &[f64], spacing_m: f64) -> Vec<f64> {
    let last = elevations_m.len() - 1;
    (0..=last)
        .map(|index| {
            let (from, to) = (index.saturating_sub(1), (index + 1).min(last));
            (elevations_m[to] - elevations_m[from]) / ((to - from) as f64 * spacing_m)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RouteFormat;

    fn point(lat: f64, lon: f64, elevation_m: Option<f64>) -> RawPoint {
        RawPoint {
            position: LatLon::new(lat, lon).expect("valid coordinate"),
            elevation_m,
        }
    }

    fn raw(points: Vec<RawPoint>) -> RawRoute {
        RawRoute {
            format: RouteFormat::Gpx,
            name: Some("test".to_owned()),
            points,
            elevation_from_terrain: false,
        }
    }

    /// A straight route heading north from (`lat`, `lon`), one point every
    /// `step_m` metres, with elevations from `elevation_at(distance)`.
    fn straight_route(
        lat: f64,
        lon: f64,
        count: usize,
        step_m: f64,
        elevation_at: impl Fn(f64) -> Option<f64>,
    ) -> RawRoute {
        // One degree of latitude is close to 111 km everywhere; the exact
        // spacing does not matter because tests measure it back.
        let step_deg = step_m / 111_000.0;
        let origin = LatLon::new(lat, lon).expect("valid coordinate");
        let points = (0..count)
            .map(|index| {
                let position =
                    LatLon::new(lat + step_deg * index as f64, lon).expect("valid coordinate");
                RawPoint {
                    position,
                    elevation_m: elevation_at(distance_m(origin, position)),
                }
            })
            .collect();
        raw(points)
    }

    fn normalize(raw: &RawRoute) -> Route {
        Route::from_raw(raw, &NormalizeSettings::default()).expect("a rideable route")
    }

    #[test]
    fn keeps_the_length_of_the_route() {
        let raw = straight_route(38.0, 140.0, 101, 20.0, |_| Some(0.0));
        let expected_m = distance_m(raw.points[0].position, raw.points[100].position);

        let route = normalize(&raw);

        assert!((route.length_m() - expected_m).abs() < 1e-6);
        assert!((route.sample_spacing_m() - 5.0).abs() < 0.01);
    }

    #[test]
    fn starts_and_ends_where_the_file_does() {
        let raw = straight_route(-33.0, 151.0, 50, 13.0, |_| Some(5.0));
        let route = normalize(&raw);

        let start = route.at(0.0).position;
        let end = route.at(route.length_m()).position;
        assert!(distance_m(start, raw.points[0].position) < 1e-6);
        assert!(distance_m(end, raw.points[49].position) < 1e-6);
    }

    #[test]
    fn a_constant_slope_gives_a_constant_gradient() {
        // 5% all the way.
        let route = normalize(&straight_route(38.0, 140.0, 201, 10.0, |d| {
            Some(100.0 + 0.05 * d)
        }));

        for distance in [0.0, 3.0, 500.0, 1234.5, route.length_m()] {
            let gradient = route.at(distance).gradient;
            assert!((gradient - 0.05).abs() < 1e-6, "at {distance}: {gradient}");
        }
        assert!((route.at(1000.0).elevation_m - 150.0).abs() < 0.01);
        assert!((route.total_ascent_m() - 0.05 * route.length_m()).abs() < 0.01);
    }

    #[test]
    fn descending_gives_a_negative_gradient_and_no_ascent() {
        let route = normalize(&straight_route(38.0, 140.0, 101, 10.0, |d| {
            Some(500.0 - 0.03 * d)
        }));

        assert!((route.at(500.0).gradient + 0.03).abs() < 1e-6);
        assert_eq!(route.total_ascent_m(), 0.0);
    }

    #[test]
    fn smoothing_removes_elevation_noise() {
        // A flat road with ±1 m of alternating noise on every point.
        let noisy = straight_route(38.0, 140.0, 401, 5.0, |d| {
            let sign = if (d / 5.0).round() as i64 % 2 == 0 {
                1.0
            } else {
                -1.0
            };
            Some(50.0 + sign)
        });
        let route = normalize(&noisy);

        // Unsmoothed, the gradient would swing between ±40%.
        let worst = (0..route.sample_count())
            .map(|index| {
                route
                    .at(index as f64 * route.sample_spacing_m())
                    .gradient
                    .abs()
            })
            // Skip the ends, where the window is too short to smooth.
            .skip(8)
            .take(route.sample_count() - 16)
            .fold(0.0, f64::max);
        assert!(worst < 0.03, "worst gradient was {worst}");
    }

    #[test]
    fn ascent_counts_only_the_climbs() {
        // Up 50 m over 1 km, then down 50 m over 1 km.
        let route = normalize(&straight_route(38.0, 140.0, 201, 10.0, |d| {
            Some(if d < 1000.0 {
                0.05 * d
            } else {
                100.0 - 0.05 * d
            })
        }));

        // Smoothing rounds the summit off slightly.
        assert!((route.total_ascent_m() - 50.0).abs() < 1.0);
        assert!((route.ascent_at(500.0) - 25.0).abs() < 0.5);
        assert!((route.ascent_at(1900.0) - route.total_ascent_m()).abs() < 1e-9);
    }

    #[test]
    fn a_route_without_elevation_is_flat_and_says_so() {
        let route = normalize(&straight_route(38.0, 140.0, 51, 10.0, |_| None));

        assert_eq!(route.elevation_source(), ElevationSource::Missing);
        assert_eq!(route.at(250.0).gradient, 0.0);
        assert_eq!(route.total_ascent_m(), 0.0);
    }

    #[test]
    fn elevation_from_terrain_is_smoothed_more_strongly() {
        // The same noisy profile, once as file elevation and once marked as
        // coming from terrain data.
        let noisy = |d: f64| {
            let sign = if (d / 25.0).round() as i64 % 2 == 0 {
                1.0
            } else {
                -1.0
            };
            Some(50.0 + 3.0 * sign)
        };
        let from_file = straight_route(38.0, 140.0, 201, 25.0, noisy);
        let mut from_terrain = from_file.clone();
        from_terrain.elevation_from_terrain = true;

        let file_route = normalize(&from_file);
        let terrain_route = normalize(&from_terrain);

        assert_eq!(file_route.elevation_source(), ElevationSource::File);
        assert_eq!(terrain_route.elevation_source(), ElevationSource::Terrain);
        assert!(
            terrain_route.total_ascent_m() < file_route.total_ascent_m() / 2.0,
            "{} vs {}",
            terrain_route.total_ascent_m(),
            file_route.total_ascent_m()
        );
    }

    #[test]
    fn missing_elevations_are_filled_from_neighbours() {
        let points = [
            point(0.0, 0.0, None),
            point(0.001, 0.0, Some(10.0)),
            point(0.002, 0.0, None),
            point(0.003, 0.0, Some(30.0)),
            point(0.004, 0.0, None),
        ];
        assert_eq!(
            fill_elevations(&points),
            Some(vec![10.0, 10.0, 20.0, 30.0, 30.0])
        );
        assert_eq!(fill_elevations(&[point(0.0, 0.0, None)]), None);
    }

    #[test]
    fn duplicate_points_are_dropped_but_the_end_is_kept() {
        let points = [
            point(0.0, 0.0, None),
            point(0.0, 0.0, None),
            point(0.000001, 0.0, None), // 11 cm on
            point(0.001, 0.0, None),
            point(0.001001, 0.0, None), // 11 cm before the end
            point(0.001002, 0.0, None),
        ];
        let kept = drop_close_points(&points, 1.0);

        assert_eq!(kept.len(), 2);
        assert_eq!(kept[0].position, points[0].position);
        assert_eq!(kept[1].position, points[5].position);
    }

    #[test]
    fn rejects_routes_that_cannot_be_ridden() {
        let settings = NormalizeSettings::default();
        let single = raw(vec![point(1.0, 1.0, None)]);
        let stationary = raw(vec![point(1.0, 1.0, None); 20]);

        assert!(matches!(
            Route::from_raw(&single, &settings),
            Err(RouteError::TooShort { .. })
        ));
        assert!(matches!(
            Route::from_raw(&stationary, &settings),
            Err(RouteError::TooShort { .. })
        ));
        assert!(matches!(
            Route::from_raw(&raw(vec![]), &settings),
            Err(RouteError::NoPoints)
        ));
    }

    #[test]
    fn distances_outside_the_route_are_clamped() {
        let route = normalize(&straight_route(38.0, 140.0, 51, 10.0, Some));

        assert_eq!(route.at(-5.0), route.at(0.0));
        assert_eq!(route.at(1e9), route.at(route.length_m()));
        assert_eq!(route.at(f64::NAN), route.at(0.0));
        assert_eq!(route.ascent_at(1e9), route.total_ascent_m());
    }

    #[test]
    fn heading_follows_the_direction_of_travel() {
        let north = normalize(&straight_route(38.0, 140.0, 51, 10.0, |_| None));
        assert!(north.at(100.0).heading_deg.abs() < 1e-6);

        let east = normalize(&raw(vec![
            point(0.0, 179.99, None),
            point(0.0, -179.99, None),
        ]));
        assert!((east.at(100.0).heading_deg - 90.0).abs() < 1e-6);
    }

    #[test]
    fn works_across_the_antimeridian() {
        // 0.02° of longitude at the equator, straddling 180°: about 2.2 km.
        let route = normalize(&raw(vec![
            point(0.0, 179.99, Some(0.0)),
            point(0.0, -179.99, Some(0.0)),
        ]));

        assert!(
            (route.length_m() - 2226.4).abs() < 1.0,
            "{}",
            route.length_m()
        );
        let middle = route.at(route.length_m() / 2.0).position;
        assert!((middle.lon_deg().abs() - 180.0).abs() < 1e-6);
    }

    #[test]
    fn works_in_the_southern_and_western_hemispheres() {
        let reference = normalize(&straight_route(35.0, 139.0, 101, 10.0, |d| Some(0.04 * d)));
        for (lat, lon) in [(35.0, -139.0), (-35.0, 139.0), (-35.0, -139.0)] {
            let route = normalize(&straight_route(lat, lon, 101, 10.0, |d| Some(0.04 * d)));
            assert!(
                (route.at(400.0).gradient - 0.04).abs() < 1e-6,
                "{lat},{lon}"
            );
            assert!(
                (route.length_m() - reference.length_m()).abs() < 5.0,
                "{lat},{lon}"
            );
        }
    }
}
