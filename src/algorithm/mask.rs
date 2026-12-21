use std::iter::FusedIterator;
use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign};

use crate::core::TileType;

/// A set of tile types. Bit `kind.index()` represents `kind`.
#[repr(transparent)]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileMask(u64);

impl TileMask {
    pub const EMPTY: Self = Self(0);

    pub const fn singleton(kind: TileType) -> Self {
        Self(1 << kind.index())
    }

    pub const fn contains(self, kind: TileType) -> bool {
        self.intersects(Self::singleton(kind))
    }

    /// Returns whether the set changed.
    pub fn insert(&mut self, kind: TileType) -> bool {
        let old = *self;
        *self |= Self::singleton(kind);
        *self != old
    }

    /// Returns whether the set changed.
    pub fn remove(&mut self, kind: TileType) -> bool {
        let old = *self;
        *self = self.difference(Self::singleton(kind));
        *self != old
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn intersection(self, other: Self) -> Self {
        Self(self.0 & other.0)
    }

    pub const fn difference(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub(super) const fn from_low_bits(bits: u64) -> Self {
        Self(bits & ((1u64 << 34) - 1))
    }

    pub fn to_bool_array(self) -> [bool; 34] {
        let mut result = [false; 34];
        for kind in self {
            result[kind.index()] = true;
        }
        result
    }

    pub fn iter(self) -> TileMaskIter {
        TileMaskIter(self.0)
    }
}

impl BitOr for TileMask {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}

impl BitAnd for TileMask {
    type Output = Self;

    fn bitand(self, rhs: Self) -> Self {
        self.intersection(rhs)
    }
}

impl BitOrAssign for TileMask {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

impl BitAndAssign for TileMask {
    fn bitand_assign(&mut self, rhs: Self) {
        *self = self.intersection(rhs);
    }
}

/// Iterates in ascending tile-type index order.
#[derive(Debug, Clone)]
pub struct TileMaskIter(u64);

impl Iterator for TileMaskIter {
    type Item = TileType;

    fn next(&mut self) -> Option<Self::Item> {
        if self.0 == 0 {
            return None;
        }
        let index = self.0.trailing_zeros();
        self.0 &= self.0 - 1;
        Some(TileType::from_index(index as _).expect("set bit is a tile type"))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.0.count_ones() as usize;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for TileMaskIter {}
impl FusedIterator for TileMaskIter {}

impl IntoIterator for TileMask {
    type Item = TileType;
    type IntoIter = TileMaskIter;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_order_set_operations_and_iterator_length() {
        let mut even = TileMask::EMPTY;
        let mut odd = TileMask::EMPTY;
        for tile in TileType::all() {
            let set = if tile.index().is_multiple_of(2) {
                &mut even
            } else {
                &mut odd
            };
            assert!(set.insert(tile));
            assert!(!set.insert(tile));
            assert_eq!(TileMask::singleton(tile).bits(), 1u64 << tile.index());
        }

        let all = even | odd;
        assert_eq!(all.bits(), (1u64 << 34) - 1);
        assert_eq!(all.to_bool_array(), [true; 34]);
        assert_eq!(all.len(), 34);
        assert!(!even.intersects(odd));
        assert!((even & odd).is_empty());
        assert_eq!(all.difference(even), odd);
        assert_eq!(TileMask::from_low_bits(u64::MAX), all);

        let mut it = all.iter();
        for tile in TileType::all() {
            assert_eq!(it.len(), 34 - tile.index());
            assert_eq!(it.next(), Some(tile));
        }
        assert_eq!(it.next(), None);
        assert_eq!(it.next(), None);

        let mut set = all;
        set &= odd;
        for tile in odd {
            assert!(set.remove(tile));
            assert!(!set.remove(tile));
        }
        assert_eq!(set, TileMask::default());
    }
}
