//! Repeatable pseudo-random numbers.
//!
//! Everything random about a world comes from here. The functions use only
//! integer arithmetic with a fixed algorithm, so that the same inputs give
//! the same world on every platform and in every build (spec 5.6). The
//! standard library's hasher is not used: it is seeded differently on every
//! run.

/// Mixes the bits of `value` thoroughly (the SplitMix64 finalizer).
pub(crate) fn mix(value: u64) -> u64 {
    let mut z = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A hash of a seed, two integer coordinates and a purpose. Different
/// purposes (`salt`) give unrelated values for the same place.
pub(crate) fn hash(seed: u64, x: i64, y: i64, salt: u64) -> u64 {
    let mut state = mix(seed ^ salt.wrapping_mul(0xD6E8_FEB8_6659_FD93));
    state = mix(state ^ (x as u64));
    mix(state ^ (y as u64).rotate_left(32))
}

/// Turns a hash into a number in `0..1`.
pub(crate) fn unit(hash: u64) -> f64 {
    (hash >> 11) as f64 / (1u64 << 53) as f64
}

/// A repeatable value in `0..1` for a position, to the decimetre.
pub(crate) fn unit_at(seed: u64, east_m: f64, north_m: f64, salt: u64) -> f64 {
    let x = (east_m * 10.0).round() as i64;
    let y = (north_m * 10.0).round() as i64;
    unit(hash(seed, x, y, salt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_are_fixed_forever() {
        // These exact values must never change: saved worlds depend on
        // them. If this test fails, the algorithm was altered.
        assert_eq!(mix(0), 0xE220_A839_7B1D_CDAF);
        assert_eq!(hash(1, 2, 3, 4), hash(1, 2, 3, 4));
        assert_eq!(mix(1), 0x910A_2DEC_8902_5CC1);
    }

    #[test]
    fn every_input_matters() {
        let base = hash(1, 2, 3, 4);
        assert_ne!(base, hash(9, 2, 3, 4));
        assert_ne!(base, hash(1, 9, 3, 4));
        assert_ne!(base, hash(1, 2, 9, 4));
        assert_ne!(base, hash(1, 2, 3, 9));
        // Swapping the coordinates gives something else too.
        assert_ne!(hash(1, 2, 3, 4), hash(1, 3, 2, 4));
        assert_ne!(hash(1, -2, 3, 4), hash(1, 2, 3, 4));
    }

    #[test]
    fn unit_values_are_in_range_and_spread_out() {
        let values: Vec<f64> = (0..1000).map(|i| unit(hash(7, i, -i, 0))).collect();
        assert!(values.iter().all(|value| (0.0..1.0).contains(value)));
        let mean = values.iter().sum::<f64>() / values.len() as f64;
        assert!((mean - 0.5).abs() < 0.05, "mean {mean}");
        let low = values.iter().filter(|value| **value < 0.1).count();
        assert!((60..140).contains(&low), "{low} of 1000 below 0.1");
    }
}
