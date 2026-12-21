use crate::core::{GameMode, SeatMap};
use crate::import::model::RecordWriter;

use crate::record::{Event, TileFace};
use crate::rules::GameLength;

use crate::import::model::{
    Record, RecordSource, ReplayPlayer, ReplaySettlement, ReplayWinner, ReplayYaku, RoundBuffer,
};
use crate::import::util::{
    is_same_tile_kind, parse_majsoul_tile, seat_from_u8, seat_map_from_vec, wind_from_index,
};
use crate::import::ReplayError;

#[derive(Debug, Default)]
pub(super) struct MajsoulMeta {
    pub game_id: Option<String>,
    pub mode_hint: Option<GameMode>,
    pub length: Option<GameLength>,
    pub red_fives_hint: Option<bool>,
    pub rule_label: Option<String>,
    pub players: Vec<MajsoulPlayerMeta>,
}

#[derive(Debug, Clone)]
pub(super) struct MajsoulPlayerMeta {
    pub seat: u8,
    pub name: String,
    pub account_id: Option<String>,
    pub final_points: Option<i32>,
    pub final_score: Option<String>,
}

pub(super) fn format_result_score(points: i32) -> String {
    let sign = if points < 0 { "-" } else { "" };
    let magnitude = points.unsigned_abs();
    let whole = magnitude / 1_000;
    let fraction = magnitude % 1_000;
    if fraction.is_multiple_of(100) {
        format!("{sign}{whole}.{}", fraction / 100)
    } else {
        format!("{sign}{whole}.{fraction:03}")
    }
}

#[derive(Debug)]
pub(super) enum MajsoulAction {
    NewRound {
        chang: u8,
        ju: u8,
        ben: u32,
        liqibang: u32,
        scores: Vec<i32>,
        doras: Vec<String>,
        tiles: Vec<Vec<String>>,
        paishan: Option<String>,
    },
    DealTile {
        seat: u8,
        tile: String,
        liqi: Option<u8>,
        doras: Vec<String>,
    },
    DiscardTile {
        seat: u8,
        tile: String,
        is_liqi: bool,
        moqie: Option<bool>,
        doras: Vec<String>,
    },
    ChiPengGang {
        seat: u8,
        meld_type: u32,
        tiles: Vec<String>,
        froms: Vec<u8>,
        liqi: Option<u8>,
    },
    AnGangAddGang {
        seat: u8,
        meld_type: u32,
        tile: String,
        doras: Vec<String>,
    },
    BaBei {
        seat: u8,
        doras: Vec<String>,
    },
    NewDora {
        dora: String,
    },
    Hule {
        hules: Vec<MajsoulHule>,
        delta_scores: Option<Vec<i32>>,
        doras: Vec<String>,
    },
    NoTile {
        liujumanguan: bool,
        tenpai: Vec<bool>,
        delta_scores: Option<Vec<i32>>,
    },
    LiuJu {
        lj_type: u32,
        seat: u8,
        liqi: Option<u8>,
    },
}

#[derive(Debug)]
pub(super) struct MajsoulHule {
    pub seat: u8,
    pub hu_tile: String,
    pub zimo: bool,
    pub li_doras: Vec<String>,
    pub yiman: bool,
    pub count: Option<u32>,
    pub fu: Option<u32>,
    pub point_rong: Option<i32>,
    pub point_sum: Option<i32>,
    pub fans: Vec<ReplayYaku>,
}

pub(super) fn build_record(
    meta: MajsoulMeta,
    actions: Vec<MajsoulAction>,
    platform: RecordSource,
) -> Result<Record, ReplayError> {
    let mut detected_mode = meta.mode_hint;
    let mut output: Option<RecordWriter> = None;

    struct ActiveRound {
        mode: GameMode,
        round: RoundBuffer,
        dora_count: usize,
        hands: Vec<Vec<TileFace>>,
        pons: Vec<Vec<[TileFace; 3]>>,
        last_offer: Option<(u8, TileFace)>,
        pending_riichi: Option<u8>,
    }

    let mut active: Option<ActiveRound> = None;

    for action in actions {
        match action {
            MajsoulAction::NewRound {
                chang,
                ju,
                ben,
                liqibang,
                scores,
                doras,
                tiles,
                paishan,
            } => {
                if let Some(mut prev) = active.take() {
                    if !matches!(prev.round.events.last(), Some(Event::RoundEnded)) {
                        prev.round.events.push(Event::RoundEnded);
                    }
                    output
                        .as_mut()
                        .expect("active round has a record")
                        .push(prev.round)?;
                }

                // A missing hand says nothing about seat count. A sanma log
                // can include a fourth score slot when the mode is known.
                let mode = match scores.len() {
                    3 => GameMode::ThreePlayer,
                    4 if detected_mode == Some(GameMode::ThreePlayer)
                        && scores[3] == 0
                        && tiles.get(3).is_none_or(Vec::is_empty) =>
                    {
                        GameMode::ThreePlayer
                    }
                    4 => GameMode::FourPlayer,
                    n => {
                        return Err(ReplayError::Format(format!(
                            "unsupported majsoul player count: scores={n}"
                        )))
                    }
                };
                if output.is_some() && detected_mode != Some(mode) {
                    return Err(ReplayError::Format(
                        "player count changed during the game".into(),
                    ));
                }
                detected_mode = Some(mode);
                output.get_or_insert_with(|| {
                    RecordWriter::new(
                        platform,
                        crate::import::model::preset(
                            platform,
                            mode,
                            meta.length,
                            meta.red_fives_hint.unwrap_or(true),
                        ),
                    )
                });
                let n = mode.player_count();
                let round_wind = wind_from_index(chang)?;
                let dealer = seat_from_u8(ju, mode)?;
                let kyoku = ju + 1;

                let mut parsed_doras = Vec::with_capacity(doras.len());
                for d in &doras {
                    let t = parse_majsoul_tile(d)?;
                    parsed_doras.push(t);
                }
                let first_dora = parsed_doras
                    .first()
                    .cloned()
                    .ok_or_else(|| ReplayError::Format("RecordNewRound missing dora".into()))?;

                let mut tehais: Vec<Vec<Option<TileFace>>> = Vec::with_capacity(n);
                let mut hands: Vec<Vec<TileFace>> = Vec::with_capacity(n);
                let mut dealer_first_draw: Option<Option<TileFace>> = None;
                for seat_idx in 0..n {
                    let raw_hand = tiles.get(seat_idx).cloned().unwrap_or_default();
                    let mut parsed = Vec::with_capacity(raw_hand.len());
                    for t in &raw_hand {
                        parsed.push((t != "?").then(|| parse_majsoul_tile(t)).transpose()?);
                    }
                    if seat_idx == usize::from(ju) && parsed.len() == 14 {
                        dealer_first_draw = parsed.pop();
                    }
                    hands.push(parsed.iter().copied().flatten().collect());
                    tehais.push(parsed);
                }

                let honba = u16::try_from(ben)
                    .map_err(|_| ReplayError::Format(format!("honba out of u16 range: {ben}")))?;
                let kyotaku = u16::try_from(liqibang).map_err(|_| {
                    ReplayError::Format(format!("riichi sticks out of u16 range: {liqibang}"))
                })?;
                let score_vec = scores[..n].to_vec();
                let mut events = vec![Event::RoundStarted {
                    round_wind,
                    indicator: first_dora,
                    kyoku,
                    honba,
                    riichi_sticks: kyotaku,
                    dealer,
                    points: seat_map_from_vec(mode, score_vec.clone(), "scores")?,
                    hands: seat_map_from_vec(mode, tehais, "hands")?,
                }];
                if let Some(first_tile) = dealer_first_draw {
                    hands[usize::from(ju)].extend(first_tile);
                    events.push(Event::Draw {
                        seat: dealer,
                        tile: first_tile,
                    });
                }

                active = Some(ActiveRound {
                    mode,
                    dora_count: parsed_doras.len(),
                    round: RoundBuffer {
                        wall_hint: paishan.filter(|s| !s.is_empty()),
                        events,
                        settlement: ReplaySettlement::Incomplete,
                    },
                    hands,
                    pons: vec![Vec::new(); n],
                    last_offer: None,
                    pending_riichi: None,
                });
            }
            MajsoulAction::DealTile {
                seat,
                tile,
                liqi,
                doras,
            } => {
                let Some(cur) = active.as_mut() else { continue };
                let _ = seat_from_u8(seat, cur.mode)?;
                if let Some(liqi_seat) = liqi {
                    cur.round.events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(liqi_seat, cur.mode)?,
                    });
                    if cur.pending_riichi == Some(liqi_seat) {
                        cur.pending_riichi = None;
                    }
                } else if let Some(pending) = cur.pending_riichi.take() {
                    cur.round.events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(pending, cur.mode)?,
                    });
                }
                emit_new_doras(&mut cur.dora_count, &mut cur.round, &doras)?;
                let pai = (!tile.is_empty() && tile != "?")
                    .then(|| parse_majsoul_tile(&tile))
                    .transpose()?;
                cur.hands[usize::from(seat)].extend(pai);
                cur.round.events.push(Event::Draw {
                    seat: seat_from_u8(seat, cur.mode)?,
                    tile: pai,
                });
            }
            MajsoulAction::DiscardTile {
                seat,
                tile,
                is_liqi,
                moqie,
                doras,
            } => {
                let Some(cur) = active.as_mut() else { continue };
                let _ = seat_from_u8(seat, cur.mode)?;
                emit_new_doras(&mut cur.dora_count, &mut cur.round, &doras)?;
                let pai = parse_majsoul_tile(&tile)?;
                remove_one_tile(&mut cur.hands[usize::from(seat)], &pai);
                if is_liqi {
                    cur.round.events.push(Event::RiichiDeclared {
                        seat: seat_from_u8(seat, cur.mode)?,
                    });
                    cur.pending_riichi = Some(seat);
                }
                cur.last_offer = Some((seat, pai));
                cur.round.events.push(Event::Discard {
                    seat: seat_from_u8(seat, cur.mode)?,
                    tile: pai,
                    tsumogiri: moqie,
                });
            }
            MajsoulAction::ChiPengGang {
                seat,
                meld_type,
                tiles,
                froms,
                liqi,
            } => {
                let Some(cur) = active.as_mut() else { continue };
                let _ = seat_from_u8(seat, cur.mode)?;
                if let Some(liqi_seat) = liqi {
                    cur.round.events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(liqi_seat, cur.mode)?,
                    });
                    if cur.pending_riichi == Some(liqi_seat) {
                        cur.pending_riichi = None;
                    }
                } else if let Some(pending) = cur.pending_riichi.take() {
                    cur.round.events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(pending, cur.mode)?,
                    });
                }

                let mut parsed = Vec::with_capacity(tiles.len());
                for t in &tiles {
                    let m = parse_majsoul_tile(t)?;
                    parsed.push(m);
                }
                let mut called_pair: Option<(u8, TileFace)> = None;
                let mut consumed: Vec<TileFace> = Vec::new();
                for (i, tile_name) in parsed.into_iter().enumerate() {
                    let from = froms.get(i).copied().unwrap_or(seat);
                    if from != seat && called_pair.is_none() {
                        called_pair = Some((from, tile_name));
                    } else {
                        consumed.push(tile_name);
                    }
                }
                let (target, pai) = called_pair
                    .or(cur.last_offer)
                    .ok_or_else(|| ReplayError::Format("ChiPengGang missing called tile".into()))?;
                for c in &consumed {
                    remove_one_tile(&mut cur.hands[usize::from(seat)], c);
                }
                match meld_type {
                    0 => {
                        let pair: [TileFace; 2] = consumed.try_into().map_err(|_| {
                            ReplayError::Format("majsoul chi requires 2 consumed tiles".into())
                        })?;
                        cur.round.events.push(Event::Chi {
                            seat: seat_from_u8(seat, cur.mode)?,
                            from: seat_from_u8(target, cur.mode)?,
                            called: pai,
                            consumed: pair,
                        });
                    }
                    1 => {
                        let pair: [TileFace; 2] = consumed.try_into().map_err(|_| {
                            ReplayError::Format("majsoul pon requires 2 consumed tiles".into())
                        })?;
                        cur.pons[usize::from(seat)].push([pai, pair[0], pair[1]]);
                        cur.round.events.push(Event::Pon {
                            seat: seat_from_u8(seat, cur.mode)?,
                            from: seat_from_u8(target, cur.mode)?,
                            called: pai,
                            consumed: pair,
                        });
                    }
                    2 => {
                        let triple: [TileFace; 3] = consumed.try_into().map_err(|_| {
                            ReplayError::Format(
                                "majsoul daiminkan requires 3 consumed tiles".into(),
                            )
                        })?;
                        cur.round.events.push(Event::OpenKan {
                            seat: seat_from_u8(seat, cur.mode)?,
                            from: seat_from_u8(target, cur.mode)?,
                            called: pai,
                            consumed: triple,
                        });
                    }
                    other => {
                        return Err(ReplayError::Format(format!(
                            "unknown majsoul ChiPengGang type {other}"
                        )));
                    }
                }
            }
            MajsoulAction::AnGangAddGang {
                seat,
                meld_type,
                tile,
                doras,
            } => {
                let Some(cur) = active.as_mut() else { continue };
                let _ = seat_from_u8(seat, cur.mode)?;
                let pai = parse_majsoul_tile(&tile)?;
                cur.last_offer = Some((seat, pai));

                if meld_type == 3 {
                    // 暗杠：从追踪的手牌取出同牌种的 4 张以保留准确的赤五标记。
                    let mut group: Vec<TileFace> = Vec::with_capacity(4);
                    let hand = &mut cur.hands[usize::from(seat)];
                    let mut idx = 0;
                    while idx < hand.len() && group.len() < 4 {
                        if is_same_tile_kind(&hand[idx], &pai) {
                            group.push(hand.remove(idx));
                        } else {
                            idx += 1;
                        }
                    }
                    if group.len() != 4 {
                        group = vec![pai; 4];
                    }
                    let consumed: [TileFace; 4] = group.try_into().expect("4 ankan tiles");
                    cur.round.events.push(Event::ConcealedKan {
                        seat: seat_from_u8(seat, cur.mode)?,
                        consumed,
                    });
                } else {
                    // 加杠：匹配该座先前的碰面子以保留原始赤五标记。
                    remove_one_tile(&mut cur.hands[usize::from(seat)], &pai);
                    let consumed = cur.pons[usize::from(seat)]
                        .iter()
                        .position(|pon| is_same_tile_kind(&pon[0], &pai))
                        .map(|pos| cur.pons[usize::from(seat)].remove(pos))
                        .ok_or_else(|| {
                            ReplayError::Format("added kan requires an earlier pon".into())
                        })?;
                    cur.round.events.push(Event::AddedKan {
                        seat: seat_from_u8(seat, cur.mode)?,
                        tile: pai,
                        consumed,
                    });
                }
                emit_new_doras(&mut cur.dora_count, &mut cur.round, &doras)?;
            }
            MajsoulAction::BaBei { seat, doras } => {
                let Some(cur) = active.as_mut() else { continue };
                let _ = seat_from_u8(seat, cur.mode)?;
                remove_one_tile(
                    &mut cur.hands[usize::from(seat)],
                    &TileFace {
                        copy: None,
                        kind: crate::core::TileType::NORTH,
                        red: false,
                    },
                );
                cur.last_offer = Some((
                    seat,
                    TileFace {
                        copy: None,
                        kind: crate::core::TileType::NORTH,
                        red: false,
                    },
                ));
                cur.round.events.push(Event::Kita {
                    seat: seat_from_u8(seat, cur.mode)?,
                    tile: TileFace {
                        copy: None,
                        kind: crate::core::TileType::NORTH,
                        red: false,
                    },
                });
                emit_new_doras(&mut cur.dora_count, &mut cur.round, &doras)?;
            }
            MajsoulAction::NewDora { dora } => {
                let Some(cur) = active.as_mut() else { continue };
                let marker = parse_majsoul_tile(&dora)?;
                cur.dora_count += 1;
                cur.round.events.push(Event::Dora { indicator: marker });
            }
            MajsoulAction::Hule {
                hules,
                delta_scores,
                doras,
            } => {
                let Some(mut cur) = active.take() else {
                    continue;
                };
                emit_new_doras(&mut cur.dora_count, &mut cur.round, &doras)?;
                let mode = cur.mode;
                let n = mode.player_count();
                let reported_deltas = delta_scores.filter(|d| d.len() >= n);
                let total_deltas = reported_deltas
                    .as_ref()
                    .map_or_else(|| vec![0; n], |d| d[..n].to_vec());
                let mut winners = Vec::with_capacity(hules.len());

                let per_winner_deltas = split_hule_deltas(
                    &hules,
                    &total_deltas,
                    cur.last_offer.as_ref().map(|(s, _)| *s),
                    n,
                );

                for (i, h) in hules.into_iter().enumerate() {
                    let seat = seat_from_u8(h.seat, mode)?;
                    let target_u8 = if h.zimo {
                        h.seat
                    } else {
                        cur.last_offer.as_ref().map(|(s, _)| *s).unwrap_or(h.seat)
                    };
                    let from = seat_from_u8(target_u8, mode)?;
                    let win_tile = parse_majsoul_tile(&h.hu_tile)?;

                    let mut uras = Vec::with_capacity(h.li_doras.len());
                    for u in &h.li_doras {
                        let m = parse_majsoul_tile(u)?;
                        uras.push(m);
                    }
                    let ura_opt = (!uras.is_empty()).then_some(uras);
                    let w_deltas = reported_deltas
                        .as_ref()
                        .and_then(|_| per_winner_deltas.get(i).cloned());

                    cur.round.events.push(Event::Win {
                        seat: seat_from_u8(h.seat, mode)?,
                        from: seat_from_u8(target_u8, mode)?,
                        tile: Some(win_tile),
                        deltas: w_deltas
                            .clone()
                            .map(|v| seat_map_from_vec(mode, v, "deltas"))
                            .transpose()?,
                        ura: ura_opt,
                    });
                    let delta_map = match w_deltas {
                        Some(d) => Some(seat_map_from_vec(mode, d, "hule deltas")?),
                        None => None,
                    };
                    winners.push(ReplayWinner {
                        seat,
                        from,
                        winning_tile: Some(win_tile),
                        han: h.count,
                        fu: h.fu,
                        points: h.point_sum.or(h.point_rong),
                        yakuman: h.yiman,
                        yaku: h.fans,
                        deltas: delta_map,
                    });
                }
                cur.round.events.push(Event::RoundEnded);
                cur.round.settlement = ReplaySettlement::Agari {
                    winners,
                    deltas: Some(seat_map_from_vec(mode, total_deltas, "hule total deltas")?),
                };
                output
                    .as_mut()
                    .expect("active round has a record")
                    .push(cur.round)?;
            }
            MajsoulAction::NoTile {
                liujumanguan,
                tenpai,
                delta_scores,
            } => {
                let Some(mut cur) = active.take() else {
                    continue;
                };
                let mode = cur.mode;
                let n = mode.player_count();
                if let Some(pending) = cur.pending_riichi.take() {
                    cur.round.events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(pending, cur.mode)?,
                    });
                }
                let reported_deltas = delta_scores
                    .filter(|d| d.len() >= n)
                    .map(|d| d[..n].to_vec());
                let deltas = reported_deltas.clone().unwrap_or_else(|| vec![0; n]);
                let reason = Some(
                    if liujumanguan {
                        "nagashi_mangan"
                    } else {
                        "exhaustive_draw"
                    }
                    .to_string(),
                );
                cur.round.events.push(Event::DrawnRound {
                    declarer: None,
                    reason: reason.clone(),
                    deltas: reported_deltas
                        .map(|v| seat_map_from_vec(mode, v, "deltas"))
                        .transpose()?,
                });
                cur.round.events.push(Event::RoundEnded);
                let tenpai_map = if tenpai.len() >= n {
                    Some(seat_map_from_vec(mode, tenpai[..n].to_vec(), "tenpai")?)
                } else {
                    None
                };
                cur.round.settlement = ReplaySettlement::Draw {
                    reason,
                    declarer: None,
                    tenpai: tenpai_map,
                    deltas: Some(seat_map_from_vec(mode, deltas, "notile deltas")?),
                };
                output
                    .as_mut()
                    .expect("active round has a record")
                    .push(cur.round)?;
            }
            MajsoulAction::LiuJu {
                lj_type,
                seat,
                liqi,
            } => {
                let Some(mut cur) = active.take() else {
                    continue;
                };
                let mode = cur.mode;
                let n = mode.player_count();
                if let Some(liqi_seat) = liqi {
                    cur.round.events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(liqi_seat, cur.mode)?,
                    });
                    if cur.pending_riichi == Some(liqi_seat) {
                        cur.pending_riichi = None;
                    }
                } else if lj_type == 3 {
                    if let Some(pending) = cur.pending_riichi.take() {
                        cur.round.events.push(Event::RiichiEstablished {
                            seat: seat_from_u8(pending, cur.mode)?,
                        });
                    }
                }
                let reason = Some(
                    match lj_type {
                        1 => "kyuushu_kyuuhai",
                        2 => "four_wind_discards",
                        3 => "four_riichi",
                        4 => "four_kans",
                        5 => "triple_ron",
                        _ => "abortive_draw",
                    }
                    .to_string(),
                );
                let declarer = (lj_type == 1)
                    .then(|| seat_from_u8(seat, mode))
                    .transpose()?;
                let deltas = vec![0; n];
                cur.round.events.push(Event::DrawnRound {
                    declarer,
                    reason: reason.clone(),
                    deltas: Some(seat_map_from_vec(mode, deltas.clone(), "deltas")?),
                });
                cur.round.events.push(Event::RoundEnded);
                cur.round.settlement = ReplaySettlement::Draw {
                    reason,
                    declarer,
                    tenpai: None,
                    deltas: Some(seat_map_from_vec(mode, deltas, "liuju deltas")?),
                };
                output
                    .as_mut()
                    .expect("active round has a record")
                    .push(cur.round)?;
            }
        }
    }

    if let Some(cur) = active.take() {
        output
            .as_mut()
            .expect("active round has a record")
            .push(cur.round)?;
    }

    let writer =
        output.ok_or_else(|| ReplayError::Format("majsoul replay contains no rounds".into()))?;
    let mode = detected_mode.unwrap_or(GameMode::FourPlayer);
    let players = SeatMap::from_fn(mode, |seat| {
        if let Some(p) = meta
            .players
            .iter()
            .find(|p| usize::from(p.seat) == seat.index())
        {
            ReplayPlayer {
                seat,
                name: p.name.clone(),
                account_id: p.account_id.clone(),
                rank: None,
                rating: None,
                final_points: p.final_points,
                final_score: p.final_score.clone(),
            }
        } else {
            ReplayPlayer::simple(seat, "")
        }
    });

    let mut record = writer.finish(players)?;
    record.game_id = meta.game_id;
    record.rule_label = meta.rule_label;
    Ok(record)
}

fn emit_new_doras(
    count: &mut usize,
    round: &mut RoundBuffer,
    doras: &[String],
) -> Result<(), ReplayError> {
    if doras.len() <= *count {
        return Ok(());
    }
    for raw in &doras[*count..] {
        let marker = parse_majsoul_tile(raw)?;
        *count += 1;
        round.events.push(Event::Dora { indicator: marker });
    }
    Ok(())
}

fn remove_one_tile(hand: &mut Vec<TileFace>, target: &TileFace) {
    if let Some(pos) = hand.iter().position(|t| t == target) {
        hand.remove(pos);
    } else if let Some(pos) = hand.iter().position(|t| is_same_tile_kind(t, target)) {
        hand.remove(pos);
    }
}

fn split_hule_deltas(
    hules: &[MajsoulHule],
    total: &[i32],
    loser_opt: Option<u8>,
    n: usize,
) -> Vec<Vec<i32>> {
    if hules.len() <= 1 {
        return vec![total.to_vec()];
    }
    let Some(loser) = loser_opt.map(usize::from).filter(|&l| l < n) else {
        return hules
            .iter()
            .enumerate()
            .map(|(i, _)| if i == 0 { total.to_vec() } else { vec![0; n] })
            .collect();
    };
    let mut out = Vec::with_capacity(hules.len());
    let mut remaining = total.to_vec();
    for (idx, h) in hules.iter().enumerate() {
        if idx + 1 == hules.len() {
            // 平台只给总点差。最后一条事件保留其余转账，包括第三方包牌。
            out.push(remaining);
            break;
        }
        let w = usize::from(h.seat);
        let mut d = vec![0i32; n];
        if w < n {
            let gain = remaining[w];
            d[w] = gain;
            d[loser] = -h
                .point_rong
                .unwrap_or(gain)
                .max(0)
                .min(remaining[loser].saturating_neg().max(0));
            remaining[w] = 0;
            remaining[loser] -= d[loser];
        }
        out.push(d);
    }
    out
}
