use super::MjaiError;
use crate::core::Seat;
use serde::{Deserialize, Serialize};

/// A standard MJAI protocol event (including 3-player `kita` / `nukidora` extension).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    None,
    StartGame {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        names: Vec<String>,
    },
    StartKyoku {
        bakaze: String,
        dora_marker: String,
        kyoku: u8,
        honba: u16,
        kyotaku: u16,
        oya: u8,
        scores: Vec<i32>,
        tehais: Vec<Vec<String>>,
    },
    Tsumo {
        actor: u8,
        pai: String,
    },
    Dahai {
        actor: u8,
        pai: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tsumogiri: Option<bool>,
    },
    Chi {
        actor: u8,
        target: u8,
        pai: String,
        consumed: [String; 2],
    },
    Pon {
        actor: u8,
        target: u8,
        pai: String,
        consumed: [String; 2],
    },
    Daiminkan {
        actor: u8,
        target: u8,
        pai: String,
        consumed: [String; 3],
    },
    Ankan {
        actor: u8,
        consumed: [String; 4],
    },
    Kakan {
        actor: u8,
        pai: String,
        consumed: [String; 3],
    },
    #[serde(alias = "nukidora")]
    Kita {
        actor: u8,
        pai: String,
    },
    Dora {
        dora_marker: String,
    },
    Reach {
        actor: u8,
    },
    ReachAccepted {
        actor: u8,
    },
    Hora {
        actor: u8,
        target: u8,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pai: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deltas: Option<Vec<i32>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ura_markers: Option<Vec<String>>,
    },
    Ryukyoku {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        actor: Option<u8>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        deltas: Option<Vec<i32>>,
    },
    EndKyoku,
    EndGame,
}

impl Event {
    pub const fn actor(&self) -> Option<u8> {
        match *self {
            Self::Tsumo { actor, .. }
            | Self::Dahai { actor, .. }
            | Self::Chi { actor, .. }
            | Self::Pon { actor, .. }
            | Self::Daiminkan { actor, .. }
            | Self::Ankan { actor, .. }
            | Self::Kakan { actor, .. }
            | Self::Kita { actor, .. }
            | Self::Reach { actor }
            | Self::ReachAccepted { actor }
            | Self::Hora { actor, .. } => Some(actor),
            Self::Ryukyoku { actor, .. } => actor,
            Self::None
            | Self::StartGame { .. }
            | Self::StartKyoku { .. }
            | Self::Dora { .. }
            | Self::EndKyoku
            | Self::EndGame => None,
        }
    }

    pub const fn is_in_game_announce(&self) -> bool {
        matches!(
            self,
            Self::ReachAccepted { .. } | Self::Dora { .. } | Self::Hora { .. }
        )
    }

    pub fn to_json_line(&self) -> Result<String, MjaiError> {
        serde_json::to_string(self).map_err(|e| MjaiError::Json {
            line: None,
            detail: e.to_string(),
        })
    }

    pub fn from_json_line(line: &str) -> Result<Self, MjaiError> {
        super::codec::decode_event(line).map_err(|e| MjaiError::Json {
            line: None,
            detail: e.to_string(),
        })
    }
}

/// Filters an omniscient MJAI event stream for `observer`, masking other seats' starting hands and draws as `?`.
pub fn filter_for_seat(events: &[Event], observer: Seat) -> Vec<Event> {
    let observer_id = observer.index() as u8;
    events
        .iter()
        .map(|event| match event {
            Event::StartKyoku {
                bakaze,
                dora_marker,
                kyoku,
                honba,
                kyotaku,
                oya,
                scores,
                tehais,
            } => Event::StartKyoku {
                bakaze: bakaze.clone(),
                dora_marker: dora_marker.clone(),
                kyoku: *kyoku,
                honba: *honba,
                kyotaku: *kyotaku,
                oya: *oya,
                scores: scores.clone(),
                tehais: tehais
                    .iter()
                    .enumerate()
                    .map(|(seat_idx, hand)| {
                        if seat_idx == observer.index() {
                            hand.clone()
                        } else {
                            vec!["?".into(); hand.len()]
                        }
                    })
                    .collect(),
            },
            Event::Tsumo { actor, pai } => Event::Tsumo {
                actor: *actor,
                pai: if *actor == observer_id {
                    pai.clone()
                } else {
                    "?".into()
                },
            },
            other => other.clone(),
        })
        .collect()
}
