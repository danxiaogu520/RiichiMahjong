use serde::{Deserialize, Serialize};

use super::{Seat, TileSet};

const FOUR_SEATS: [Seat; 4] = [Seat::EAST, Seat::SOUTH, Seat::WEST, Seat::NORTH];
const THREE_SEATS: [Seat; 3] = [Seat::EAST, Seat::SOUTH, Seat::WEST];

/// Player-count mode. Determines the tile set (136 vs. 108 tiles), wall layout, and turn order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameMode {
    FourPlayer,
    ThreePlayer,
}

impl GameMode {
    pub const fn player_count(self) -> usize {
        match self {
            Self::FourPlayer => 4,
            Self::ThreePlayer => 3,
        }
    }

    pub(crate) const fn seat_count(self) -> u8 {
        self.player_count() as u8
    }

    pub const fn seats(self) -> &'static [Seat] {
        match self {
            Self::FourPlayer => &FOUR_SEATS,
            Self::ThreePlayer => &THREE_SEATS,
        }
    }

    pub const fn contains_seat(self, seat: Seat) -> bool {
        seat.index() < self.player_count()
    }

    pub const fn tile_set(self) -> TileSet {
        match self {
            Self::FourPlayer => TileSet::FourPlayer,
            Self::ThreePlayer => TileSet::ThreePlayer,
        }
    }

    pub const fn wall_len(self) -> usize {
        self.tile_set().tile_count()
    }

    pub const fn initial_live_end(self) -> usize {
        self.wall_len() - 14
    }

    pub const fn rinshan_count(self) -> usize {
        match self {
            Self::FourPlayer => 4,
            Self::ThreePlayer => 8,
        }
    }

    pub const fn allows_chi(self) -> bool {
        matches!(self, Self::FourPlayer)
    }

    /// Lists all other seats in turn order starting after `source` (3 seats in 4-player, 2 in 3-player).
    /// Panics for an inactive source. See [`Self::try_opponents_in_order`].
    pub const fn opponents_in_order(self, source: Seat) -> OpponentSeats {
        self.try_opponents_in_order(source).expect("inactive seat")
    }

    /// Other seats in turn order, or `None` if the source is inactive.
    pub const fn try_opponents_in_order(self, source: Seat) -> Option<OpponentSeats> {
        let Some(first) = source.try_next_in(self) else {
            return None;
        };
        let second = first.next_in(self);
        Some(match self {
            Self::FourPlayer => OpponentSeats::Three([first, second, second.next_in(self)]),
            Self::ThreePlayer => OpponentSeats::Two([first, second]),
        })
    }
}

/// Other active seats ordered by turn order starting after the source seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpponentSeats {
    Two([Seat; 2]),
    Three([Seat; 3]),
}

impl OpponentSeats {
    pub const fn as_slice(&self) -> &[Seat] {
        match self {
            Self::Two(seats) => seats,
            Self::Three(seats) => seats,
        }
    }

    pub fn iter(&self) -> std::iter::Copied<std::slice::Iter<'_, Seat>> {
        self.as_slice().iter().copied()
    }
}

impl IntoIterator for OpponentSeats {
    type Item = Seat;
    type IntoIter = OpponentSeatsIter;

    fn into_iter(self) -> Self::IntoIter {
        let (items, len) = match self {
            Self::Two([a, b]) => ([a, b, Seat::EAST], 2),
            Self::Three(seats) => (seats, 3),
        };
        OpponentSeatsIter {
            items,
            index: 0,
            len,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpponentSeatsIter {
    items: [Seat; 3],
    index: usize,
    len: usize,
}

impl Iterator for OpponentSeatsIter {
    type Item = Seat;

    fn next(&mut self) -> Option<Self::Item> {
        if self.index < self.len {
            let seat = self.items[self.index];
            self.index += 1;
            Some(seat)
        } else {
            None
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.len - self.index;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for OpponentSeatsIter {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::assert_round_trip;

    #[test]
    fn modes_expose_exact_seat_and_wall_geometry() {
        assert_eq!(GameMode::FourPlayer.player_count(), 4);
        assert_eq!(
            GameMode::FourPlayer.seats(),
            &[Seat::EAST, Seat::SOUTH, Seat::WEST, Seat::NORTH]
        );
        assert_eq!(GameMode::FourPlayer.wall_len(), 136);
        assert_eq!(GameMode::FourPlayer.initial_live_end(), 122);
        assert_eq!(GameMode::FourPlayer.rinshan_count(), 4);
        assert!(GameMode::FourPlayer.allows_chi());
        assert!(GameMode::FourPlayer.contains_seat(Seat::NORTH));

        assert_eq!(GameMode::ThreePlayer.player_count(), 3);
        assert_eq!(
            GameMode::ThreePlayer.seats(),
            &[Seat::EAST, Seat::SOUTH, Seat::WEST]
        );
        assert_eq!(GameMode::ThreePlayer.wall_len(), 108);
        assert_eq!(GameMode::ThreePlayer.initial_live_end(), 94);
        assert_eq!(GameMode::ThreePlayer.rinshan_count(), 8);
        assert!(!GameMode::ThreePlayer.allows_chi());
        assert!(!GameMode::ThreePlayer.contains_seat(Seat::NORTH));

        assert_eq!(
            GameMode::ThreePlayer
                .opponents_in_order(Seat::WEST)
                .as_slice(),
            &[Seat::EAST, Seat::SOUTH]
        );
        assert_eq!(
            GameMode::FourPlayer
                .opponents_in_order(Seat::WEST)
                .as_slice(),
            &[Seat::NORTH, Seat::EAST, Seat::SOUTH]
        );

        assert_eq!(
            serde_json::to_string(&GameMode::FourPlayer).unwrap(),
            "\"four_player\""
        );
        assert_eq!(
            serde_json::to_string(&GameMode::ThreePlayer).unwrap(),
            "\"three_player\""
        );
        assert_round_trip(&GameMode::FourPlayer);
        assert_round_trip(&GameMode::ThreePlayer);
    }
}
