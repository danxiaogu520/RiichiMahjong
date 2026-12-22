use super::tile::parse_mpsz_tokens;
use super::{CoreError, Tile};
use serde::{Deserialize, Deserializer, Serialize};
use std::str::FromStr;

/// Sorted concealed hand. The tile drawn on the current turn is held separately by the engine phase.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Hand(Vec<Tile>);

impl Hand {
    pub fn new(mut tiles: Vec<Tile>) -> Result<Self, CoreError> {
        tiles.sort_unstable();
        Self::from_sorted(tiles)
    }

    fn from_sorted(tiles: Vec<Tile>) -> Result<Self, CoreError> {
        for pair in tiles.windows(2) {
            match pair[0].cmp(&pair[1]) {
                std::cmp::Ordering::Equal => return Err(CoreError::DuplicateTile(pair[0])),
                std::cmp::Ordering::Greater => return Err(CoreError::HandNotSorted),
                std::cmp::Ordering::Less => {}
            }
        }
        Ok(Self(tiles))
    }

    pub fn tiles(&self) -> &[Tile] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, tile: Tile) -> bool {
        self.0.binary_search(&tile).is_ok()
    }

    pub fn insert(&mut self, tile: Tile) -> Result<(), CoreError> {
        match self.0.binary_search(&tile) {
            Ok(_) => Err(CoreError::DuplicateTile(tile)),
            Err(index) => {
                self.0.insert(index, tile);
                Ok(())
            }
        }
    }

    pub fn remove(&mut self, tile: Tile) -> Result<(), CoreError> {
        let index = self
            .0
            .binary_search(&tile)
            .map_err(|_| CoreError::TileNotInHand(tile))?;
        self.0.remove(index);
        Ok(())
    }

    pub fn counts(&self) -> [u8; 34] {
        let mut counts = [0; 34];
        for tile in &self.0 {
            counts[tile.tile_type().index()] += 1;
        }
        counts
    }
}

impl<'de> Deserialize<'de> for Hand {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tiles = Vec::<Tile>::deserialize(deserializer)?;
        Self::from_sorted(tiles).map_err(serde::de::Error::custom)
    }
}

impl FromStr for Hand {
    type Err = CoreError;

    /// Parses compact MPSZ notation (such as `"123m055p789s1122z"`) into a sorted physical [`Hand`].
    ///
    /// Red fives (`0m`/`0p`/`0s`) are allocated from low copy indices (`0, 1, ...`) and regular
    /// fives (`5m`/`5p`/`5s`) from high copy indices (`3, 2, ...`), matching [`crate::core::Wall::from_tile_sequence`]
    /// and all standard [`crate::rules::AkaDora`] presets.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let tokens = parse_mpsz_tokens(s)?;
        let mut next_lo = [0u8; 34];
        let mut next_hi = [3u8; 34];
        let mut tiles = Vec::with_capacity(tokens.len());

        for (kind, is_red) in tokens {
            let slot = kind.index();
            if next_lo[slot] > next_hi[slot] {
                return Err(CoreError::InvalidNotation(format!(
                    "more than four copies of {kind} in `{s}`"
                )));
            }
            let copy = if kind.is_number() && kind.ordinal() == 5 && !is_red {
                let c = next_hi[slot];
                if c == 0 {
                    next_lo[slot] = 4;
                } else {
                    next_hi[slot] -= 1;
                }
                c
            } else {
                let c = next_lo[slot];
                next_lo[slot] += 1;
                c
            };
            tiles.push(kind.with_copy(copy).expect("allocated copy within 0..=3"));
        }

        Self::new(tiles)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::{assert_round_trip, tile};
    use crate::core::TileType;

    #[test]
    fn construction_sorts_and_updates_preserve_physical_identity() {
        let red = tile(TileType::PIN_5, 0);
        let normal = tile(TileType::PIN_5, 1);
        let east = tile(TileType::EAST, 2);
        let mut hand = Hand::new(vec![east, normal]).expect("valid hand");
        hand.insert(red).expect("new physical tile");
        assert_eq!(hand.tiles(), &[red, normal, east]);
        assert_eq!(hand.len(), 3);
        assert!(hand.contains(normal));
        assert_eq!(hand.counts()[TileType::PIN_5.index()], 2);
        assert_eq!(hand.counts()[TileType::EAST.index()], 1);

        let before = hand.clone();
        assert_eq!(hand.insert(normal), Err(CoreError::DuplicateTile(normal)));
        assert_eq!(hand, before);

        hand.remove(red).expect("tile is present");
        assert!(hand.contains(normal));
        assert!(!hand.contains(red));
        assert_eq!(hand.remove(red), Err(CoreError::TileNotInHand(red)));
        assert_eq!(hand.tiles(), &[normal, east]);
        assert_round_trip(&hand);
    }

    #[test]
    fn empty_hand_and_four_distinct_copies_are_valid() {
        let mut hand = Hand::default();
        assert!(hand.is_empty());
        assert_eq!(hand.counts(), [0; 34]);
        for copy in (0..4).rev() {
            hand.insert(tile(TileType::CHUN, copy))
                .expect("distinct tile");
        }
        assert_eq!(hand.counts()[TileType::CHUN.index()], 4);
        assert_eq!(hand.len(), 4);
    }

    #[test]
    fn wire_input_must_already_be_sorted_and_unique() {
        let a = tile(TileType::MAN_1, 0);
        assert_eq!(Hand::new(vec![a, a]), Err(CoreError::DuplicateTile(a)));
        assert!(serde_json::from_str::<Hand>("[2,1]").is_err());
        assert!(serde_json::from_str::<Hand>("[1,1]").is_err());
        assert!(serde_json::from_str::<Hand>("[136]").is_err());
        let hand: Hand = serde_json::from_str("[0,1,135]").expect("canonical hand");
        assert_eq!(
            serde_json::to_string(&hand).expect("serialize hand"),
            "[0,1,135]"
        );
    }

    #[test]
    fn from_str_parses_mpsz_and_assigns_red_five_copies() {
        use crate::rules::AkaDora;

        let hand: Hand = "123m 055p 789s 11z".parse().expect("valid mpsz hand");
        assert_eq!(hand.len(), 11);
        let pin5s: Vec<_> = hand
            .tiles()
            .iter()
            .copied()
            .filter(|t| t.tile_type() == TileType::PIN_5)
            .collect();
        assert_eq!(pin5s.len(), 3);
        assert_eq!(
            pin5s
                .iter()
                .filter(|&&t| AkaDora::STANDARD_FOUR_PLAYER.is_aka(t))
                .count(),
            1
        );

        let two_reds: Hand = "00p".parse().expect("two red fives");
        assert_eq!(
            two_reds
                .tiles()
                .iter()
                .filter(|&&t| AkaDora::THREE_PLAYER_FOUR_RED.is_aka(t))
                .count(),
            2
        );

        assert_eq!("".parse::<Hand>(), Ok(Hand::default()));
        for invalid in ["123", "m", "0z", "8z", "11111m", "00555p"] {
            assert!(invalid.parse::<Hand>().is_err(), "{invalid}");
        }
    }
}
