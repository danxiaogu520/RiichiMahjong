use super::{Event, is_hidden_tile, parse_tile};
use crate::core::{GameMode, TileType};
use crate::engine::{EventTracker, TrackerError};
use crate::import::{util, ReplayError};
use crate::record::{Event as Fact, TileFace};
pub(crate) fn wind_from_mjai(name: &str) -> Result<TileType, ReplayError> {
    match name {
        "E" => Ok(TileType::EAST),
        "S" => Ok(TileType::SOUTH),
        "W" => Ok(TileType::WEST),
        "N" => Ok(TileType::NORTH),
        other => Err(ReplayError::Format(format!("invalid MJAI wind `{other}`"))),
    }
}

pub(super) fn face(name: &str) -> Result<TileFace, ReplayError> {
    parse_tile(name)
        .map(|(kind, red)| TileFace {
            copy: None,
            kind,
            red,
        })
        .ok_or_else(|| ReplayError::InvalidTile(name.into()))
}
fn optional(name: &str) -> Result<Option<TileFace>, ReplayError> {
    if is_hidden_tile(name) {
        Ok(None)
    } else {
        face(name).map(Some)
    }
}
fn faces<const N: usize>(tiles: &[String; N]) -> Result<[TileFace; N], ReplayError> {
    let result = tiles
        .iter()
        .map(|s| face(s))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(result.try_into().expect("array length preserved"))
}

impl Event {
    /// A wire message need not be a game fact (e.g. a no-op).
    pub fn observation(&self, mode: GameMode) -> Result<Option<Fact>, ReplayError> {
        let seat = |id: u8| util::seat_from_u8(id, mode);
        let scores = |v: &Vec<i32>| util::seat_map_from_vec(mode, v.clone(), "scores");
        Ok(Some(match self {
            Event::None | Event::StartGame { .. } => return Ok(None),
            Event::StartKyoku {
                bakaze,
                dora_marker,
                kyoku,
                honba,
                kyotaku,
                oya,
                scores: points,
                tehais,
            } => {
                let hands = tehais
                    .iter()
                    .map(|hand| {
                        hand.iter()
                            .map(|s| optional(s))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Fact::RoundStarted {
                    round_wind: wind_from_mjai(bakaze)?,
                    kyoku: *kyoku,
                    honba: *honba,
                    riichi_sticks: *kyotaku,
                    dealer: seat(*oya)?,
                    points: scores(points)?,
                    hands: util::seat_map_from_vec(mode, hands, "hands")?,
                    indicator: face(dora_marker)?,
                }
            }
            Event::Tsumo { actor, pai } => Fact::Draw {
                seat: seat(*actor)?,
                tile: optional(pai)?,
            },
            Event::Dahai {
                actor,
                pai,
                tsumogiri,
            } => Fact::Discard {
                seat: seat(*actor)?,
                tile: face(pai)?,
                tsumogiri: *tsumogiri,
            },
            Event::Chi {
                actor,
                target,
                pai,
                consumed,
            } => Fact::Chi {
                seat: seat(*actor)?,
                from: seat(*target)?,
                called: face(pai)?,
                consumed: faces(consumed)?,
            },
            Event::Pon {
                actor,
                target,
                pai,
                consumed,
            } => Fact::Pon {
                seat: seat(*actor)?,
                from: seat(*target)?,
                called: face(pai)?,
                consumed: faces(consumed)?,
            },
            Event::Daiminkan {
                actor,
                target,
                pai,
                consumed,
            } => Fact::OpenKan {
                seat: seat(*actor)?,
                from: seat(*target)?,
                called: face(pai)?,
                consumed: faces(consumed)?,
            },
            Event::Ankan { actor, consumed } => Fact::ConcealedKan {
                seat: seat(*actor)?,
                consumed: faces(consumed)?,
            },
            Event::Kakan {
                actor,
                pai,
                consumed,
            } => Fact::AddedKan {
                consumed: faces(consumed)?,
                seat: seat(*actor)?,
                tile: face(pai)?,
            },
            Event::Kita { actor, pai } => Fact::Kita {
                seat: seat(*actor)?,
                tile: face(pai)?,
            },
            Event::Dora { dora_marker } => Fact::Dora {
                indicator: face(dora_marker)?,
            },
            Event::Reach { actor } => Fact::RiichiDeclared {
                seat: seat(*actor)?,
            },
            Event::ReachAccepted { actor } => Fact::RiichiEstablished {
                seat: seat(*actor)?,
            },
            Event::Hora {
                actor,
                target,
                pai,
                deltas,
                ura_markers,
            } => Fact::Win {
                seat: seat(*actor)?,
                from: seat(*target)?,
                tile: pai.as_deref().map(optional).transpose()?.flatten(),
                deltas: deltas.as_ref().map(scores).transpose()?,
                ura: ura_markers
                    .as_ref()
                    .map(|v| v.iter().map(|s| face(s)).collect())
                    .transpose()?,
            },
            Event::Ryukyoku {
                actor,
                reason,
                deltas,
            } => Fact::DrawnRound {
                declarer: actor.map(seat).transpose()?,
                reason: reason.clone(),
                deltas: deltas.as_ref().map(scores).transpose()?,
            },
            Event::EndKyoku => Fact::RoundEnded,
            Event::EndGame => Fact::GameEnded,
        }))
    }
}

impl EventTracker {
    /// Convenience adapter provided by the importer. Tracking itself uses typed observations.
    pub fn apply_mjai_event(&mut self, event: &Event) -> Result<(), TrackerError> {
        if let Some(fact) = event
            .observation(self.config().mode)
            .map_err(|e| TrackerError::InconsistentState(e.to_string()))?
        {
            self.apply_observation(&fact)?;
        }
        Ok(())
    }
}
