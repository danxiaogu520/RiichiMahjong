use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::core::{CoreError, Suit, Tile};

/// Custom set of physical tiles across `0..=135` (compact, `Copy`, and `const`-constructible).
/// Serializes as a strictly ascending, deduplicated `Vec<Tile>`.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AkaTileSet([u64; 3]);

impl AkaTileSet {
    pub const EMPTY: Self = Self([0; 3]);

    pub const fn is_empty(self) -> bool {
        self.0[0] == 0 && self.0[1] == 0 && self.0[2] == 0
    }

    pub const fn len(self) -> usize {
        (self.0[0].count_ones() + self.0[1].count_ones() + self.0[2].count_ones()) as usize
    }

    pub const fn contains(self, tile: Tile) -> bool {
        let id = tile.id() as usize;
        (self.0[id / 64] & (1u64 << (id % 64))) != 0
    }

    pub const fn with(mut self, tile: Tile) -> Self {
        let id = tile.id() as usize;
        self.0[id / 64] |= 1u64 << (id % 64);
        self
    }

    pub fn from_tiles(tiles: impl IntoIterator<Item = Tile>) -> Result<Self, CoreError> {
        let mut set = Self::EMPTY;
        for tile in tiles {
            if set.contains(tile) {
                return Err(CoreError::DuplicateTile(tile));
            }
            set = set.with(tile);
        }
        Ok(set)
    }

    pub fn iter(self) -> impl Iterator<Item = Tile> {
        (0u8..136).filter_map(move |id| {
            let tile = Tile::from_id(id).expect("0..136");
            self.contains(tile).then_some(tile)
        })
    }
}

impl Serialize for AkaTileSet {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let tiles: Vec<Tile> = self.iter().collect();
        tiles.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for AkaTileSet {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let tiles = Vec::<Tile>::deserialize(deserializer)?;
        for pair in tiles.windows(2) {
            match pair[0].cmp(&pair[1]) {
                std::cmp::Ordering::Equal => {
                    return Err(serde::de::Error::custom(CoreError::DuplicateTile(pair[0])));
                }
                std::cmp::Ordering::Greater => {
                    return Err(serde::de::Error::custom(
                        "aka tile set must be sorted by physical id",
                    ));
                }
                std::cmp::Ordering::Less => {}
            }
        }
        let mut set = Self::EMPTY;
        for tile in tiles {
            set = set.with(tile);
        }
        Ok(set)
    }
}

/// Red-dora (akadora) configuration determining which physical tiles count as red dora
/// (disabled, standard red fives, 3-player 2-red/4-red, or any custom physical tile set).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum AkaDora {
    #[default]
    Disabled,
    /// Physical copies of 5m/5p/5s with `copy_index() < count` are treated as red fives.
    RedFives { man: u8, pin: u8, sou: u8 },
    /// Arbitrary custom set of physical tiles (for red 3s, red North, or house variants).
    Custom(AkaTileSet),
}

impl AkaDora {
    pub const STANDARD_FOUR_PLAYER: Self = Self::RedFives {
        man: 1,
        pin: 1,
        sou: 1,
    };
    pub const STANDARD_THREE_PLAYER: Self = Self::RedFives {
        man: 0,
        pin: 1,
        sou: 1,
    };
    pub const THREE_PLAYER_FOUR_RED: Self = Self::RedFives {
        man: 0,
        pin: 2,
        sou: 2,
    };

    pub const fn is_enabled(self) -> bool {
        match self {
            Self::Disabled => false,
            Self::RedFives { man, pin, sou } => man > 0 || pin > 0 || sou > 0,
            Self::Custom(set) => !set.is_empty(),
        }
    }

    pub const fn is_aka(self, tile: Tile) -> bool {
        match self {
            Self::Disabled => false,
            Self::RedFives { man, pin, sou } => {
                let kind = tile.tile_type();
                if !kind.is_number() || kind.ordinal() != 5 {
                    return false;
                }
                let limit = match kind.suit() {
                    Suit::Man => man,
                    Suit::Pin => pin,
                    Suit::Sou => sou,
                    _ => 0,
                };
                tile.copy_index() < limit
            }
            Self::Custom(set) => set.contains(tile),
        }
    }
}

/// Rules governing winning-hand evaluation. Point transfers are handled by settlement rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgariRules {
    pub open_tanyao: bool,
    /// Initial value of the ippatsu flag when riichi is accepted.
    pub ippatsu: bool,
    pub aka_dora: AkaDora,
    pub ura_dora: UraDora,
    pub kiriage_mangan: bool,
    pub kazoe_limit: KazoeLimit,
    pub double_yakuman: DoubleYakumanRules,
    /// Whether multiple distinct natural yakuman combine additively.
    pub stack_yakuman: bool,
    /// Semantics of the dealer's 14th opening tile.
    pub dealer_opening: DealerOpening,
    pub double_wind_pair_fu: PairFu,
    pub ryuuiisou_requires_hatsu: bool,
    pub kokushi_rob_ankan: bool,
    /// Whether Renhou is scored as a standalone mangan candidate under highest-point selection.
    pub renhou_mangan: bool,
    /// Enables 3-player kita (North dora declaration). Must be `false` in 4-player mode.
    pub kita: bool,
}

impl AgariRules {
    pub const fn is_aka(&self, tile: Tile) -> bool {
        self.aka_dora.is_aka(tile)
    }
}

/// Rule semantics for the dealer's 14th tile at round start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DealerOpening {
    /// Deals 13 tiles then draws the 14th separately; Tenhou is scored on that drawn tile.
    ActualDraw,
    /// Treats all 14 tiles as the opening hand: the first discard is always tedashi,
    /// and Tenhou picks whichever of the 14 tiles yields the highest score.
    FourteenTiles,
}

impl DealerOpening {
    pub(crate) const fn deals_fourteen(self) -> bool {
        matches!(self, Self::FourteenTiles)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UraDora {
    Disabled,
    FirstIndicator,
    /// Awards ura dora corresponding to every active omote indicator at scoring time.
    AllRevealed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KazoeLimit {
    Sanbaiman,
    /// Caps non-yakuman hands at 13+ han as a single yakuman (kazoe yakuman).
    Yakuman,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairFu {
    Two,
    Four,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DoubleYakumanRules {
    pub kokushi_juusanmen_machi: bool,
    pub suuankou_tanki: bool,
    pub chuuren_kyuumen_machi: bool,
    pub daisuushii: bool,
}
