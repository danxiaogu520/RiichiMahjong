use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayRules {
    pub ron: RonClaims,
    pub kan_dora: KanDora,
    pub kuikae: KuikaeBan,
    pub riichi: RiichiRules,
    pub tenpai_tiles: TenpaiTiles,
    pub temporary_furiten_end: FuritenEnd,
    pub abortive_draw: AbortiveDrawRules,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RonClaims {
    Multiple,
    HeadBump,
}

/// Timing of dora indicator reveals for declared kans. All modes reveal the initial indicator at round start.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum KanDora {
    Disabled,
    BeforeRinshan,
    /// Reveals after the rinshan draw and before opening the actor's action window.
    AfterRinshan,
    /// Reveals immediately for ankan, and delays open kans (minkan / kakan) until after discard.
    DelayedOpen {
        /// Whether a direct rinshan tsumo reveals the pending kan dora before scoring.
        reveal_on_tsumo: bool,
        /// When a previous delayed kan dora is revealed if consecutive kans occur.
        reveal_previous: KanRevealPoint,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KanRevealPoint {
    BeforeNextDeclaration,
    BeforeNextRinshan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KuikaeBan {
    Disabled,
    SameTile,
    SameTileAndSuji,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiichiRules {
    /// Minimum points required before deducting the 1,000-point riichi stick (`None` = no minimum).
    #[serde(deserialize_with = "Option::<i32>::deserialize")]
    pub min_points: Option<i32>,
    pub wall: RiichiWall,
    pub ankan: RiichiAnkan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiichiWall {
    OwnDrawRemaining,
    LiveTileRemaining,
    Any,
}

/// All enabled modes require declaring ankan using the just-drawn tile on an existing concealed triplet,
/// with progressively stricter wait-preservation constraints.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiichiAnkan {
    Disabled,
    KeepWaits,
    KeepShape,
    KeepYaku,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TenpaiTiles {
    ConcealedOnly,
    IncludeOwnMelds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FuritenEnd {
    OwnDiscard,
    OwnDrawOrCall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AbortiveDrawRules {
    pub kyuushu_kyuuhai: bool,
    pub four_wind_discards: bool,
    pub four_riichi: bool,
    pub four_kans: bool,
    /// Triggers abortive draw when three players declare legal ron, prior to head-bump or multi-ron resolution.
    pub triple_ron: bool,
}
