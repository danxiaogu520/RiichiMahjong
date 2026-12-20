//! Source-reported player and settlement details. Never included in a decision view.
use crate::core::{Seat, SeatMap};
use serde::{Deserialize, Serialize};
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayPlayer {
    pub seat: Seat,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rank: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_points: Option<i32>,
    /// Platform-reported final score (including placement bonus) in thousands of points.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_score: Option<String>,
}

impl ReplayPlayer {
    pub fn simple(seat: Seat, name: impl Into<String>) -> Self {
        Self {
            seat,
            name: name.into(),
            account_id: None,
            rank: None,
            rating: None,
            final_points: None,
            final_score: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayYaku {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub han: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayWinner {
    pub seat: Seat,
    pub from: Seat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winning_tile: Option<super::TileFace>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub han: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fu: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points: Option<i32>,
    pub yakuman: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub yaku: Vec<ReplayYaku>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deltas: Option<SeatMap<i32>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplaySettlement {
    Agari {
        winners: Vec<ReplayWinner>,
        deltas: Option<SeatMap<i32>>,
    },
    Draw {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declarer: Option<Seat>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tenpai: Option<SeatMap<bool>>,
        deltas: Option<SeatMap<i32>>,
    },
    Incomplete,
}
