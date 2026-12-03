use std::ops::Index;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::core::GameMode;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RankingRules {
    pub return_points: i32,
    /// Placement bonus (uma) from 1st to last place in raw points, including any oka.
    pub placement: PlacementBonus,
    pub ties: RankTies,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum PlacementBonus {
    Fixed(PlacementRow),
    ByFloatingCount {
        /// Final points at or above this threshold count as a floating player.
        threshold: i32,
        /// Outer index is the floating player count `0..=N`; each row runs from 1st to last place.
        by_count: FloatingBonus,
    },
}

impl PlacementBonus {
    pub const fn mode(&self) -> GameMode {
        match self {
            Self::Fixed(row) => row.mode(),
            Self::ByFloatingCount { by_count, .. } => by_count.mode(),
        }
    }
}

/// Placement bonus row ordered from 1st to last place (3 entries in 3-player, 4 in 4-player).
/// Serializes as a flat JSON array of length 3 or 4.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlacementRow {
    Three([i32; 3]),
    Four([i32; 4]),
}

impl PlacementRow {
    pub const fn mode(&self) -> GameMode {
        match self {
            Self::Three(_) => GameMode::ThreePlayer,
            Self::Four(_) => GameMode::FourPlayer,
        }
    }

    pub const fn len(&self) -> usize {
        self.mode().player_count()
    }

    pub const fn is_empty(&self) -> bool {
        false
    }

    pub fn as_slice(&self) -> &[i32] {
        match self {
            Self::Three(values) => values,
            Self::Four(values) => values,
        }
    }
}

impl Index<usize> for PlacementRow {
    type Output = i32;

    fn index(&self, index: usize) -> &Self::Output {
        &self.as_slice()[index]
    }
}

impl From<[i32; 3]> for PlacementRow {
    fn from(values: [i32; 3]) -> Self {
        Self::Three(values)
    }
}

impl From<[i32; 4]> for PlacementRow {
    fn from(values: [i32; 4]) -> Self {
        Self::Four(values)
    }
}

impl Serialize for PlacementRow {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PlacementRow {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let values = Vec::<i32>::deserialize(deserializer)?;
        match values.len() {
            3 => Ok(Self::Three(values.try_into().expect("len 3"))),
            4 => Ok(Self::Four(values.try_into().expect("len 4"))),
            len => Err(serde::de::Error::custom(format!(
                "expected 3 or 4 placement entries, got {len}"
            ))),
        }
    }
}

/// Floating-uma table indexed by floating player count `0..=N`, with each row ordered 1st..last.
/// Serializes as a `4x3` (3-player) or `5x4` (4-player) JSON 2D array.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FloatingBonus {
    Three([[i32; 3]; 4]),
    Four([[i32; 4]; 5]),
}

impl FloatingBonus {
    pub const fn mode(&self) -> GameMode {
        match self {
            Self::Three(_) => GameMode::ThreePlayer,
            Self::Four(_) => GameMode::FourPlayer,
        }
    }

    pub const fn row_count(&self) -> usize {
        match self {
            Self::Three(_) => 4,
            Self::Four(_) => 5,
        }
    }

    pub fn row(&self, floating_count: usize) -> Option<&[i32]> {
        match self {
            Self::Three(rows) => rows.get(floating_count).map(|row| row.as_slice()),
            Self::Four(rows) => rows.get(floating_count).map(|row| row.as_slice()),
        }
    }
}

impl From<[[i32; 3]; 4]> for FloatingBonus {
    fn from(rows: [[i32; 3]; 4]) -> Self {
        Self::Three(rows)
    }
}

impl From<[[i32; 4]; 5]> for FloatingBonus {
    fn from(rows: [[i32; 4]; 5]) -> Self {
        Self::Four(rows)
    }
}

impl Serialize for FloatingBonus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Three(rows) => rows.serialize(serializer),
            Self::Four(rows) => rows.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for FloatingBonus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let rows = Vec::<Vec<i32>>::deserialize(deserializer)?;
        match rows.len() {
            4 => {
                let mut table = [[0; 3]; 4];
                for (index, row) in rows.into_iter().enumerate() {
                    table[index] = row.try_into().map_err(|bad: Vec<i32>| {
                        serde::de::Error::custom(format!(
                            "expected 3 placement entries for 3-player floating table row {index}, got {}",
                            bad.len()
                        ))
                    })?;
                }
                Ok(Self::Three(table))
            }
            5 => {
                let mut table = [[0; 4]; 5];
                for (index, row) in rows.into_iter().enumerate() {
                    table[index] = row.try_into().map_err(|bad: Vec<i32>| {
                        serde::de::Error::custom(format!(
                            "expected 4 placement entries for 4-player floating table row {index}, got {}",
                            bad.len()
                        ))
                    })?;
                }
                Ok(Self::Four(table))
            }
            len => Err(serde::de::Error::custom(format!(
                "expected 4 rows (3-player) or 5 rows (4-player) for floating placement table, got {len}"
            ))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum RankTies {
    SeatOrder,
    Share(TieRemainder),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TieRemainder {
    Exact,
    /// Distributes in 100-point increments, awarding indivisible remainders by seat order from East.
    SeatOrder,
}
