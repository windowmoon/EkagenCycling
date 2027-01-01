//! Finding the nearest part of the road to a point.

use std::collections::HashMap;

/// The size of the lookup grid's cells, in metres.
const CELL_M: f64 = 64.0;

/// Every how many samples the coarse fallback looks at.
const COARSE_STEP: usize = 16;

/// The nearest point on the road to some position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Nearest {
    /// Horizontal distance from the position to the road's centre line, in
    /// metres.
    pub distance_m: f64,
    /// The road's elevation at that point, in metres.
    pub elevation_m: f64,
}

/// The road's centre line, indexed for nearest-point queries.
pub(crate) struct RoadIndex {
    /// Sample positions in the world plane: (east, north).
    points: Vec<[f64; 2]>,
    elevations_m: Vec<f64>,
    /// Sample indices by grid cell. Used for lookups only; results never
    /// depend on the map's iteration order.
    cells: HashMap<(i32, i32), Vec<u32>>,
}

impl RoadIndex {
    pub fn new(points: Vec<[f64; 2]>, elevations_m: Vec<f64>) -> Self {
        assert_eq!(points.len(), elevations_m.len());
        assert!(points.len() >= 2, "a road needs at least two samples");
        let mut cells: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
        for (index, point) in points.iter().enumerate() {
            cells.entry(cell_of(*point)).or_default().push(index as u32);
        }
        Self {
            points,
            elevations_m,
            cells,
        }
    }

    pub fn points(&self) -> &[[f64; 2]] {
        &self.points
    }

    pub fn elevations_m(&self) -> &[f64] {
        &self.elevations_m
    }

    /// The nearest point on the road within `max_distance_m` of `position`,
    /// if there is one.
    pub fn nearest_within(&self, position: [f64; 2], max_distance_m: f64) -> Option<Nearest> {
        let (cx, cy) = cell_of(position);
        let reach = (max_distance_m / CELL_M).ceil() as i32;
        // The best sample so far, as (squared distance, index). Ties go to
        // the lower index so that the answer is deterministic.
        let mut best: Option<(f64, u32)> = None;
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let Some(indices) = self.cells.get(&(cx + dx, cy + dy)) else {
                    continue;
                };
                for &index in indices {
                    let candidate = (
                        distance_squared(self.points[index as usize], position),
                        index,
                    );
                    if best.is_none_or(|current| candidate < current) {
                        best = Some(candidate);
                    }
                }
            }
        }
        let (_, index) = best?;
        let nearest = self.refine(index as usize, position);
        (nearest.distance_m <= max_distance_m).then_some(nearest)
    }

    /// The index of the road sample nearest to `position`, with its
    /// distance in metres, if one is within `max_distance_m`. Distances
    /// are to the samples, not to the line between them.
    pub fn nearest_sample_within(
        &self,
        position: [f64; 2],
        max_distance_m: f64,
    ) -> Option<(usize, f64)> {
        let (cx, cy) = cell_of(position);
        let reach = (max_distance_m / CELL_M).ceil() as i32;
        let mut best: Option<(f64, u32)> = None;
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                let Some(indices) = self.cells.get(&(cx + dx, cy + dy)) else {
                    continue;
                };
                for &index in indices {
                    let candidate = (
                        distance_squared(self.points[index as usize], position),
                        index,
                    );
                    if best.is_none_or(|current| candidate < current) {
                        best = Some(candidate);
                    }
                }
            }
        }
        let (squared, index) = best?;
        let distance_m = squared.sqrt();
        (distance_m <= max_distance_m).then_some((index as usize, distance_m))
    }

    /// The way the road runs at a sample, a unit vector (east, north).
    pub fn direction_at(&self, sample: usize) -> [f64; 2] {
        let last = self.points.len() - 1;
        let (a, b) = (
            self.points[sample.saturating_sub(1).min(last)],
            self.points[(sample + 1).min(last)],
        );
        let length = (b[0] - a[0]).hypot(b[1] - a[1]);
        if length > 0.0 {
            [(b[0] - a[0]) / length, (b[1] - a[1]) / length]
        } else {
            [0.0, 1.0]
        }
    }

    /// The nearest point on the road to `position`, however far away.
    ///
    /// Looks at every sixteenth sample first and then at the samples around
    /// the best of those, so on a road that doubles back it may settle on a
    /// slightly farther stretch. It is meant for the far-away fallback,
    /// where that does not matter.
    pub fn nearest_anywhere(&self, position: [f64; 2]) -> Nearest {
        let coarse = (0..self.points.len())
            .step_by(COARSE_STEP)
            .chain([self.points.len() - 1])
            .map(|index| (distance_squared(self.points[index], position), index))
            .fold(None, |best: Option<(f64, usize)>, candidate| {
                if best.is_none_or(|current| candidate < current) {
                    Some(candidate)
                } else {
                    best
                }
            })
            .expect("a road has samples")
            .1;
        let from = coarse.saturating_sub(COARSE_STEP);
        let to = (coarse + COARSE_STEP).min(self.points.len() - 1);
        let fine = (from..=to)
            .map(|index| (distance_squared(self.points[index], position), index))
            .fold((f64::INFINITY, from), |best, candidate| {
                if candidate < best { candidate } else { best }
            })
            .1;
        self.refine(fine, position)
    }

    /// Given the nearest sample, finds the nearest point on the two road
    /// segments that meet there.
    fn refine(&self, index: usize, position: [f64; 2]) -> Nearest {
        let mut best = Nearest {
            distance_m: distance_squared(self.points[index], position).sqrt(),
            elevation_m: self.elevations_m[index],
        };
        let segments = [
            index.checked_sub(1).map(|previous| (previous, index)),
            (index + 1 < self.points.len()).then_some((index, index + 1)),
        ];
        for (from, to) in segments.into_iter().flatten() {
            let (a, b) = (self.points[from], self.points[to]);
            let along = [b[0] - a[0], b[1] - a[1]];
            let length_squared = along[0] * along[0] + along[1] * along[1];
            if length_squared == 0.0 {
                continue;
            }
            let t = (((position[0] - a[0]) * along[0] + (position[1] - a[1]) * along[1])
                / length_squared)
                .clamp(0.0, 1.0);
            let closest = [a[0] + along[0] * t, a[1] + along[1] * t];
            let distance_m = distance_squared(closest, position).sqrt();
            if distance_m < best.distance_m {
                best = Nearest {
                    distance_m,
                    elevation_m: self.elevations_m[from]
                        + (self.elevations_m[to] - self.elevations_m[from]) * t,
                };
            }
        }
        best
    }
}

fn cell_of(point: [f64; 2]) -> (i32, i32) {
    (
        (point[0] / CELL_M).floor() as i32,
        (point[1] / CELL_M).floor() as i32,
    )
}

fn distance_squared(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (a[0] - b[0], a[1] - b[1]);
    dx * dx + dy * dy
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A straight road heading east along north = 0, climbing 1 m per
    /// 10 m, with a sample every 5 m.
    fn straight(length_m: f64) -> RoadIndex {
        let count = (length_m / 5.0) as usize + 1;
        let points = (0..count).map(|i| [i as f64 * 5.0, 0.0]).collect();
        let elevations = (0..count).map(|i| i as f64 * 0.5).collect();
        RoadIndex::new(points, elevations)
    }

    #[test]
    fn finds_the_distance_to_the_centre_line() {
        let road = straight(1000.0);
        // Between two samples, 12 m to the side.
        let nearest = road.nearest_within([502.5, 12.0], 50.0).expect("in range");
        assert!((nearest.distance_m - 12.0).abs() < 1e-9);
        assert!((nearest.elevation_m - 50.25).abs() < 1e-9);
    }

    #[test]
    fn respects_the_search_distance() {
        let road = straight(1000.0);
        assert!(road.nearest_within([500.0, 49.0], 50.0).is_some());
        assert!(road.nearest_within([500.0, 51.0], 50.0).is_none());
        assert!(road.nearest_within([5000.0, 0.0], 50.0).is_none());
    }

    #[test]
    fn measures_from_the_ends_of_the_road() {
        let road = straight(1000.0);
        let before = road.nearest_within([-30.0, 40.0], 100.0).expect("in range");
        assert!((before.distance_m - 50.0).abs() < 1e-9);
        assert_eq!(before.elevation_m, 0.0);
        let after = road
            .nearest_within([1030.0, -40.0], 100.0)
            .expect("in range");
        assert!((after.distance_m - 50.0).abs() < 1e-9);
        assert_eq!(after.elevation_m, 100.0);
    }

    #[test]
    fn works_across_cell_boundaries_and_negative_coordinates() {
        let points = (0..200)
            .map(|i| [-500.0 + i as f64 * 5.0, -300.0])
            .collect();
        let road = RoadIndex::new(points, vec![7.0; 200]);
        let nearest = road
            .nearest_within([-63.0, -250.0], 60.0)
            .expect("in range");
        assert!((nearest.distance_m - 50.0).abs() < 1e-9);
        assert_eq!(nearest.elevation_m, 7.0);
    }

    #[test]
    fn the_far_fallback_finds_the_road_from_any_distance() {
        let road = straight(10_000.0);
        let nearest = road.nearest_anywhere([4321.0, 2500.0]);
        assert!((nearest.distance_m - 2500.0).abs() < 1e-6);
        assert!((nearest.elevation_m - 432.1).abs() < 1e-6);
        // It agrees with the grid search where both apply.
        let near = road.nearest_within([777.0, 20.0], 100.0).expect("in range");
        assert_eq!(road.nearest_anywhere([777.0, 20.0]), near);
    }
}
