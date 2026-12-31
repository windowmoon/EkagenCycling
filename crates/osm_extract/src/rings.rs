//! Putting rings together and cutting them to size.

use std::collections::HashMap;

use crate::model::Coord;

/// Joins ways end to end into closed rings.
///
/// A multipolygon's outline is often split over several ways, in any order
/// and direction. Each way is a list of node identifiers. Ways that cannot
/// be joined into a closed ring (because part of the outline is missing)
/// are left out; the rings that do close are still returned.
///
/// The result does not depend on the order of `ways` beyond which ring
/// comes first: joining always continues with the lowest-numbered unused
/// way at a node.
pub(crate) fn assemble_rings(ways: &[&[i64]]) -> Vec<Vec<i64>> {
    let mut rings = Vec::new();
    let mut used = vec![false; ways.len()];
    // For each end node, the ways that start or end there.
    let mut ends: HashMap<i64, Vec<usize>> = HashMap::new();
    for (index, way) in ways.iter().enumerate() {
        if let (Some(&first), Some(&last)) = (way.first(), way.last())
            && way.len() >= 2
        {
            ends.entry(first).or_default().push(index);
            if last != first {
                ends.entry(last).or_default().push(index);
            }
        }
    }

    for start in 0..ways.len() {
        if used[start] || ways[start].len() < 2 {
            continue;
        }
        used[start] = true;
        let mut ring: Vec<i64> = ways[start].to_vec();
        loop {
            let (first, last) = (ring[0], ring[ring.len() - 1]);
            if first == last {
                if ring.len() >= 4 {
                    rings.push(ring);
                }
                break;
            }
            // Continue with an unused way that touches the open end.
            let next = ends
                .get(&last)
                .and_then(|candidates| candidates.iter().copied().find(|&index| !used[index]));
            let Some(next) = next else {
                break; // The outline is incomplete.
            };
            used[next] = true;
            let way = ways[next];
            if way[0] == last {
                ring.extend_from_slice(&way[1..]);
            } else {
                ring.extend(way.iter().rev().skip(1));
            }
        }
    }
    rings
}

/// Cuts a closed ring to the box `south..north`, `west..east` (in degrees
/// times ten million). Returns `None` if nothing of the ring is inside.
///
/// Where the ring leaves the box, the result runs along the box's edge
/// instead. A ring that is concave can come out with edges that double
/// back along the box's edge; these enclose no area and do no harm when
/// the ring is filled.
pub(crate) fn clip_ring(ring: &[Coord], bounds: [i64; 4]) -> Option<Vec<Coord>> {
    let [south, west, north, east] = bounds;
    // Work with open rings of (lat, lon) in i64 to avoid overflow.
    let mut points: Vec<[i64; 2]> = ring
        .iter()
        .map(|coord| [i64::from(coord.lat_e7), i64::from(coord.lon_e7)])
        .collect();
    if points.len() >= 2 && points.first() == points.last() {
        points.pop();
    }
    if points.len() < 3 {
        return None;
    }
    // Entirely inside: nothing to do.
    let inside_all = points
        .iter()
        .all(|p| p[0] >= south && p[0] <= north && p[1] >= west && p[1] <= east);
    if !inside_all {
        // One pass per edge of the box (Sutherland–Hodgman).
        for (axis, limit, keep_greater) in [
            (0, south, true),
            (0, north, false),
            (1, west, true),
            (1, east, false),
        ] {
            points = clip_against(&points, axis, limit, keep_greater);
            if points.len() < 3 {
                return None;
            }
        }
    }
    let mut clipped: Vec<Coord> = points
        .iter()
        .map(|p| Coord {
            lat_e7: p[0] as i32,
            lon_e7: p[1] as i32,
        })
        .collect();
    clipped.dedup();
    if clipped.len() >= 2 && clipped.first() == clipped.last() {
        clipped.pop();
    }
    if clipped.len() < 3 {
        return None;
    }
    clipped.push(clipped[0]);
    Some(clipped)
}

/// Keeps the part of an open ring on one side of a line of constant
/// latitude (`axis` 0) or longitude (`axis` 1).
fn clip_against(points: &[[i64; 2]], axis: usize, limit: i64, keep_greater: bool) -> Vec<[i64; 2]> {
    let inside = |p: &[i64; 2]| {
        if keep_greater {
            p[axis] >= limit
        } else {
            p[axis] <= limit
        }
    };
    let crossing = |a: &[i64; 2], b: &[i64; 2]| {
        let other = 1 - axis;
        // Exact enough in 128 bits; coordinates are below 2^31.
        let numerator = i128::from(b[other] - a[other]) * i128::from(limit - a[axis]);
        let value = a[other] + (numerator / i128::from(b[axis] - a[axis])) as i64;
        let mut point = [0; 2];
        point[axis] = limit;
        point[other] = value;
        point
    };
    let mut output = Vec::with_capacity(points.len() + 4);
    let mut previous = &points[points.len() - 1];
    for current in points {
        match (inside(previous), inside(current)) {
            (true, true) => output.push(*current),
            (true, false) => output.push(crossing(previous, current)),
            (false, true) => {
                output.push(crossing(previous, current));
                output.push(*current);
            }
            (false, false) => {}
        }
        previous = current;
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(lat: i32, lon: i32) -> Coord {
        Coord {
            lat_e7: lat,
            lon_e7: lon,
        }
    }

    /// Twice the signed area of a closed ring.
    fn doubled_area(ring: &[Coord]) -> i64 {
        ring.windows(2)
            .map(|pair| {
                i64::from(pair[0].lon_e7) * i64::from(pair[1].lat_e7)
                    - i64::from(pair[1].lon_e7) * i64::from(pair[0].lat_e7)
            })
            .sum()
    }

    #[test]
    fn a_closed_way_is_a_ring() {
        let way: &[i64] = &[1, 2, 3, 1];
        assert_eq!(assemble_rings(&[way]), [vec![1, 2, 3, 1]]);
    }

    #[test]
    fn ways_are_joined_in_any_order_and_direction() {
        // A square 1-2-3-4 split into three ways, one of them backwards.
        let ways: [&[i64]; 3] = [&[1, 2], &[4, 3, 2], &[4, 1]];
        let rings = assemble_rings(&ways);
        assert_eq!(rings.len(), 1);
        assert_eq!(rings[0], [1, 2, 3, 4, 1]);
    }

    #[test]
    fn several_rings_are_kept_apart() {
        let ways: [&[i64]; 4] = [&[1, 2, 3], &[10, 11, 12, 10], &[3, 4, 1], &[20, 21]];
        let rings = assemble_rings(&ways);
        assert_eq!(rings.len(), 2);
        assert!(rings.contains(&vec![1, 2, 3, 4, 1]));
        assert!(rings.contains(&vec![10, 11, 12, 10]));
    }

    #[test]
    fn incomplete_outlines_are_left_out() {
        let ways: [&[i64]; 2] = [&[1, 2, 3], &[3, 4]];
        assert!(assemble_rings(&ways).is_empty());
        // Degenerate input does not panic.
        let odd: [&[i64]; 3] = [&[], &[7], &[5, 5]];
        assert!(assemble_rings(&odd).is_empty());
    }

    #[test]
    fn a_ring_inside_the_box_is_unchanged() {
        let ring = [c(1, 1), c(1, 5), c(5, 5), c(5, 1), c(1, 1)];
        assert_eq!(clip_ring(&ring, [0, 0, 10, 10]), Some(ring.to_vec()));
    }

    #[test]
    fn a_ring_outside_the_box_disappears() {
        let ring = [c(20, 20), c(20, 30), c(30, 30), c(20, 20)];
        assert_eq!(clip_ring(&ring, [0, 0, 10, 10]), None);
    }

    #[test]
    fn a_ring_across_the_edge_is_cut_along_it() {
        // A 10 × 10 square from (0,0) to (10,10), box from 5 to 20.
        let ring = [c(0, 0), c(0, 10), c(10, 10), c(10, 0), c(0, 0)];
        let clipped = clip_ring(&ring, [5, 5, 20, 20]).expect("partly inside");
        assert_eq!(clipped.first(), clipped.last());
        assert!(
            clipped
                .iter()
                .all(|p| (5..=10).contains(&p.lat_e7) && (5..=10).contains(&p.lon_e7))
        );
        // A 5 × 5 square remains.
        assert_eq!(doubled_area(&clipped).abs(), 2 * 25);
    }

    #[test]
    fn a_box_inside_a_large_ring_gives_the_box() {
        // A huge forest around a small area of interest.
        let ring = [
            c(-100, -100),
            c(-100, 100),
            c(100, 100),
            c(100, -100),
            c(-100, -100),
        ];
        let clipped = clip_ring(&ring, [-5, -5, 5, 5]).expect("the box is inside");
        assert_eq!(doubled_area(&clipped).abs(), 2 * 100);
    }

    #[test]
    fn real_sized_coordinates_do_not_overflow() {
        let ring = [
            c(380_000_000, 1_400_000_000),
            c(380_000_000, 1_410_000_000),
            c(390_000_000, 1_410_000_000),
            c(390_000_000, 1_400_000_000),
            c(380_000_000, 1_400_000_000),
        ];
        let bounds = [384_000_000, 1_404_000_000, 386_000_000, 1_406_000_000];
        let clipped = clip_ring(&ring, bounds).expect("the box is inside");
        assert_eq!(doubled_area(&clipped).abs(), 2 * 2_000_000i64 * 2_000_000);
    }

    #[test]
    fn degenerate_rings_disappear() {
        assert_eq!(clip_ring(&[], [0, 0, 10, 10]), None);
        assert_eq!(
            clip_ring(&[c(1, 1), c(2, 2), c(1, 1)], [0, 0, 10, 10]),
            None
        );
    }
}
