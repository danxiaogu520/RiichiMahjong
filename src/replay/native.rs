use crate::algorithm::HanResult;
use crate::core::{DiscardKind, GameMode, Meld, Seat, SeatMap, Tile};
use crate::engine::{AbortReason, EndReason, EndResult, GameChange, PointAccount};
use crate::mjai::{self, Event};
use crate::record::{ArchivedRecord, GameEvent, GameRecord};
use crate::rules::AkaDora;

use super::model::{
    Replay, ReplayPlatform, ReplayRound, ReplaySettlement, ReplayWinner, ReplayYaku,
};
use super::util::default_players;
use super::ReplayError;

/// Exports an [`ArchivedRecord`] to a unified [`Replay`], preserving player names, match ID, and title.
pub fn from_archived_record(archived: &ArchivedRecord) -> Result<Replay, ReplayError> {
    archived.validate().map_err(|e| ReplayError::Format(e.to_string()))?;
    let names = archived
        .metadata
        .player_names
        .as_ref()
        .map(|map| map.as_slice().to_vec());
    let mut replay = from_game_record(&archived.record, names)?;
    replay.game_id.clone_from(&archived.metadata.game_id);
    replay.rule_label.clone_from(&archived.metadata.title);
    Ok(replay)
}

/// Exports a native [`GameRecord`] (4-player or 3-player) to a unified [`Replay`] and MJAI event stream.
pub fn from_game_record(
    record: &GameRecord,
    names: Option<Vec<String>>,
) -> Result<Replay, ReplayError> {
    record.validate().map_err(|e| ReplayError::Format(e.to_string()))?;
    let mode = record.config.mode;
    let aka_dora = record.config.agari.aka_dora;
    let mut players = default_players(mode, names.as_deref().unwrap_or(&[]));
    let mut rounds = Vec::new();
    let mut active: Option<ReplayRound> = None;

    let tile_str = |tile: Tile| mjai::tile_name(tile, aka_dora);

    for event in &record.events {
        let GameEvent::MessageProcessed { changes, .. } = event else { continue };
        for change in changes {
            match change {
                GameChange::RoundStarted {
                    round_wind,
                    kyoku,
                    honba,
                    points,
                    riichi_sticks,
                    initial_hands,
                    initial_dora_indicator,
                } => {
                    if let Some(mut prev) = active.take() {
                        if !matches!(prev.events.last(), Some(Event::EndKyoku)) {
                            prev.events.push(Event::EndKyoku);
                        }
                        rounds.push(prev);
                    }
                    let dealer = Seat::from_index_in(usize::from(kyoku.saturating_sub(1)), mode)
                        .ok_or_else(|| ReplayError::Format(format!("invalid kyoku {kyoku}")))?;
                    let initial_map = SeatMap::from_fn(mode, |seat| {
                        initial_hands[seat].tiles().iter().map(|t| tile_str(*t)).collect::<Vec<_>>()
                    });
                    let dora_marker = tile_str(*initial_dora_indicator);
                    let start = Event::StartKyoku {
                        bakaze: mjai::tile_type_name(*round_wind, false),
                        dora_marker: dora_marker.clone(),
                        kyoku: *kyoku,
                        honba: *honba,
                        kyotaku: riichi_sticks.sticks(),
                        oya: dealer.index() as u8,
                        scores: points.as_slice().to_vec(),
                        tehais: initial_map.as_slice().to_vec(),
                    };
                    active = Some(ReplayRound {
                        round_wind: *round_wind,
                        kyoku: *kyoku,
                        honba: *honba,
                        riichi_sticks: *riichi_sticks,
                        dealer,
                        points: *points,
                        initial_hands: initial_map,
                        dora_indicators: vec![dora_marker],
                        ura_indicators: Vec::new(),
                        wall_hint: None,
                        events: vec![start],
                        settlement: ReplaySettlement::Incomplete,
                    });
                }
                GameChange::TileDrawn { seat, tile, .. } => {
                    if let Some(round) = active.as_mut() {
                        round.events.push(Event::Tsumo {
                            actor: seat.index() as u8,
                            pai: tile_str(*tile),
                        });
                    }
                }
                GameChange::RiichiDeclared { seat, .. } => {
                    if let Some(round) = active.as_mut() {
                        round.events.push(Event::Reach { actor: seat.index() as u8 });
                    }
                }
                GameChange::TileDiscarded { seat, discard, .. } => {
                    if let Some(round) = active.as_mut() {
                        round.events.push(Event::Dahai {
                            actor: seat.index() as u8,
                            pai: tile_str(discard.tile),
                            tsumogiri: Some(discard.kind == DiscardKind::Tsumogiri),
                        });
                    }
                }
                GameChange::RiichiEstablished { seat, .. } => {
                    if let Some(round) = active.as_mut() {
                        round.events.push(Event::ReachAccepted { actor: seat.index() as u8 });
                    }
                }
                GameChange::DoraIndicatorRevealed { dora_indicator } => {
                    if let Some(round) = active.as_mut() {
                        let dora = tile_str(*dora_indicator);
                        round.dora_indicators.push(dora.clone());
                        round.events.push(Event::Dora { dora_marker: dora });
                    }
                }
                GameChange::ChiPonEstablished { seat, meld, .. } => {
                    if let Some(round) = active.as_mut() {
                        match meld {
                            Meld::Chi { tiles, called, from, .. } => {
                                round.events.push(Event::Chi {
                                    actor: seat.index() as u8,
                                    target: from.index() as u8,
                                    pai: tile_str(*called),
                                    consumed: tiles.map(tile_str),
                                });
                            }
                            Meld::Pon { tiles, called, from, .. } => {
                                round.events.push(Event::Pon {
                                    actor: seat.index() as u8,
                                    target: from.index() as u8,
                                    pai: tile_str(*called),
                                    consumed: tiles.map(tile_str),
                                });
                            }
                            _ => {}
                        }
                    }
                }
                GameChange::KanDeclared { seat, proposal } => {
                    if let Some(round) = active.as_mut() {
                        match proposal {
                            crate::engine::KanProposal::Ankan { tiles, .. } => {
                                round.events.push(Event::Ankan {
                                    actor: seat.index() as u8,
                                    consumed: tiles.map(tile_str),
                                });
                            }
                            crate::engine::KanProposal::Kakan { tile, pon_tiles, pon_called, .. } => {
                                round.events.push(Event::Kakan {
                                    actor: seat.index() as u8,
                                    pai: tile_str(*tile),
                                    consumed: [
                                        tile_str(*pon_called),
                                        tile_str(pon_tiles[0]),
                                        tile_str(pon_tiles[1]),
                                    ],
                                });
                            }
                        }
                    }
                }
                GameChange::KanEstablished {
                    seat,
                    meld: Meld::Minkan { tiles, called, from, .. },
                    ..
                } => {
                    if let Some(round) = active.as_mut() {
                        round.events.push(Event::Daiminkan {
                            actor: seat.index() as u8,
                            target: from.index() as u8,
                            pai: tile_str(*called),
                            consumed: tiles.map(tile_str),
                        });
                    }
                }
                GameChange::KitaDeclared { seat, tile } => {
                    if let Some(round) = active.as_mut() {
                        round.events.push(Event::Kita {
                            actor: seat.index() as u8,
                            pai: tile_str(*tile),
                        });
                    }
                }
                GameChange::RoundEnded { reason, result } => {
                    if let Some(mut round) = active.take() {
                        apply_round_end(&mut round, reason, result, aka_dora);
                        rounds.push(round);
                    }
                }
                GameChange::GameEnded { result } => {
                    for &seat in mode.seats() {
                        players[seat].final_points = Some(result.points[seat]);
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(mut round) = active.take() {
        round.events.push(Event::EndKyoku);
        rounds.push(round);
    }

    Ok(Replay {
        platform: ReplayPlatform::NativeRecord,
        config: Some(record.config.clone()),
        mode,
        length: Some(record.config.length),
        red_fives: aka_dora.is_enabled(),
        game_id: None,
        rule_label: None,
        players,
        rounds,
    })
}

fn compute_deltas(mode: GameMode, result: &EndResult, winner: Option<Seat>) -> SeatMap<i32> {
    let mut delta = SeatMap::filled(mode, 0i32);
    for transfer in &result.transfers {
        if winner.is_some_and(|seat| transfer.to != PointAccount::Seat(seat)) {
            continue;
        }
        if let PointAccount::Seat(seat) = transfer.from {
            delta[seat] -= transfer.points as i32;
        }
        if let PointAccount::Seat(seat) = transfer.to {
            delta[seat] += transfer.points as i32;
        }
    }
    delta
}

fn apply_round_end(
    round: &mut ReplayRound,
    reason: &EndReason,
    result: &EndResult,
    aka_dora: AkaDora,
) {
    let mode = round.points.mode();
    let tile_str = |tile: Tile| mjai::tile_name(tile, aka_dora);
    let total_deltas = compute_deltas(mode, result, None);
    match reason {
        EndReason::Tsumo { winner } => {
            if let Some(agari) = &result.agari {
                round.ura_indicators = agari.ura_indicators.iter().map(|t| tile_str(*t)).collect();
                let ura_markers =
                    (!round.ura_indicators.is_empty()).then(|| round.ura_indicators.clone());
                let win_tile = tile_str(agari.winning_tile);
                let mut winners = Vec::new();
                for w in &agari.winners {
                    let per = compute_deltas(mode, result, Some(w.seat));
                    round.events.push(Event::Hora {
                        actor: w.seat.index() as u8,
                        target: winner.index() as u8,
                        pai: Some(win_tile.clone()),
                        deltas: Some(per.as_slice().to_vec()),
                        ura_markers: ura_markers.clone(),
                    });
                    winners.push(winner_from_details(w, *winner, win_tile.clone(), per));
                }
                round.settlement = ReplaySettlement::Agari { winners, deltas: total_deltas };
            }
        }
        EndReason::Ron { source_seat, .. } => {
            if let Some(agari) = &result.agari {
                round.ura_indicators = agari.ura_indicators.iter().map(|t| tile_str(*t)).collect();
                let ura_markers =
                    (!round.ura_indicators.is_empty()).then(|| round.ura_indicators.clone());
                let win_tile = tile_str(agari.winning_tile);
                let mut winners = Vec::new();
                for w in &agari.winners {
                    let per = compute_deltas(mode, result, Some(w.seat));
                    round.events.push(Event::Hora {
                        actor: w.seat.index() as u8,
                        target: source_seat.index() as u8,
                        pai: Some(win_tile.clone()),
                        deltas: Some(per.as_slice().to_vec()),
                        ura_markers: ura_markers.clone(),
                    });
                    winners.push(winner_from_details(w, *source_seat, win_tile.clone(), per));
                }
                round.settlement = ReplaySettlement::Agari { winners, deltas: total_deltas };
            }
        }
        EndReason::ExhaustiveDraw { tenpai, nagashi_mangan } => {
            let reason_name = if nagashi_mangan.values().any(|&v| v) {
                "nagashi_mangan"
            } else {
                "exhaustive_draw"
            };
            round.events.push(Event::Ryukyoku {
                actor: None,
                reason: Some(reason_name.into()),
                deltas: Some(total_deltas.as_slice().to_vec()),
            });
            round.settlement = ReplaySettlement::Draw {
                reason: Some(reason_name.into()),
                declarer: None,
                tenpai: Some(*tenpai),
                deltas: total_deltas,
            };
        }
        EndReason::AbortiveDraw(abort) => {
            let (declarer, reason_name) = match abort {
                AbortReason::KyuushuKyuuhai { seat } => (Some(*seat), "kyuushu_kyuuhai"),
                AbortReason::FourWindDiscards => (None, "four_wind_discards"),
                AbortReason::FourRiichi => (None, "four_riichi"),
                AbortReason::FourKans => (None, "four_kans"),
                AbortReason::TripleRon { .. } => (None, "triple_ron"),
            };
            round.events.push(Event::Ryukyoku {
                actor: declarer.map(|s| s.index() as u8),
                reason: Some(reason_name.into()),
                deltas: Some(total_deltas.as_slice().to_vec()),
            });
            round.settlement = ReplaySettlement::Draw {
                reason: Some(reason_name.into()),
                declarer,
                tenpai: None,
                deltas: total_deltas,
            };
        }
    }
    round.events.push(Event::EndKyoku);
}

fn winner_from_details(
    details: &crate::engine::WinnerDetails,
    from: Seat,
    winning_tile: String,
    deltas: SeatMap<i32>,
) -> ReplayWinner {
    let (han, yakuman, yaku) = match &details.info.han {
        HanResult::Regular { yaku, dora } => {
            let mut items: Vec<ReplayYaku> = yaku
                .iter()
                .map(|item| ReplayYaku {
                    name: format!("{:?}", item.yaku),
                    han: Some(u32::from(item.han)),
                })
                .collect();
            if dora.omote > 0 {
                items.push(ReplayYaku { name: "Dora".into(), han: Some(u32::from(dora.omote)) });
            }
            if dora.aka > 0 {
                items.push(ReplayYaku { name: "AkaDora".into(), han: Some(u32::from(dora.aka)) });
            }
            if dora.ura > 0 {
                items.push(ReplayYaku { name: "UraDora".into(), han: Some(u32::from(dora.ura)) });
            }
            if dora.kita > 0 {
                items.push(ReplayYaku { name: "Kita".into(), han: Some(u32::from(dora.kita)) });
            }
            let total = details.info.han.total_han().and_then(|v| u32::try_from(v).ok());
            (total, false, items)
        }
        HanResult::Yakuman { items } => {
            let list = items
                .iter()
                .map(|item| ReplayYaku {
                    name: format!("{:?}", item.yakuman),
                    han: Some(u32::from(item.multiplier) * 13),
                })
                .collect();
            (None, true, list)
        }
    };
    ReplayWinner {
        seat: details.seat,
        from,
        winning_tile: Some(winning_tile),
        han,
        fu: details.info.fu.scoring_fu().map(u32::from),
        points: None,
        yakuman,
        yaku,
        deltas: Some(deltas),
    }
}
