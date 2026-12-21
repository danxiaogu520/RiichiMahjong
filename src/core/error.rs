use super::{GameMode, MeldRef, Seat, Tile, TileType};
use std::fmt;

/// Reason why a core tile, collection, notation, or wall could not be constructed or updated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CoreError {
    InvalidTileTypeIndex(u8),
    InvalidTileId(u8),
    NotWind(TileType),
    InvalidSeatForMode { seat: Seat, mode: GameMode },
    InvalidSeatMapLength(usize),
    DuplicateTile(Tile),
    TileNotInHand(Tile),
    HandNotSorted,
    InvalidChi,
    DifferentTileTypes,
    TooManyMelds,
    InvalidMeldIndex(usize),
    NotPon,
    KakanRequiresUpgrade,
    NotNorthTile(Tile),
    TooManyKitas,
    InvalidDiscardIndex(usize),
    DiscardAlreadyCalled(usize),
    MeldAlreadyReferenced(MeldRef),
    InvalidWallLength(usize),
    InvalidWallTile(Tile),
    InvalidWallPointers { front: usize, back: usize },
    InvalidTileSequence(String),
    InvalidNotation(String),
    LiveWallEmpty,
    RinshanEmpty,
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTileTypeIndex(index) => {
                write!(f, "tile type index {index} is outside 0..=33")
            }
            Self::InvalidTileId(id) => write!(f, "tile id {id} is outside 0..=135"),
            Self::NotWind(tile_type) => write!(f, "{tile_type} is not a seat wind"),
            Self::InvalidSeatForMode { seat, mode } => {
                write!(
                    f,
                    "seat {} is not active in {mode:?}",
                    seat.wind_tile_type()
                )
            }
            Self::InvalidSeatMapLength(len) => {
                write!(f, "expected 3 or 4 seat entries, found {len}")
            }
            Self::DuplicateTile(tile) => write!(f, "duplicate physical tile {}", tile.id()),
            Self::TileNotInHand(tile) => {
                write!(f, "physical tile {} is not in the hand", tile.id())
            }
            Self::HandNotSorted => f.write_str("hand tiles are not sorted by physical id"),
            Self::InvalidChi => {
                f.write_str("chi requires three consecutive tiles of one number suit")
            }
            Self::DifferentTileTypes => f.write_str("pon and kan require tiles of the same type"),
            Self::TooManyMelds => f.write_str("a player can have at most four melds"),
            Self::InvalidMeldIndex(index) => write!(f, "invalid meld index {index}"),
            Self::NotPon => f.write_str("only a pon can be upgraded to a kakan"),
            Self::KakanRequiresUpgrade => f.write_str("a kakan must upgrade an existing pon"),
            Self::NotNorthTile(tile) => {
                write!(f, "kita requires a north tile, found {}", tile.tile_type())
            }
            Self::TooManyKitas => f.write_str("a player can have at most four kita tiles"),
            Self::InvalidDiscardIndex(index) => write!(f, "invalid discard index {index}"),
            Self::DiscardAlreadyCalled(index) => {
                write!(f, "discard {index} has already been called")
            }
            Self::MeldAlreadyReferenced(meld_ref) => write!(
                f,
                "meld {} of seat {} already has a called discard in this history",
                meld_ref.meld_index,
                meld_ref.seat.index()
            ),
            Self::InvalidWallLength(len) => {
                write!(f, "expected 108 or 136 wall tiles, found {len}")
            }
            Self::InvalidWallTile(tile) => {
                write!(
                    f,
                    "tile {} ({}) does not belong to this wall's tile set",
                    tile.id(),
                    tile.tile_type()
                )
            }
            Self::InvalidWallPointers { front, back } => {
                write!(f, "invalid wall pointers front={front}, back={back}")
            }
            Self::InvalidTileSequence(detail) => write!(f, "invalid tile sequence: {detail}"),
            Self::InvalidNotation(detail) => write!(f, "invalid tile notation: {detail}"),
            Self::LiveWallEmpty => f.write_str("the live wall is empty"),
            Self::RinshanEmpty => f.write_str("no replacement tile remains"),
        }
    }
}

impl std::error::Error for CoreError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_preserve_the_offending_value() {
        let error = CoreError::InvalidWallPointers {
            front: 121,
            back: 131,
        };
        let as_error: &dyn std::error::Error = &error;
        assert_eq!(
            as_error.to_string(),
            "invalid wall pointers front=121, back=131"
        );
        assert!(as_error.source().is_none());
        assert_eq!(error.clone(), error);
    }
}
