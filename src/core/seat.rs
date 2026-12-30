use std::ops::{Index, IndexMut};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::{CoreError, GameMode, TileType};

// A seat can only be a wind. The four discriminants let Option<Seat> and
// Option<MeldRef> use an unused value for None, including in every discard.
#[repr(u8)]
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Wind {
    East = TileType::EAST.index() as u8,
    South = TileType::SOUTH.index() as u8,
    West = TileType::WEST.index() as u8,
    North = TileType::NORTH.index() as u8,
}

/// Fixed table seat across an entire match. Serializes as a wind tile index; array indexing uses [`Self::index`].
/// Four-player games use East, South, West, and North; three-player games use East, South, and West.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize)]
#[serde(try_from = "TileType")]
pub struct Seat(Wind);

impl std::fmt::Debug for Seat {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Seat").field(&self.wind_tile_type()).finish()
    }
}

impl Serialize for Seat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_newtype_struct("Seat", &self.wind_tile_type())
    }
}

impl Seat {
    pub const EAST: Self = Self(Wind::East);
    pub const SOUTH: Self = Self(Wind::South);
    pub const WEST: Self = Self(Wind::West);
    pub const NORTH: Self = Self(Wind::North);

    pub const fn index(self) -> usize {
        self.0 as usize - TileType::EAST.index()
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(Self::EAST),
            1 => Some(Self::SOUTH),
            2 => Some(Self::WEST),
            3 => Some(Self::NORTH),
            _ => None,
        }
    }

    pub const fn from_index_in(index: usize, mode: GameMode) -> Option<Self> {
        if index < mode.player_count() {
            Self::from_index(index)
        } else {
            None
        }
    }

    /// Next active seat, or `None` if this seat is inactive.
    pub const fn try_next_in(self, mode: GameMode) -> Option<Self> {
        if !mode.contains_seat(self) {
            return None;
        }
        Some(mode.seats()[(self.index() + 1) % mode.player_count()])
    }

    /// Panics for an inactive seat. Use [`Self::try_next_in`] for external input.
    pub const fn next_in(self, mode: GameMode) -> Self {
        self.try_next_in(mode).expect("inactive seat")
    }

    /// Previous active seat, or `None` if this seat is inactive.
    pub const fn try_prev_in(self, mode: GameMode) -> Option<Self> {
        if !mode.contains_seat(self) {
            return None;
        }
        let n = mode.player_count();
        Some(mode.seats()[(self.index() + n - 1) % n])
    }

    /// Panics for an inactive seat. Use [`Self::try_prev_in`] for external input.
    pub const fn prev_in(self, mode: GameMode) -> Self {
        self.try_prev_in(mode).expect("inactive seat")
    }

    /// Starting wind tile corresponding to this fixed seat.
    pub const fn wind_tile_type(self) -> TileType {
        match self.0 {
            Wind::East => TileType::EAST,
            Wind::South => TileType::SOUTH,
            Wind::West => TileType::WEST,
            Wind::North => TileType::NORTH,
        }
    }

    /// Turn-order steps from `from` to `self`, or `None` if either seat is inactive.
    pub const fn try_distance_from_in(self, from: Self, mode: GameMode) -> Option<u8> {
        if !mode.contains_seat(self) || !mode.contains_seat(from) {
            return None;
        }
        let n = mode.seat_count();
        Some((self.index() as u8 + n - from.index() as u8) % n)
    }

    /// Panics if either seat is inactive. See [`Self::try_distance_from_in`].
    pub const fn distance_from_in(self, from: Self, mode: GameMode) -> u8 {
        self.try_distance_from_in(from, mode)
            .expect("inactive seat")
    }

    /// Seat wind, or `None` if this seat or the dealer is inactive.
    pub const fn try_seat_wind_in(self, dealer: Self, mode: GameMode) -> Option<TileType> {
        match self.try_distance_from_in(dealer, mode) {
            Some(distance) => Some(mode.seats()[distance as usize].wind_tile_type()),
            None => None,
        }
    }

    /// The dealer is East and the next seat is South. Panics if either seat is
    /// inactive. See [`Self::try_seat_wind_in`].
    pub const fn seat_wind_in(self, dealer: Self, mode: GameMode) -> TileType {
        self.try_seat_wind_in(dealer, mode).expect("inactive seat")
    }
}

impl TryFrom<TileType> for Seat {
    type Error = CoreError;

    fn try_from(tile_type: TileType) -> Result<Self, Self::Error> {
        match tile_type {
            TileType::EAST => Ok(Self::EAST),
            TileType::SOUTH => Ok(Self::SOUTH),
            TileType::WEST => Ok(Self::WEST),
            TileType::NORTH => Ok(Self::NORTH),
            _ => Err(CoreError::NotWind(tile_type)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum SeatMapInner<T> {
    Three([T; 3]),
    Four([T; 4]),
}

/// Fixed-size stack-allocated map indexed by [`Seat`] (3 entries in 3-player, 4 in 4-player).
/// Serializes as a flat JSON array of length 3 or 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SeatMap<T>(SeatMapInner<T>);

impl<T> SeatMap<T> {
    pub fn new_three(values: [T; 3]) -> Self {
        Self(SeatMapInner::Three(values))
    }

    pub fn new_four(values: [T; 4]) -> Self {
        Self(SeatMapInner::Four(values))
    }

    pub fn from_fn(mode: GameMode, mut f: impl FnMut(Seat) -> T) -> Self {
        match mode {
            GameMode::ThreePlayer => {
                Self::new_three([f(Seat::EAST), f(Seat::SOUTH), f(Seat::WEST)])
            }
            GameMode::FourPlayer => {
                Self::new_four([f(Seat::EAST), f(Seat::SOUTH), f(Seat::WEST), f(Seat::NORTH)])
            }
        }
    }

    pub fn filled(mode: GameMode, value: T) -> Self
    where
        T: Copy,
    {
        match mode {
            GameMode::ThreePlayer => Self::new_three([value; 3]),
            GameMode::FourPlayer => Self::new_four([value; 4]),
        }
    }

    pub const fn mode(&self) -> GameMode {
        match &self.0 {
            SeatMapInner::Three(_) => GameMode::ThreePlayer,
            SeatMapInner::Four(_) => GameMode::FourPlayer,
        }
    }

    pub const fn len(&self) -> usize {
        self.mode().player_count()
    }

    pub const fn is_empty(&self) -> bool {
        false
    }

    pub const fn seats(&self) -> &'static [Seat] {
        self.mode().seats()
    }

    pub fn as_slice(&self) -> &[T] {
        match &self.0 {
            SeatMapInner::Three(values) => values,
            SeatMapInner::Four(values) => values,
        }
    }

    pub fn as_mut_slice(&mut self) -> &mut [T] {
        match &mut self.0 {
            SeatMapInner::Three(values) => values,
            SeatMapInner::Four(values) => values,
        }
    }

    pub fn get(&self, seat: Seat) -> Option<&T> {
        self.as_slice().get(seat.index())
    }

    pub fn get_mut(&mut self, seat: Seat) -> Option<&mut T> {
        self.as_mut_slice().get_mut(seat.index())
    }

    pub fn values(&self) -> std::slice::Iter<'_, T> {
        self.as_slice().iter()
    }

    pub fn values_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.as_mut_slice().iter_mut()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (Seat, &T)> {
        self.seats().iter().copied().zip(self.as_slice().iter())
    }

    pub fn iter_mut(&mut self) -> impl ExactSizeIterator<Item = (Seat, &mut T)> {
        let seats = self.seats();
        seats.iter().copied().zip(self.as_mut_slice().iter_mut())
    }

    pub fn map<U>(self, mut f: impl FnMut(T) -> U) -> SeatMap<U> {
        match self.0 {
            SeatMapInner::Three([a, b, c]) => SeatMap::new_three([f(a), f(b), f(c)]),
            SeatMapInner::Four([a, b, c, d]) => SeatMap::new_four([f(a), f(b), f(c), f(d)]),
        }
    }

    pub fn map_with_seat<U>(self, mut f: impl FnMut(Seat, T) -> U) -> SeatMap<U> {
        match self.0 {
            SeatMapInner::Three([a, b, c]) => {
                SeatMap::new_three([f(Seat::EAST, a), f(Seat::SOUTH, b), f(Seat::WEST, c)])
            }
            SeatMapInner::Four([a, b, c, d]) => SeatMap::new_four([
                f(Seat::EAST, a),
                f(Seat::SOUTH, b),
                f(Seat::WEST, c),
                f(Seat::NORTH, d),
            ]),
        }
    }
}

impl<T> From<[T; 3]> for SeatMap<T> {
    fn from(values: [T; 3]) -> Self {
        Self::new_three(values)
    }
}

impl<T> From<[T; 4]> for SeatMap<T> {
    fn from(values: [T; 4]) -> Self {
        Self::new_four(values)
    }
}

impl<T> TryFrom<Vec<T>> for SeatMap<T> {
    type Error = CoreError;

    fn try_from(values: Vec<T>) -> Result<Self, Self::Error> {
        match values.len() {
            3 => Ok(Self::new_three(values.try_into().ok().expect("len 3"))),
            4 => Ok(Self::new_four(values.try_into().ok().expect("len 4"))),
            len => Err(CoreError::InvalidSeatMapLength(len)),
        }
    }
}

impl<T> Index<Seat> for SeatMap<T> {
    type Output = T;

    fn index(&self, seat: Seat) -> &Self::Output {
        self.get(seat).expect("seat is active in this game mode")
    }
}

impl<T> IndexMut<Seat> for SeatMap<T> {
    fn index_mut(&mut self, seat: Seat) -> &mut Self::Output {
        self.get_mut(seat)
            .expect("seat is active in this game mode")
    }
}

impl<T: Serialize> Serialize for SeatMap<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for SeatMap<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let values = Vec::<T>::deserialize(deserializer)?;
        Self::try_from(values).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::assert_round_trip;

    #[test]
    fn rotations_match_both_four_player_and_three_player_modes() {
        for mode in [GameMode::FourPlayer, GameMode::ThreePlayer] {
            let seats = mode.seats();
            let n = mode.player_count();
            for (index, &seat) in seats.iter().enumerate() {
                assert_eq!(Seat::from_index_in(index, mode), Some(seat));
                assert_eq!(seat.index(), index);
                assert_eq!(seat.next_in(mode).prev_in(mode), seat);
                assert_eq!(seat.prev_in(mode).next_in(mode), seat);
                for (distance, &expected_wind) in seats.iter().enumerate() {
                    let other = seats[(index + distance) % n];
                    assert_eq!(other.distance_from_in(seat, mode), distance as u8);
                    assert_eq!(
                        other.seat_wind_in(seat, mode),
                        expected_wind.wind_tile_type()
                    );
                }
            }
            assert_eq!(Seat::from_index_in(n, mode), None);
        }
        assert_eq!(Seat::WEST.next_in(GameMode::ThreePlayer), Seat::EAST);
        assert_eq!(Seat::EAST.prev_in(GameMode::ThreePlayer), Seat::WEST);
        assert_eq!(Seat::NORTH.next_in(GameMode::FourPlayer), Seat::EAST);
        assert_eq!(Seat::EAST.prev_in(GameMode::FourPlayer), Seat::NORTH);
        assert_eq!(Seat::from_index(4), None);
    }

    #[test]
    fn seat_map_serializes_flat_and_rejects_invalid_lengths() {
        let three = SeatMap::from_fn(GameMode::ThreePlayer, |s| s.index() as i32 * 10);
        assert_eq!(three.mode(), GameMode::ThreePlayer);
        assert_eq!(three.len(), 3);
        assert_eq!(three[Seat::WEST], 20);
        assert_eq!(three.get(Seat::NORTH), None);
        assert_eq!(serde_json::to_string(&three).unwrap(), "[0,10,20]");
        assert_round_trip(&three);

        let four = SeatMap::filled(GameMode::FourPlayer, 25_000);
        assert_eq!(four.mode(), GameMode::FourPlayer);
        assert_eq!(four[Seat::NORTH], 25_000);
        assert_eq!(
            serde_json::to_string(&four).unwrap(),
            "[25000,25000,25000,25000]"
        );
        assert_round_trip(&four);

        for invalid in ["[]", "[1]", "[1,2]", "[1,2,3,4,5]"] {
            assert!(
                serde_json::from_str::<SeatMap<i32>>(invalid).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn public_meld_reference_checks_its_slot_without_a_table() {
        use crate::core::MeldRef;

        for &seat in GameMode::FourPlayer.seats() {
            for meld_index in [0, 3] {
                assert_eq!(MeldRef { seat, meld_index }.validate(), Ok(()));
            }
            for meld_index in [4, usize::MAX] {
                assert_eq!(
                    MeldRef { seat, meld_index }.validate(),
                    Err(CoreError::InvalidMeldIndex(meld_index))
                );
            }
        }
    }

    #[test]
    fn wire_value_must_be_a_wind_tile_type() {
        for kind in TileType::all() {
            let json = kind.index().to_string();
            let decoded = serde_json::from_str::<Seat>(&json);
            if kind.suit() == crate::core::Suit::Wind {
                let seat = decoded.expect("wind seat");
                assert_eq!(seat.wind_tile_type(), kind);
                assert_eq!(serde_json::to_string(&seat).expect("serialize seat"), json);
                assert_round_trip(&seat);
            } else {
                assert!(decoded.is_err());
                assert_eq!(Seat::try_from(kind), Err(CoreError::NotWind(kind)));
            }
        }
        assert!(serde_json::from_str::<Seat>("256").is_err());
    }
}
