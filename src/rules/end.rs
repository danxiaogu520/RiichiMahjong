use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndRules {
    pub repeat_on_dealer_agari: bool,
    pub exhaustive_repeat: DealerRepeat,
    pub repeat_on_abortive_draw: bool,
    pub tobi: Tobi,
    /// Target point threshold shared by sudden-death extension and `DealerStop::FirstAtTarget`.
    #[serde(deserialize_with = "Option::<i32>::deserialize")]
    pub target_points: Option<i32>,
    /// Extends by at most one wind (South for Tonpuu, West for Hanchan).
    pub extend_one_wind: bool,
    pub last_dealer: LastDealerRules,
    pub final_riichi_sticks: FinalRiichiSticks,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DealerRepeat {
    Disabled,
    IfTenpai,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tobi {
    Disabled,
    BelowZero,
    ZeroOrBelow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastDealerRules {
    pub on_agari: DealerStop,
    pub on_tenpai: DealerStop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DealerStop {
    Disabled,
    First,
    FirstAtTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum FinalRiichiSticks {
    LeaveOnTable,
    FirstBySeat,
    ShareFirst(RiichiStickSplit),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiichiStickSplit {
    /// Splits each 1,000-point stick in 100-point increments; remainders go by seat order from East.
    ByStick,
    /// Divides the entire pool equally, truncating sub-point remainders.
    RoundDown,
}
