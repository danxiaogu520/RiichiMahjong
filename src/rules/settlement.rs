use serde::{Deserialize, Serialize};

/// Per-honba point payments, decoupling ron and tsumo shares to support 4-player,
/// online 3-player, and parlor 3-player variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HonbaRules {
    /// Points paid per honba on ron (or single-payer ron pao).
    pub ron: u32,
    /// Points paid per honba by each loser on a normal tsumo.
    pub tsumo_per_payer: u32,
}

impl HonbaRules {
    /// Standard 4-player: 300 per honba on ron, 100 per payer on tsumo (300 total).
    pub const STANDARD_FOUR_PLAYER: Self = Self {
        ron: 300,
        tsumo_per_payer: 100,
    };
    /// Online 3-player (Tenhou / Mahjong Soul / Riichi City): 200 on ron, 100 per payer on tsumo (200 total).
    pub const STANDARD_THREE_PLAYER: Self = Self {
        ron: 200,
        tsumo_per_payer: 100,
    };
    /// Asymmetric 3-player: 300 on ron, 100 per payer on tsumo.
    pub const THREE_PLAYER_RON_300_TSUMO_100: Self = Self {
        ron: 300,
        tsumo_per_payer: 100,
    };
    /// Parlor 3-player: 1,000 per honba (500 per payer on tsumo).
    pub const THREE_PLAYER_1000: Self = Self {
        ron: 1_000,
        tsumo_per_payer: 500,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettlementRules {
    /// Enables Nagashi Mangan (all own discards are terminals/honors and uncalled; own melds allowed).
    pub nagashi_mangan: bool,
    /// Total exhaustive-draw noten payment pool in raw points.
    pub noten_pool: u32,
    /// Per-honba ron and tsumo shares. `None` disables honba accumulation altogether.
    #[serde(deserialize_with = "Option::<HonbaRules>::deserialize")]
    pub honba: Option<HonbaRules>,
    pub multi_ron_honba: MultiRonHonba,
    pub multi_ron_riichi_sticks: MultiRonRiichiSticks,
    pub pao: PaoRules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiRonHonba {
    NearestWinner,
    EachWinner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MultiRonRiichiSticks {
    NearestWinner,
    SplitWholeSticks,
    /// Refunds each winner's own riichi stick from the current round first, then awards the remainder to the nearest winner.
    RefundThenNearest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaoRules {
    pub daisangen: bool,
    pub daisuushii: bool,
    /// The player's fourth declared kan was fed as an open kan (minkan) by another seat.
    pub suukantsu_minkan: bool,
    /// Applies only to the rinshan tile drawn immediately after that minkan.
    pub minkan_rinshan: bool,
    pub prior_sets: PaoPriorSets,
    pub scope: PaoScope,
    pub ron_payment: PaoRonPayment,
    pub honba: PaoHonba,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaoPriorSets {
    CalledOnly,
    IncludeAnkan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaoScope {
    TriggeringYakuman,
    EntireHand,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaoRonPayment {
    SplitWithSourceSeat,
    LiablePaysAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaoHonba {
    /// Single natural yakuman (including a single yaku scored as double yakuman).
    pub single: HonbaPayers,
    /// Multiple distinct natural yakuman combined in one hand.
    pub composite: HonbaPayers,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HonbaPayers {
    pub tsumo: TsumoHonba,
    pub ron: RonHonba,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TsumoHonba {
    Liable,
    AllOpponents,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RonHonba {
    Liable,
    SourceSeat,
}
