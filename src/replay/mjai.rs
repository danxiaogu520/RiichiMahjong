use crate::core::{GameMode, SeatMap};
use crate::engine::RiichiSticks;
use crate::mjai::{self, Event};

use super::model::{
    Replay, ReplayPlatform, ReplayRound, ReplaySettlement, ReplayWinner,
};
use super::util::{
    default_players, maybe_decompress_gzip, seat_from_u8, seat_map_from_vec, wind_from_mjai,
};
use super::ReplayError;

/// Parses plain or `.gz`-compressed MJAI JSONL replay bytes (4-player or 3-player).
pub fn parse_jsonl_bytes(bytes: &[u8]) -> Result<Replay, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let events = mjai::decode_jsonl_bytes(&raw).map_err(|e| ReplayError::Json(e.to_string()))?;
    from_events(events)
}

/// Parses a UTF-8 MJAI JSONL replay string.
pub fn parse_jsonl(input: &str) -> Result<Replay, ReplayError> {
    let events = mjai::decode_jsonl(input).map_err(|e| ReplayError::Json(e.to_string()))?;
    from_events(events)
}

pub fn from_events(events: Vec<Event>) -> Result<Replay, ReplayError> {
    let mut names: Vec<String> = Vec::new();
    let mut detected_mode: Option<GameMode> = None;
    let mut has_red = false;
    let mut rounds: Vec<ReplayRound> = Vec::new();

    struct ActiveRound {
        round: ReplayRound,
        winners: Vec<ReplayWinner>,
        total_deltas: Vec<i32>,
        has_deltas: bool,
        draw_reason: Option<String>,
        draw_declarer: Option<crate::core::Seat>,
    }

    let mut active: Option<ActiveRound> = None;

    let finalize_round = |state: ActiveRound, mode: GameMode| -> Result<ReplayRound, ReplayError> {
        let mut round = state.round;
        if !matches!(round.events.last(), Some(Event::EndKyoku)) {
            round.events.push(Event::EndKyoku);
        }
        round.settlement = if !state.winners.is_empty() {
            ReplaySettlement::Agari {
                winners: state.winners,
                deltas: seat_map_from_vec(mode, state.total_deltas, "agari deltas")?,
            }
        } else if state.has_deltas || state.draw_reason.is_some() || state.draw_declarer.is_some() {
            ReplaySettlement::Draw {
                reason: state.draw_reason,
                declarer: state.draw_declarer,
                tenpai: None,
                deltas: seat_map_from_vec(mode, state.total_deltas, "draw deltas")?,
            }
        } else {
            ReplaySettlement::Incomplete
        };
        Ok(round)
    };

    for event in events {
        if event_mentions_red(&event) {
            has_red = true;
        }
        match &event {
            Event::StartGame { names: game_names } => {
                if !game_names.is_empty() {
                    names = game_names.clone();
                }
            }
            Event::StartKyoku {
                bakaze,
                dora_marker,
                kyoku,
                honba,
                kyotaku,
                oya,
                scores,
                tehais,
            } => {
                if let Some(prev) = active.take() {
                    let mode = detected_mode.expect("mode set by previous round");
                    rounds.push(finalize_round(prev, mode)?);
                }
                let mode = match (scores.len(), tehais.len()) {
                    (4, 4) => GameMode::FourPlayer,
                    (3, 3) => GameMode::ThreePlayer,
                    (s, t) => {
                        return Err(ReplayError::Format(format!(
                            "invalid start_kyoku player counts: scores={s}, tehais={t}"
                        )));
                    }
                };
                if let Some(prev_mode) = detected_mode {
                    if prev_mode != mode {
                        return Err(ReplayError::Format(
                            "mixed 3-player and 4-player rounds in MJAI stream".into(),
                        ));
                    }
                } else {
                    detected_mode = Some(mode);
                }
                let round_wind = wind_from_mjai(bakaze)?;
                let dealer = seat_from_u8(*oya, mode)?;
                let score_map = seat_map_from_vec(mode, scores.clone(), "scores")?;
                let hand_map = seat_map_from_vec(mode, tehais.clone(), "tehais")?;
                active = Some(ActiveRound {
                    round: ReplayRound {
                        round_wind,
                        kyoku: *kyoku,
                        honba: *honba,
                        riichi_sticks: RiichiSticks::new(*kyotaku),
                        dealer,
                        points: score_map,
                        initial_hands: hand_map,
                        dora_indicators: vec![dora_marker.clone()],
                        ura_indicators: Vec::new(),
                        wall_hint: None,
                        events: vec![event],
                        settlement: ReplaySettlement::Incomplete,
                    },
                    winners: Vec::new(),
                    total_deltas: vec![0; mode.player_count()],
                    has_deltas: false,
                    draw_reason: None,
                    draw_declarer: None,
                });
            }
            Event::Dora { dora_marker } => {
                if let Some(cur) = active.as_mut() {
                    cur.round.dora_indicators.push(dora_marker.clone());
                    cur.round.events.push(event);
                }
            }
            Event::Hora { actor, target, pai, deltas, ura_markers } => {
                if let Some(cur) = active.as_mut() {
                    let mode = detected_mode.expect("active round has mode");
                    let seat = seat_from_u8(*actor, mode)?;
                    let from = seat_from_u8(*target, mode)?;
                    if let Some(uras) = ura_markers {
                        if cur.round.ura_indicators.is_empty() && !uras.is_empty() {
                            cur.round.ura_indicators = uras.clone();
                        }
                    }
                    let delta_map = if let Some(d) = deltas {
                        let map = seat_map_from_vec(mode, d.clone(), "hora deltas")?;
                        for (acc, &val) in cur.total_deltas.iter_mut().zip(d.iter()) {
                            *acc += val;
                        }
                        cur.has_deltas = true;
                        Some(map)
                    } else {
                        None
                    };
                    cur.winners.push(ReplayWinner {
                        seat,
                        from,
                        winning_tile: pai.clone(),
                        han: None,
                        fu: None,
                        points: None,
                        yakuman: false,
                        yaku: Vec::new(),
                        deltas: delta_map,
                    });
                    cur.round.events.push(event);
                }
            }
            Event::Ryukyoku { actor, reason, deltas } => {
                if let Some(cur) = active.as_mut() {
                    let mode = detected_mode.expect("active round has mode");
                    cur.draw_declarer = match actor {
                        Some(id) => Some(seat_from_u8(*id, mode)?),
                        None => None,
                    };
                    cur.draw_reason = reason.clone();
                    if let Some(d) = deltas {
                        if d.len() != mode.player_count() {
                            return Err(ReplayError::Format(format!(
                                "ryukyoku deltas length {} does not match {mode:?}",
                                d.len()
                            )));
                        }
                        cur.total_deltas = d.clone();
                        cur.has_deltas = true;
                    }
                    cur.round.events.push(event);
                }
            }
            Event::EndKyoku => {
                if let Some(mut cur) = active.take() {
                    let mode = detected_mode.expect("active round has mode");
                    cur.round.events.push(Event::EndKyoku);
                    rounds.push(finalize_round(cur, mode)?);
                }
            }
            Event::EndGame => {
                if let Some(cur) = active.take() {
                    let mode = detected_mode.expect("active round has mode");
                    rounds.push(finalize_round(cur, mode)?);
                }
            }
            _ => {
                if let Some(cur) = active.as_mut() {
                    cur.round.events.push(event);
                }
            }
        }
    }

    if let Some(cur) = active.take() {
        let mode = detected_mode.expect("active round has mode");
        rounds.push(finalize_round(cur, mode)?);
    }

    let mode = detected_mode.or(match names.len() {
        3 => Some(GameMode::ThreePlayer),
        4 => Some(GameMode::FourPlayer),
        _ => None,
    });
    let mode = mode.ok_or_else(|| ReplayError::Format("MJAI stream contains no rounds".into()))?;
    let players: SeatMap<_> = default_players(mode, &names);

    Ok(Replay {
        platform: ReplayPlatform::Mjai,
        config: None,
        mode,
        length: None,
        red_fives: has_red,
        game_id: None,
        rule_label: None,
        players,
        rounds,
    })
}

fn event_mentions_red(event: &Event) -> bool {
    let is_red = |s: &str| matches!(mjai::parse_tile(s), Some((_, true)));
    match event {
        Event::StartKyoku { dora_marker, tehais, .. } => {
            is_red(dora_marker) || tehais.iter().flatten().any(|t| is_red(t))
        }
        Event::Tsumo { pai, .. } | Event::Dahai { pai, .. } | Event::Kita { pai, .. } => {
            is_red(pai)
        }
        Event::Chi { pai, consumed, .. } | Event::Pon { pai, consumed, .. } => {
            is_red(pai) || consumed.iter().any(|t| is_red(t))
        }
        Event::Daiminkan { pai, consumed, .. } | Event::Kakan { pai, consumed, .. } => {
            is_red(pai) || consumed.iter().any(|t| is_red(t))
        }
        Event::Ankan { consumed, .. } => consumed.iter().any(|t| is_red(t)),
        Event::Dora { dora_marker } => is_red(dora_marker),
        Event::Hora { pai, ura_markers, .. } => {
            pai.as_deref().is_some_and(is_red)
                || ura_markers.iter().flatten().any(|t| is_red(t))
        }
        _ => false,
    }
}
