//! Shared domain primitives for 4-player and 3-player (sanma) Riichi Mahjong:
//! tiles, modes, seats, hands, melds, discards, walls, and player actions.

mod action;
mod discard;
mod error;
mod hand;
mod kita;
mod meld;
mod mode;
mod seat;
mod tile;
mod wall;

pub use action::{Action, Response};
pub use discard::{Discard, DiscardKind, Discards};
pub use error::CoreError;
pub use hand::Hand;
pub use kita::KitaTiles;
pub use meld::{Meld, MeldRef, Melds};
pub use mode::{GameMode, OpponentSeats, OpponentSeatsIter};
pub use seat::{Seat, SeatMap};
pub(crate) use tile::parse_mpsz_tokens;
pub use tile::{Suit, Tile, TileSet, TileType};
pub use wall::Wall;

#[cfg(test)]
mod test_support {
    use super::{Tile, TileType};
    use serde::{de::DeserializeOwned, Serialize};
    use std::fmt::Debug;

    pub(super) fn tile(tile_type: TileType, copy_index: u8) -> Tile {
        tile_type
            .with_copy(copy_index)
            .expect("test fixture requires a valid copy index")
    }

    pub(super) fn assert_round_trip<T>(value: &T)
    where
        T: Serialize + DeserializeOwned + PartialEq + Debug,
    {
        let json = serde_json::to_string(value).expect("serialize test value");
        let decoded: T = serde_json::from_str(&json).expect("deserialize test value");
        assert_eq!(&decoded, value);
    }
}
