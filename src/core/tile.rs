use super::CoreError;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Suit {
    Man,
    Pin,
    Sou,
    Wind,
    Dragon,
}

impl Suit {
    const fn first_index(self) -> u8 {
        match self {
            Self::Man => 0,
            Self::Pin => 9,
            Self::Sou => 18,
            Self::Wind => 27,
            Self::Dragon => 31,
        }
    }

    pub const fn tile_type_count(self) -> u8 {
        match self {
            Self::Man | Self::Pin | Self::Sou => 9,
            Self::Wind => 4,
            Self::Dragon => 3,
        }
    }

    pub fn tile_types(self) -> impl ExactSizeIterator<Item = TileType> + DoubleEndedIterator {
        let start = self.first_index();
        (start..start + self.tile_type_count()).map(TileType)
    }
}

/// Tile set used by a match. `ThreePlayer` removes `2m..=8m` (27 types / 108 tiles) while reusing physical IDs `0..=135`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TileSet {
    FourPlayer,
    ThreePlayer,
}

impl TileSet {
    pub const fn contains_type(self, tile_type: TileType) -> bool {
        match self {
            Self::FourPlayer => true,
            Self::ThreePlayer => {
                let index = tile_type.index();
                index == 0 || index >= 8
            }
        }
    }

    pub const fn contains_tile(self, tile: Tile) -> bool {
        self.contains_type(tile.tile_type())
    }

    pub const fn tile_type_count(self) -> usize {
        match self {
            Self::FourPlayer => 34,
            Self::ThreePlayer => 27,
        }
    }

    pub const fn tile_count(self) -> usize {
        self.tile_type_count() * 4
    }

    pub fn tile_types(self) -> impl Iterator<Item = TileType> {
        TileType::all().filter(move |&kind| self.contains_type(kind))
    }

    pub fn tiles(self) -> impl Iterator<Item = Tile> {
        (0u8..136)
            .filter_map(Tile::from_id)
            .filter(move |&tile| self.contains_tile(tile))
    }
}

/// One of the 34 tile types. Serializes as an integer in `0..=33`.
///
/// [`Self::index`] returns `usize` for indexing 34-element arrays directly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct TileType(u8);

impl TileType {
    pub const MAN_1: Self = Self(0);
    pub const MAN_2: Self = Self(1);
    pub const MAN_3: Self = Self(2);
    pub const MAN_4: Self = Self(3);
    pub const MAN_5: Self = Self(4);
    pub const MAN_6: Self = Self(5);
    pub const MAN_7: Self = Self(6);
    pub const MAN_8: Self = Self(7);
    pub const MAN_9: Self = Self(8);

    pub const PIN_1: Self = Self(9);
    pub const PIN_2: Self = Self(10);
    pub const PIN_3: Self = Self(11);
    pub const PIN_4: Self = Self(12);
    pub const PIN_5: Self = Self(13);
    pub const PIN_6: Self = Self(14);
    pub const PIN_7: Self = Self(15);
    pub const PIN_8: Self = Self(16);
    pub const PIN_9: Self = Self(17);

    pub const SOU_1: Self = Self(18);
    pub const SOU_2: Self = Self(19);
    pub const SOU_3: Self = Self(20);
    pub const SOU_4: Self = Self(21);
    pub const SOU_5: Self = Self(22);
    pub const SOU_6: Self = Self(23);
    pub const SOU_7: Self = Self(24);
    pub const SOU_8: Self = Self(25);
    pub const SOU_9: Self = Self(26);

    pub const EAST: Self = Self(27);
    pub const SOUTH: Self = Self(28);
    pub const WEST: Self = Self(29);
    pub const NORTH: Self = Self(30);
    pub const HAKU: Self = Self(31);
    pub const HATSU: Self = Self(32);
    pub const CHUN: Self = Self(33);

    pub const fn from_index(index: u8) -> Option<Self> {
        if index < 34 {
            Some(Self(index))
        } else {
            None
        }
    }

    pub const fn from_suit_ordinal(suit: Suit, ordinal: u8) -> Option<Self> {
        if ordinal == 0 || ordinal > suit.tile_type_count() {
            None
        } else {
            Some(Self(suit.first_index() + ordinal - 1))
        }
    }

    pub const fn index(self) -> usize {
        self.0 as usize
    }

    pub const fn suit(self) -> Suit {
        match self.0 {
            0..=8 => Suit::Man,
            9..=17 => Suit::Pin,
            18..=26 => Suit::Sou,
            27..=30 => Suit::Wind,
            _ => Suit::Dragon,
        }
    }

    pub const fn ordinal(self) -> u8 {
        self.0 - self.suit().first_index() + 1
    }

    pub fn all() -> impl ExactSizeIterator<Item = Self> + DoubleEndedIterator {
        (0u8..34).map(Self)
    }

    pub fn neighbor(self, offset: i8) -> Option<Self> {
        if self.is_honor() {
            return None;
        }
        let ordinal = self.ordinal().checked_add_signed(offset)?;
        Self::from_suit_ordinal(self.suit(), ordinal)
    }

    pub const fn is_number(self) -> bool {
        self.0 < 27
    }

    pub const fn is_honor(self) -> bool {
        !self.is_number()
    }

    pub const fn is_terminal(self) -> bool {
        self.is_number() && matches!(self.ordinal(), 1 | 9)
    }

    pub const fn is_terminal_or_honor(self) -> bool {
        self.is_terminal() || self.is_honor()
    }

    pub const fn is_simple(self) -> bool {
        !self.is_terminal_or_honor()
    }

    pub const fn with_copy(self, copy_index: u8) -> Option<Tile> {
        if copy_index < 4 {
            Some(Tile(self.0 * 4 + copy_index))
        } else {
            None
        }
    }
}

impl TryFrom<u8> for TileType {
    type Error = CoreError;

    fn try_from(index: u8) -> Result<Self, Self::Error> {
        Self::from_index(index).ok_or(CoreError::InvalidTileTypeIndex(index))
    }
}

impl fmt::Display for TileType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (ordinal, suffix) = match self.suit() {
            Suit::Man => (self.ordinal(), 'm'),
            Suit::Pin => (self.ordinal(), 'p'),
            Suit::Sou => (self.ordinal(), 's'),
            Suit::Wind => (self.ordinal(), 'z'),
            Suit::Dragon => (self.ordinal() + 4, 'z'),
        };
        write!(f, "{ordinal}{suffix}")
    }
}

impl FromStr for TileType {
    type Err = CoreError;

    /// Parses a single MPSZ tile type token (`"1m"`..`"9m"`, `"1p"`..`"9p"`, `"1s"`..`"9s"`, `"1z"`..`"7z"`).
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bytes = s.as_bytes();
        if bytes.len() != 2 {
            return Err(CoreError::InvalidNotation(format!(
                "expected a two-character tile token, got `{s}`"
            )));
        }
        let digit = bytes[0];
        let (base, max) = match bytes[1] {
            b'm' => (0u8, b'9'),
            b'p' => (9u8, b'9'),
            b's' => (18u8, b'9'),
            b'z' => (27u8, b'7'),
            _ => return Err(CoreError::InvalidNotation(format!("unknown suit in `{s}`"))),
        };
        if !(b'1'..=max).contains(&digit) {
            return Err(CoreError::InvalidNotation(format!("invalid rank in `{s}`")));
        }
        Ok(Self(base + (digit - b'1')))
    }
}

/// Parses compact MPSZ notation (for example `"123m055p789s11z"`) into `(TileType, is_red)` tokens.
///
/// ASCII whitespace between completed suit groups is ignored. `0m`/`0p`/`0s` represent red fives;
/// `0z` is rejected.
pub(crate) fn parse_mpsz_tokens(notation: &str) -> Result<Vec<(TileType, bool)>, CoreError> {
    let mut digits = Vec::new();
    let mut result = Vec::new();

    for ch in notation.chars() {
        if ch.is_ascii_whitespace() {
            if !digits.is_empty() {
                return Err(CoreError::InvalidNotation(format!(
                    "whitespace before suit suffix in `{notation}`"
                )));
            }
            continue;
        }
        if ch.is_ascii_digit() {
            digits.push(ch as u8 - b'0');
            continue;
        }
        let (base, is_honor) = match ch {
            'm' => (0u8, false),
            'p' => (9u8, false),
            's' => (18u8, false),
            'z' => (27u8, true),
            _ => {
                return Err(CoreError::InvalidNotation(format!(
                    "unexpected character `{ch}` in `{notation}`"
                )));
            }
        };
        if digits.is_empty() {
            return Err(CoreError::InvalidNotation(format!(
                "missing rank digits before suit `{ch}` in `{notation}`"
            )));
        }
        for digit in digits.drain(..) {
            if is_honor {
                if !(1..=7).contains(&digit) {
                    return Err(CoreError::InvalidNotation(format!(
                        "invalid honor rank `{digit}z` in `{notation}`"
                    )));
                }
                result.push((TileType(base + digit - 1), false));
            } else if digit == 0 {
                result.push((TileType(base + 4), true));
            } else {
                result.push((TileType(base + digit - 1), false));
            }
        }
    }

    if !digits.is_empty() {
        return Err(CoreError::InvalidNotation(format!(
            "trailing digits without a suit suffix in `{notation}`"
        )));
    }
    Ok(result)
}

/// A single physical tile with ID `tile_type * 4 + copy_index`, serialized as `0..=135`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct Tile(u8);

impl Tile {
    pub const fn from_id(id: u8) -> Option<Self> {
        if id < 136 {
            Some(Self(id))
        } else {
            None
        }
    }

    pub const fn id(self) -> u8 {
        self.0
    }

    pub const fn tile_type(self) -> TileType {
        TileType(self.0 / 4)
    }

    pub const fn copy_index(self) -> u8 {
        self.0 % 4
    }
}

impl TryFrom<u8> for Tile {
    type Error = CoreError;

    fn try_from(id: u8) -> Result<Self, Self::Error> {
        Self::from_id(id).ok_or(CoreError::InvalidTileId(id))
    }
}

pub(super) fn check_unique(tiles: impl IntoIterator<Item = Tile>) -> Result<(), CoreError> {
    let mut seen = [false; 136];
    for tile in tiles {
        let slot = &mut seen[usize::from(tile.id())];
        if *slot {
            return Err(CoreError::DuplicateTile(tile));
        }
        *slot = true;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::assert_round_trip;

    #[test]
    fn suits_cover_all_types_in_index_order() {
        let suits = [Suit::Man, Suit::Pin, Suit::Sou, Suit::Wind, Suit::Dragon];
        let expected_counts = [9, 9, 9, 4, 3];
        let mut index = 0;
        for (suit, count) in suits.into_iter().zip(expected_counts) {
            assert_eq!(suit.tile_type_count(), count);
            assert_eq!(suit.tile_types().len(), usize::from(count));
            assert_eq!(TileType::from_suit_ordinal(suit, 0), None);
            assert_eq!(TileType::from_suit_ordinal(suit, count + 1), None);
            assert_eq!(TileType::from_suit_ordinal(suit, u8::MAX), None);
            for (ordinal, kind) in (1..=count).zip(suit.tile_types()) {
                assert_eq!(kind.index(), usize::from(index));
                assert_eq!(TileType::from_index(index), Some(kind));
                assert_eq!(kind.suit(), suit);
                assert_eq!(kind.ordinal(), ordinal);
                assert_eq!(TileType::from_suit_ordinal(suit, ordinal), Some(kind));
                index += 1;
            }
            assert_round_trip(&suit);
        }
        assert_eq!(index, 34);
        assert_eq!(TileType::all().len(), 34);
        assert_eq!(TileType::all().last(), Some(TileType::CHUN));
        assert_eq!(TileType::from_index(34), None);
        assert_eq!(TileType::from_index(u8::MAX), None);
    }

    #[test]
    fn display_uses_seven_honor_ordinals_only_for_notation() {
        for kind in TileType::all() {
            let expected = match kind.index() {
                i @ 0..=8 => format!("{}m", i + 1),
                i @ 9..=17 => format!("{}p", i - 8),
                i @ 18..=26 => format!("{}s", i - 17),
                i => format!("{}z", i - 26),
            };
            assert_eq!(kind.to_string(), expected);
        }
        assert_eq!(TileType::HAKU.ordinal(), 1);
    }

    #[test]
    fn tile_type_from_str_round_trips_display() {
        for kind in TileType::all() {
            assert_eq!(kind.to_string().parse::<TileType>(), Ok(kind));
        }
        for invalid in ["", "1", "10m", "0m", "0z", "8z", "9z", "1x", "1M", " 1m"] {
            assert!(invalid.parse::<TileType>().is_err(), "{invalid}");
        }
    }

    #[test]
    fn neighbors_and_predicates_respect_suit_boundaries() {
        for kind in TileType::all() {
            let ordinal = kind.ordinal();
            assert_eq!(kind.is_number(), kind.index() < 27);
            assert_eq!(kind.is_honor(), !kind.is_number());
            assert_eq!(
                kind.is_terminal(),
                kind.is_number() && matches!(ordinal, 1 | 9)
            );
            assert_eq!(
                kind.is_terminal_or_honor(),
                kind.is_terminal() || kind.is_honor()
            );
            assert_eq!(kind.is_simple(), !kind.is_terminal_or_honor());
            for offset in i8::MIN..=i8::MAX {
                let target = i16::from(ordinal) + i16::from(offset);
                let expected = if kind.is_number() && (1..=9).contains(&target) {
                    TileType::from_suit_ordinal(kind.suit(), target as u8)
                } else {
                    None
                };
                assert_eq!(kind.neighbor(offset), expected);
            }
        }
    }

    #[test]
    fn physical_ids_round_trip() {
        for id in 0..136 {
            let tile = Tile::from_id(id).expect("valid test id");
            assert_eq!(tile.id(), id);
            assert_eq!(tile.copy_index(), id % 4);
            assert_eq!(tile.tile_type().index(), usize::from(id / 4));
            assert_eq!(tile.tile_type().with_copy(tile.copy_index()), Some(tile));
            assert_eq!(
                serde_json::to_string(&tile).expect("serialize tile"),
                id.to_string()
            );
            assert_round_trip(&tile);
            assert_round_trip(&tile.tile_type());
        }
        assert_eq!(Tile::from_id(136), None);
        assert_eq!(TileType::CHUN.with_copy(4), None);
        assert_eq!(TileType::CHUN.with_copy(u8::MAX), None);
    }

    #[test]
    fn deserialization_rejects_out_of_range_and_non_integer_ids() {
        for json in ["34", "255", "256", "-1", "1.5", "\"1\"", "null"] {
            assert!(serde_json::from_str::<TileType>(json).is_err(), "{json}");
        }
        for json in ["136", "255", "256", "-1", "1.5", "\"1\"", "null"] {
            assert!(serde_json::from_str::<Tile>(json).is_err(), "{json}");
        }
        assert!(serde_json::from_str::<Suit>("\"winds\"").is_err());
    }
}
