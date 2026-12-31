//! A quick hasher for what every NPC looks up as it decides, with keys that are
//! a few numbers of the game's own. The default one is for keys that somebody
//! may choose to be slow, and took longer than the rest of the lookup.

use std::hash::{BuildHasherDefault, Hasher};

#[derive(Clone, Copy, Default)]
pub struct Mix(u64);

/// Builds a [`Mix`] for a map.
pub type Mixed = BuildHasherDefault<Mix>;

impl Hasher for Mix {
    fn write(&mut self, bytes: &[u8]) {
        for part in bytes.chunks(8) {
            let mut whole = [0; 8];
            whole[..part.len()].copy_from_slice(part);
            self.write_u64(u64::from_ne_bytes(whole));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }

    fn write_i64(&mut self, n: i64) {
        self.write_u64(n as u64);
    }

    fn write_isize(&mut self, n: isize) {
        self.write_u64(n as u64);
    }

    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }

    fn finish(&self) -> u64 {
        // A product's low bits, which choose the place, know only low bits.
        self.0 ^ (self.0 >> 32)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::hash::BuildHasher;

    use super::*;

    #[test]
    fn numbers_that_are_alike_go_to_places_of_their_own() {
        // As entities are: a count, or a count above something fixed.
        for shift in [0, 8, 32] {
            let places = (0..1024u64).map(|n| Mixed::default().hash_one(n << shift) % 4096);
            let places = places.collect::<HashSet<_>>().len();
            assert!(places > 700, "{places} places for shift {shift}");
        }
    }
}
