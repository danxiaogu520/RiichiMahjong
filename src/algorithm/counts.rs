use std::fmt;
use std::str::FromStr;

use crate::core::{parse_mpsz_tokens, CoreError, Hand, Tile, TileType};

/// Tile counts across all 34 tile types for a concealed hand.
///
/// Holds at most 4 copies of each tile type and at most 14 tiles in total.
/// Empty hands and intermediate counts during construction are permitted;
/// query functions validate the `3n + 1` or `3n + 2` hand sizes they require.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileCounts([u8; 34]);

impl Default for TileCounts {
    fn default() -> Self {
        Self([0; 34])
    }
}

impl TileCounts {
    pub fn from_array(counts: [u8; 34]) -> Option<Self> {
        if counts.iter().any(|&count| count > 4) {
            return None;
        }
        // 单种上限已校验，34 种牌相加最大为 136。
        if counts.iter().sum::<u8>() > 14 {
            return None;
        }
        Some(Self(counts))
    }

    pub fn from_hand(hand: &Hand) -> Option<Self> {
        // Hand already guarantees distinct physical copies, so no kind
        // can exceed four. Only the concealed size still needs checking.
        (hand.len() <= 14).then(|| Self(hand.counts()))
    }

    /// Constructs counts from physical tiles. Distinct copies of the same type may coexist,
    /// while duplicate physical tile IDs are rejected.
    pub fn from_tiles(tiles: &[Tile]) -> Option<Self> {
        if tiles.len() > 14 {
            return None;
        }

        let mut copies = [0u8; 34];
        let mut counts = [0u8; 34];
        for &tile in tiles {
            let index = tile.tile_type().index();
            let bit = 1u8 << tile.copy_index();
            if copies[index] & bit != 0 {
                return None;
            }
            copies[index] |= bit;
            counts[index] += 1;
        }
        Some(Self(counts))
    }

    pub fn get(&self, tile: TileType) -> u8 {
        self.0[tile.index()]
    }

    pub fn as_array(&self) -> &[u8; 34] {
        &self.0
    }

    // Keep the byte reduction separate from the base-5 suit lookups.
    // Merging the two can turn the vectorized sum into 34 scalar loads
    // whose values have to be spilled until the lookups use them.
    #[inline(never)]
    pub fn total(&self) -> u8 {
        self.0.iter().sum()
    }

    /// Adds one tile of the given type. Returns `None` without mutating if the per-type
    /// limit (4) or total hand limit (14) would be exceeded.
    pub fn add(&mut self, tile: TileType) -> Option<()> {
        if self.get(tile) == 4 || self.total() == 14 {
            return None;
        }
        self.0[tile.index()] += 1;
        Some(())
    }

    /// Removes one tile of the given type. Returns `None` without mutating if absent.
    pub fn remove(&mut self, tile: TileType) -> Option<()> {
        let count = &mut self.0[tile.index()];
        *count = count.checked_sub(1)?;
        Some(())
    }

    pub(super) fn is_before_draw(&self) -> bool {
        self.total() % 3 == 1
    }
}

impl fmt::Display for TileCounts {
    /// Formats the counts in compact MPSZ notation (for example `"123m456p789s11z"`).
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (start, len, suffix) in [(0, 9, 'm'), (9, 9, 'p'), (18, 9, 's'), (27, 7, 'z')] {
            let mut wrote = false;
            for offset in 0..len {
                let count = self.0[start + offset];
                for _ in 0..count {
                    write!(f, "{}", offset + 1)?;
                    wrote = true;
                }
            }
            if wrote {
                write!(f, "{suffix}")?;
            }
        }
        Ok(())
    }
}

impl FromStr for TileCounts {
    type Err = CoreError;

    /// Parses compact MPSZ notation (such as `"123m055p789s1122z"`) into [`TileCounts`].
    ///
    /// Red fives (`0m`/`0p`/`0s`) are counted as regular fives. Rejects hands with more than
    /// 4 copies of any tile type or more than 14 tiles in total.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let tokens = parse_mpsz_tokens(s)?;
        if tokens.len() > 14 {
            return Err(CoreError::InvalidNotation(format!(
                "hand has {} tiles (maximum 14) in `{s}`",
                tokens.len()
            )));
        }
        let mut counts = [0u8; 34];
        for (kind, _) in tokens {
            let slot = &mut counts[kind.index()];
            if *slot == 4 {
                return Err(CoreError::InvalidNotation(format!(
                    "more than four copies of {kind} in `{s}`"
                )));
            }
            *slot += 1;
        }
        Ok(Self(counts))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::algorithm::test_support::hand;

    #[test]
    fn validates_each_count_and_the_full_hand_size() {
        assert_eq!(TileCounts::default().as_array(), &[0; 34]);
        assert_eq!(TileCounts::from_array([0; 34]), Some(TileCounts::default()));

        let mut counts = [0; 34];
        counts[0] = 5;
        assert_eq!(TileCounts::from_array(counts), None);
        assert_eq!(TileCounts::from_array([u8::MAX; 34]), None);
        assert_eq!(TileCounts::from_array([4; 34]), None);

        let full = hand("123456789m12344p");
        assert_eq!(full.total(), 14);
        assert_eq!(TileCounts::from_array(*full.as_array()), Some(full));
        let mut too_many = *full.as_array();
        too_many[TileType::EAST.index()] = 1;
        assert_eq!(TileCounts::from_array(too_many), None);
    }

    #[test]
    fn failed_updates_are_atomic_and_successful_updates_are_reversible() {
        let mut counts = hand("1111m");
        let before = counts;
        assert_eq!(counts.add(TileType::MAN_1), None);
        assert_eq!(counts.remove(TileType::CHUN), None);
        assert_eq!(counts, before);

        assert_eq!(counts.remove(TileType::MAN_1), Some(()));
        assert_eq!(counts.get(TileType::MAN_1), 3);
        assert_eq!(counts.add(TileType::MAN_1), Some(()));
        assert_eq!(counts, before);

        let mut full = hand("123456789m12344p");
        let before = full;
        assert_eq!(full.add(TileType::CHUN), None);
        assert_eq!(full, before);
    }

    #[test]
    fn physical_input_checks_identity_and_merges_red_fives() {
        let red = TileType::PIN_5.with_copy(0).expect("red five");
        let normal = TileType::PIN_5.with_copy(1).expect("normal five");
        let east = TileType::EAST.with_copy(2).expect("east");
        let tiles = [normal, east, red];

        let counts = TileCounts::from_tiles(&tiles).expect("distinct tiles");
        assert_eq!(counts, hand("55p1z"));
        assert_eq!(TileCounts::from_tiles(&[red, normal, red]), None);
        let physical_hand = Hand::new(tiles.to_vec()).expect("valid hand");
        assert_eq!(TileCounts::from_hand(&physical_hand), Some(counts));

        let fifteen: Vec<_> = (0..15)
            .map(|id| Tile::from_id(id).expect("valid id"))
            .collect();
        assert_eq!(TileCounts::from_tiles(&fifteen), None);
        let oversized_hand = Hand::new(fifteen).expect("distinct physical tiles");
        assert_eq!(TileCounts::from_hand(&oversized_hand), None);
    }

    #[test]
    fn mpsz_from_str_and_display_round_trip() {
        let counts: TileCounts = "123m 055p 789s 1122z".parse().expect("valid mpsz");
        assert_eq!(counts.total(), 13);
        assert_eq!(counts.get(TileType::PIN_5), 3);
        assert_eq!(counts.to_string(), "123m555p789s1122z");
        assert_eq!(counts.to_string().parse::<TileCounts>(), Ok(counts));
        assert_eq!("".parse::<TileCounts>(), Ok(TileCounts::default()));

        for invalid in [
            "123",
            "m",
            "0z",
            "8z",
            "12 m",
            "11111m",
            "123456789m123456p",
        ] {
            assert!(invalid.parse::<TileCounts>().is_err(), "{invalid}");
        }
    }
}
