use super::tile::check_unique;
use super::{CoreError, Seat, Tile};
use serde::{Deserialize, Serialize};

const MAX_MELDS: usize = 4;

/// A declared meld (chi, pon, minkan, ankan, or kakan). Use the constructors to validate shape and tile identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", try_from = "WireMeld")]
pub enum Meld {
    #[non_exhaustive]
    Chi {
        tiles: [Tile; 2],
        called: Tile,
        from: Seat,
    },
    #[non_exhaustive]
    Pon {
        tiles: [Tile; 2],
        called: Tile,
        from: Seat,
    },
    #[non_exhaustive]
    Ankan { tiles: [Tile; 4] },
    #[non_exhaustive]
    Minkan {
        tiles: [Tile; 3],
        called: Tile,
        from: Seat,
    },
    #[non_exhaustive]
    Kakan {
        tiles: [Tile; 2],
        called: Tile,
        from: Seat,
        added: Tile,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum WireMeld {
    Chi {
        tiles: [Tile; 2],
        called: Tile,
        from: Seat,
    },
    Pon {
        tiles: [Tile; 2],
        called: Tile,
        from: Seat,
    },
    Ankan {
        tiles: [Tile; 4],
    },
    Minkan {
        tiles: [Tile; 3],
        called: Tile,
        from: Seat,
    },
    Kakan {
        tiles: [Tile; 2],
        called: Tile,
        from: Seat,
        added: Tile,
    },
}

impl TryFrom<WireMeld> for Meld {
    type Error = CoreError;

    fn try_from(value: WireMeld) -> Result<Self, Self::Error> {
        match value {
            WireMeld::Chi {
                tiles,
                called,
                from,
            } => Self::chi(tiles, called, from),
            WireMeld::Pon {
                tiles,
                called,
                from,
            } => Self::pon(tiles, called, from),
            WireMeld::Ankan { tiles } => Self::ankan(tiles),
            WireMeld::Minkan {
                tiles,
                called,
                from,
            } => Self::minkan(tiles, called, from),
            WireMeld::Kakan {
                tiles,
                called,
                from,
                added,
            } => Self::pon(tiles, called, from)?.upgrade_to_kakan(added),
        }
    }
}

impl Meld {
    pub fn chi(tiles: [Tile; 2], called: Tile, from: Seat) -> Result<Self, CoreError> {
        Self::Chi {
            tiles,
            called,
            from,
        }
        .checked()
    }

    pub fn pon(tiles: [Tile; 2], called: Tile, from: Seat) -> Result<Self, CoreError> {
        Self::Pon {
            tiles,
            called,
            from,
        }
        .checked()
    }

    pub fn ankan(tiles: [Tile; 4]) -> Result<Self, CoreError> {
        Self::Ankan { tiles }.checked()
    }

    pub fn minkan(tiles: [Tile; 3], called: Tile, from: Seat) -> Result<Self, CoreError> {
        Self::Minkan {
            tiles,
            called,
            from,
        }
        .checked()
    }

    pub fn upgrade_to_kakan(&self, added: Tile) -> Result<Self, CoreError> {
        let Self::Pon {
            tiles,
            called,
            from,
        } = self
        else {
            return Err(CoreError::NotPon);
        };
        Self::Kakan {
            tiles: *tiles,
            called: *called,
            from: *from,
            added,
        }
        .checked()
    }

    fn checked(self) -> Result<Self, CoreError> {
        self.validate()?;
        Ok(self)
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        check_unique(self.all_tiles())?;
        if let Self::Chi { tiles, called, .. } = self {
            let mut kinds = [
                tiles[0].tile_type(),
                tiles[1].tile_type(),
                called.tile_type(),
            ];
            kinds.sort_unstable();
            if kinds[0].neighbor(1) != Some(kinds[1]) || kinds[1].neighbor(1) != Some(kinds[2]) {
                return Err(CoreError::InvalidChi);
            }
        } else {
            let first_kind = self.parts().0[0].tile_type();
            if self.all_tiles().any(|tile| tile.tile_type() != first_kind) {
                return Err(CoreError::DifferentTileTypes);
            }
        }
        Ok(())
    }

    fn parts(&self) -> (&[Tile], Option<Tile>, Option<Tile>) {
        match self {
            Self::Chi { tiles, called, .. } | Self::Pon { tiles, called, .. } => {
                (tiles, Some(*called), None)
            }
            Self::Ankan { tiles } => (tiles, None, None),
            Self::Minkan { tiles, called, .. } => (tiles, Some(*called), None),
            Self::Kakan {
                tiles,
                called,
                added,
                ..
            } => (tiles, Some(*called), Some(*added)),
        }
    }

    pub fn all_tiles(&self) -> impl Iterator<Item = Tile> + '_ {
        let (tiles, called, added) = self.parts();
        tiles.iter().copied().chain(called).chain(added)
    }

    pub fn started_by(&self) -> Tile {
        // 合法副露的牌都在同一花色，实体编号依次按 ordinal 和 copy_index 排序。
        // 每种变体的自有牌数组至少有两张，因而总能提供初值。
        self.all_tiles().fold(self.parts().0[0], std::cmp::min)
    }

    pub fn is_open(&self) -> bool {
        !matches!(self, Self::Ankan { .. })
    }

    pub fn is_kan(&self) -> bool {
        matches!(
            self,
            Self::Ankan { .. } | Self::Minkan { .. } | Self::Kakan { .. }
        )
    }
}

/// Reference to a specific meld slot within a fixed seat's [`Melds`] for the current round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "WireMeldRef")]
pub struct MeldRef {
    pub seat: Seat,
    pub meld_index: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireMeldRef {
    seat: Seat,
    meld_index: usize,
}

impl MeldRef {
    pub fn new(seat: Seat, meld_index: usize) -> Result<Self, CoreError> {
        let value = Self { seat, meld_index };
        value.validate()?;
        Ok(value)
    }

    /// Checks that the index is within the 4 meld slots. Whether the meld is populated is verified by the caller.
    pub fn validate(self) -> Result<(), CoreError> {
        if self.meld_index >= MAX_MELDS {
            Err(CoreError::InvalidMeldIndex(self.meld_index))
        } else {
            Ok(())
        }
    }
}

impl TryFrom<WireMeldRef> for MeldRef {
    type Error = CoreError;

    fn try_from(value: WireMeldRef) -> Result<Self, Self::Error> {
        Self::new(value.seat, value.meld_index)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Vec<Meld>")]
pub struct Melds(Vec<Meld>);

impl Melds {
    /// Restores from a snapshot, preserving meld order and upgraded kakans.
    pub fn new(melds: Vec<Meld>) -> Result<Self, CoreError> {
        if melds.len() > MAX_MELDS {
            return Err(CoreError::TooManyMelds);
        }
        for meld in &melds {
            meld.validate()?;
        }
        check_unique(melds.iter().flat_map(Meld::all_tiles))?;
        Ok(Self(melds))
    }

    pub fn as_slice(&self) -> &[Meld] {
        &self.0
    }

    pub fn get(&self, meld_index: usize) -> Option<&Meld> {
        self.0.get(meld_index)
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Appends a newly formed meld and returns its index. Kakans must upgrade an existing pon via [`Self::upgrade_pon_to_kakan`].
    pub fn push(&mut self, meld: Meld) -> Result<usize, CoreError> {
        if matches!(meld, Meld::Kakan { .. }) {
            return Err(CoreError::KakanRequiresUpgrade);
        }
        if self.len() >= MAX_MELDS {
            return Err(CoreError::TooManyMelds);
        }
        meld.validate()?;
        self.check_additional_tiles(meld.all_tiles())?;
        let meld_index = self.len();
        self.0.push(meld);
        Ok(meld_index)
    }

    pub fn upgrade_pon_to_kakan(
        &mut self,
        meld_index: usize,
        added: Tile,
    ) -> Result<(), CoreError> {
        let pon = self
            .get(meld_index)
            .ok_or(CoreError::InvalidMeldIndex(meld_index))?;
        let kakan = pon.upgrade_to_kakan(added)?;
        self.check_additional_tiles(std::iter::once(added))?;
        self.0[meld_index] = kakan;
        Ok(())
    }

    fn check_additional_tiles(
        &self,
        tiles: impl IntoIterator<Item = Tile>,
    ) -> Result<(), CoreError> {
        check_unique(self.0.iter().flat_map(Meld::all_tiles).chain(tiles))
    }
}

impl TryFrom<Vec<Meld>> for Melds {
    type Error = CoreError;

    fn try_from(melds: Vec<Meld>) -> Result<Self, Self::Error> {
        Self::new(melds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::test_support::{assert_round_trip, tile};
    use crate::core::TileType;

    fn copies(kind: TileType) -> [Tile; 4] {
        [0, 1, 2, 3].map(|copy| tile(kind, copy))
    }

    fn pon(kind: TileType) -> Meld {
        let [a, b, c, _] = copies(kind);
        Meld::pon([c, a], b, Seat::WEST).expect("valid pon")
    }

    #[test]
    fn chi_start_is_independent_of_called_tile_and_order() {
        let a = tile(TileType::PIN_3, 2);
        let b = tile(TileType::PIN_4, 0);
        let c = tile(TileType::PIN_5, 3);
        for [first, second, called] in [
            [a, b, c],
            [b, a, c],
            [a, c, b],
            [c, a, b],
            [b, c, a],
            [c, b, a],
        ] {
            let meld = Meld::chi([first, second], called, Seat::EAST).expect("valid chi");
            assert_eq!(meld.started_by(), a);
            assert_eq!(
                meld.all_tiles().collect::<Vec<_>>(),
                [first, second, called]
            );
            assert!(meld.is_open());
            assert!(!meld.is_kan());
            assert_round_trip(&meld);
        }
    }

    #[test]
    fn chi_rejects_duplicates_gaps_honors_and_suit_crossings() {
        use TileType as T;
        for kinds in [
            [T::MAN_1, T::MAN_2, T::MAN_4],
            [T::MAN_8, T::MAN_9, T::PIN_1],
            [T::MAN_2, T::PIN_3, T::SOU_4],
            [T::EAST, T::SOUTH, T::WEST],
            [T::HAKU, T::HATSU, T::CHUN],
        ] {
            let [a, b, c] = kinds.map(|kind| tile(kind, 0));
            assert_eq!(Meld::chi([b, c], a, Seat::WEST), Err(CoreError::InvalidChi));
        }
        let a = tile(T::SOU_5, 0);
        let b = tile(T::SOU_5, 1);
        let c = tile(T::SOU_6, 0);
        assert_eq!(
            Meld::chi([a, a], c, Seat::WEST),
            Err(CoreError::DuplicateTile(a))
        );
        assert_eq!(Meld::chi([a, b], c, Seat::WEST), Err(CoreError::InvalidChi));
    }

    #[test]
    fn same_type_groups_choose_smallest_copy_even_if_called_or_added() {
        let [a, b, c, d] = copies(TileType::HAKU);
        let pon = Meld::pon([d, c], b, Seat::NORTH).expect("valid pon");
        let kakan = pon.upgrade_to_kakan(a).expect("valid kakan");
        let minkan = Meld::minkan([c, b, d], a, Seat::SOUTH).expect("valid minkan");
        let ankan = Meld::ankan([d, c, a, b]).expect("valid ankan");
        assert_eq!(pon.started_by(), b);
        assert!(pon.is_open());
        assert!(!pon.is_kan());
        assert_round_trip(&pon);
        for meld in [&kakan, &minkan, &ankan] {
            assert_eq!(meld.started_by(), a);
            assert_eq!(meld.all_tiles().count(), 4);
            assert!(meld.is_kan());
            assert_round_trip(meld);
        }
        assert!(kakan.is_open());
        assert!(minkan.is_open());
        assert!(!ankan.is_open());
        assert_eq!(ankan.upgrade_to_kakan(a), Err(CoreError::NotPon));
    }

    #[test]
    fn pon_and_kans_reject_mixed_or_repeated_tiles() {
        let [a, b, c, _] = copies(TileType::SOUTH);
        let other = tile(TileType::WEST, 0);
        assert_eq!(
            Meld::pon([a, b], other, Seat::EAST),
            Err(CoreError::DifferentTileTypes)
        );
        assert_eq!(
            Meld::pon([a, b], a, Seat::EAST),
            Err(CoreError::DuplicateTile(a))
        );
        assert_eq!(
            Meld::ankan([a, b, c, other]),
            Err(CoreError::DifferentTileTypes)
        );
        assert_eq!(Meld::ankan([a, b, c, b]), Err(CoreError::DuplicateTile(b)));
        assert_eq!(
            Meld::minkan([a, b, c], other, Seat::EAST),
            Err(CoreError::DifferentTileTypes)
        );
        assert_eq!(
            Meld::minkan([a, b, c], c, Seat::EAST),
            Err(CoreError::DuplicateTile(c))
        );
        let pon = Meld::pon([a, b], c, Seat::EAST).expect("valid pon");
        assert_eq!(pon.upgrade_to_kakan(c), Err(CoreError::DuplicateTile(c)));
        assert_eq!(
            pon.upgrade_to_kakan(other),
            Err(CoreError::DifferentTileTypes)
        );
    }

    #[test]
    fn upgrade_preserves_index_source_and_other_groups() {
        let [a, b, c, added] = copies(TileType::MAN_5);
        let first = pon(TileType::EAST);
        let last = pon(TileType::NORTH);
        let mut melds = Melds::default();
        assert!(melds.is_empty());
        assert_eq!(melds.push(first.clone()), Ok(0));
        assert_eq!(
            melds.push(Meld::pon([c, a], b, Seat::SOUTH).expect("pon")),
            Ok(1)
        );
        assert_eq!(melds.push(last.clone()), Ok(2));
        assert_eq!(melds.upgrade_pon_to_kakan(1, added), Ok(()));
        assert_eq!(melds.get(0), Some(&first));
        assert_eq!(melds.get(2), Some(&last));
        assert_eq!(melds.as_slice().len(), 3);
        let upgraded = Meld::Kakan {
            tiles: [c, a],
            called: b,
            from: Seat::SOUTH,
            added,
        };
        assert_eq!(melds.get(1), Some(&upgraded));
        assert_eq!(melds.push(upgraded), Err(CoreError::KakanRequiresUpgrade));
        assert_eq!(melds.upgrade_pon_to_kakan(1, added), Err(CoreError::NotPon));
        assert_eq!(
            melds.upgrade_pon_to_kakan(3, added),
            Err(CoreError::InvalidMeldIndex(3))
        );
        assert_round_trip(&melds);
    }

    #[test]
    fn collection_rejects_cross_group_duplicates_and_a_fifth_group() {
        let [a, b, c, fourth] = copies(TileType::MAN_3);
        let chi = Meld::chi(
            [tile(TileType::MAN_1, 0), tile(TileType::MAN_2, 0)],
            fourth,
            Seat::WEST,
        )
        .expect("valid chi");
        let pon = Meld::pon([a, b], c, Seat::SOUTH).expect("valid pon");
        let mut melds = Melds::new(vec![chi.clone(), pon]).expect("valid groups");
        let before = melds.clone();
        assert_eq!(
            melds.upgrade_pon_to_kakan(1, fourth),
            Err(CoreError::DuplicateTile(fourth))
        );
        assert!(matches!(melds.push(chi), Err(CoreError::DuplicateTile(_))));
        assert_eq!(melds, before);

        let five: Vec<_> = SuitForTest::five_pons();
        let mut four = Melds::new(five[..4].to_vec()).expect("four groups");
        assert_eq!(four.push(five[4].clone()), Err(CoreError::TooManyMelds));
        let json = serde_json::to_string(&five).expect("serialize five groups");
        assert!(serde_json::from_str::<Melds>(&json).is_err());
        assert_eq!(Melds::new(five), Err(CoreError::TooManyMelds));
    }

    struct SuitForTest;

    impl SuitForTest {
        fn five_pons() -> Vec<Meld> {
            [
                TileType::EAST,
                TileType::SOUTH,
                TileType::WEST,
                TileType::NORTH,
                TileType::HAKU,
            ]
            .into_iter()
            .map(pon)
            .collect()
        }
    }

    #[test]
    fn wire_validation_covers_shapes_identity_and_unknown_fields() {
        for json in [
            r#"{"chi":{"tiles":[0,4],"called":12,"from":27}}"#,
            r#"{"pon":{"tiles":[0,0],"called":2,"from":27}}"#,
            r#"{"ankan":{"tiles":[0,1,2,4]}}"#,
            r#"{"minkan":{"tiles":[0,1,2],"called":3,"from":31}}"#,
            r#"{"kakan":{"tiles":[0,1],"called":2,"from":27,"added":4}}"#,
            r#"{"chi":{"tiles":[0,4],"called":8,"from":27,"extra":0}}"#,
            r#"{"pon":{"tiles":[0,1,2],"called":3,"from":27}}"#,
        ] {
            assert!(serde_json::from_str::<Meld>(json).is_err(), "{json}");
        }
        let pon = pon(TileType::CHUN);
        let json = serde_json::to_string(&[&pon, &pon]).expect("serialize repeated group");
        assert!(serde_json::from_str::<Melds>(&json).is_err());
    }

    #[test]
    fn meld_ref_checks_seat_and_index() {
        for meld_index in 0..4 {
            let reference = MeldRef::new(Seat::WEST, meld_index).expect("valid reference");
            assert_round_trip(&reference);
        }
        assert_eq!(
            MeldRef::new(Seat::WEST, 4),
            Err(CoreError::InvalidMeldIndex(4))
        );
        for json in [
            r#"{"seat":27,"meld_index":4}"#,
            r#"{"seat":31,"meld_index":0}"#,
            r#"{"seat":27,"meld_index":0,"extra":0}"#,
        ] {
            assert!(serde_json::from_str::<MeldRef>(json).is_err());
        }
    }
}
