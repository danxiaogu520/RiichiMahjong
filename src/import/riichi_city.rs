//! Native Riichi City JSON replay parser (4-player and 3-player, plain or gzip).
use crate::import::model::RecordWriter;

use serde_json::Value;
use std::borrow::Cow;

use crate::core::{GameMode, Seat, SeatMap};

use crate::record::{Event, TileFace};
use crate::rules::GameLength;

use crate::import::model::{
    Record, RecordSource, ReplayPlayer, ReplaySettlement, ReplayWinner, ReplayYaku, RoundBuffer,
};
use crate::import::util::{
    decode_utf8, is_same_tile_kind, maybe_decompress_gzip, parse_riichi_city_tile, seat_from_u8,
    seat_map_from_vec,
};
use crate::import::ReplayError;

/// Parses plain or `.gz`-compressed native Riichi City JSON bytes
/// (supports both `{"code":0,"data":{"handRecord":...}}` envelopes and bare `{"handRecord":...}`).
pub fn parse_json_bytes(bytes: &[u8]) -> Result<Record, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let text = decode_utf8(&raw)?;
    parse_json(text)
}

/// Parses a native Riichi City JSON string.
pub fn parse_json(input: &str) -> Result<Record, ReplayError> {
    let root: Value = serde_json::from_str(input).map_err(|e| ReplayError::Json(e.to_string()))?;
    parse_value(&root)
}

pub(super) fn parse_value(root: &Value) -> Result<Record, ReplayError> {
    let payload = if root.get("handRecord").is_some() || root.get("hand_record").is_some() {
        root
    } else if let Some(data) = root.get("data").filter(|v| v.is_object()) {
        data
    } else {
        return Err(ReplayError::Format(
            "expected Riichi City JSON containing `handRecord` (or `data.handRecord`)".into(),
        ));
    };

    let hand_records = payload
        .get("handRecord")
        .or_else(|| payload.get("hand_record"))
        .and_then(Value::as_array)
        .ok_or_else(|| ReplayError::Format("missing `handRecord` array".into()))?;
    if hand_records.is_empty() {
        return Err(ReplayError::Format(
            "Riichi City `handRecord` is empty".into(),
        ));
    }

    let first_round = &hand_records[0];
    let first_players = first_round
        .get("players")
        .and_then(Value::as_array)
        .ok_or_else(|| ReplayError::Format("Riichi City round missing `players`".into()))?;
    let n = first_players.len();
    let mode = match n {
        3 => GameMode::ThreePlayer,
        4 => GameMode::FourPlayer,
        other => {
            return Err(ReplayError::Format(format!(
                "unsupported Riichi City player count {other}"
            )));
        }
    };

    // 按原始 position 排序得到座位环，再根据第一局庄家旋转对齐至 Seat::EAST..。
    let mut pos_entries: Vec<(usize, i64, String, i32)> = Vec::with_capacity(n);
    for (fallback_pos, p) in first_players.iter().enumerate() {
        let pos = get_u64(p, &["position", "position_at"])
            .map(|v| v as usize)
            .unwrap_or(fallback_pos);
        let uid = get_i64(p, &["userId", "user_id"])
            .ok_or_else(|| ReplayError::Format("player missing userId".into()))?;
        let nick = get_str(p, &["nickname", "nickName", "name"]).unwrap_or_default();
        let pts = get_i64(p, &["points", "hand_points"]).unwrap_or(0) as i32;
        pos_entries.push((pos, uid, nick, pts));
    }
    pos_entries.sort_by_key(|(pos, _, _, _)| *pos);
    let mut user_ids: Vec<i64> = pos_entries.iter().map(|(_, uid, _, _)| *uid).collect();
    let initial_total_points: i32 = pos_entries.iter().map(|(_, _, _, pts)| *pts).sum();

    let first_events = get_events(first_round)?;
    let first_chang_ci = get_u64(first_round, &["changCi", "chang_ci"]).unwrap_or(1) as usize;
    let first_expected_oya = first_chang_ci.saturating_sub(1) % n;
    if let Some(dealer_uid) = detect_round_dealer_uid(first_events)? {
        if let Some(pos_idx) = user_ids.iter().position(|&uid| uid == dealer_uid) {
            let shift = (pos_idx + n - first_expected_oya) % n;
            user_ids.rotate_left(shift);
        }
    }

    let mut players = SeatMap::from_fn(mode, |seat| {
        let uid = user_ids[seat.index()];
        let name = pos_entries
            .iter()
            .find(|(_, id, _, _)| *id == uid)
            .map(|(_, _, nick, _)| nick.clone())
            .unwrap_or_default();
        ReplayPlayer {
            seat,
            name,
            account_id: Some(uid.to_string()),
            rank: None,
            rating: None,
            final_points: None,
            final_score: None,
        }
    });

    let length = match get_u64(payload, &["round", "roundCount", "gameRound", "gameType"]) {
        Some(1) => Some(GameLength::Tonpuu),
        Some(2) => Some(GameLength::Hanchan),
        _ => None,
    };

    let game_id = get_str(payload, &["keyValue", "key_value", "paifuId", "paifu_id"])
        .or_else(|| get_u64(payload, &["roomId", "room_id"]).map(|id| id.to_string()));
    let rule_label = get_str(payload, &["roomName", "room_name", "classifyName"]);

    let red_fives = payload
        .get("aka")
        .or_else(|| payload.get("hasAka"))
        .and_then(Value::as_bool)
        .unwrap_or(true);

    let mut writer = RecordWriter::new(
        RecordSource::RiichiCityJson,
        crate::import::model::preset(RecordSource::RiichiCityJson, mode, length, red_fives),
    );

    for record in hand_records {
        let parsed = parse_round(record, mode, &user_ids, initial_total_points)?;
        if let Some(finals) = parsed.game_end_scores {
            for entry in finals {
                if let Some(idx) = user_ids.iter().position(|&id| id == entry.user_id) {
                    if let Some(seat) = Seat::from_index_in(idx, mode) {
                        players[seat].final_points = Some(entry.points);
                        if entry.score.is_some() {
                            players[seat].final_score = entry.score;
                        }
                    }
                }
            }
        }
        writer.push(parsed.round)?;
    }

    let mut record = writer.finish(players)?;
    record.game_id = game_id;
    record.rule_label = rule_label;
    Ok(record)
}

struct FinalScoreEntry {
    user_id: i64,
    points: i32,
    score: Option<String>,
}

struct ParsedRound {
    round: RoundBuffer,
    game_end_scores: Option<Vec<FinalScoreEntry>>,
}

struct PaishanDoras {
    dora_pool: Vec<TileFace>,
    ura_pool: Vec<TileFace>,
    wall_hint: Option<String>,
}

fn parse_round(
    record: &Value,
    mode: GameMode,
    user_ids: &[i64],
    initial_total_points: i32,
) -> Result<ParsedRound, ReplayError> {
    let n = mode.player_count();
    let seat_of = |uid: i64| -> Result<u8, ReplayError> {
        user_ids
            .iter()
            .position(|&id| id == uid)
            .map(|idx| idx as u8)
            .ok_or_else(|| ReplayError::Format(format!("unknown Riichi City userId {uid}")))
    };

    let quan_feng_raw = get_u64(record, &["quanFeng", "quan_feng"]).unwrap_or(0x31) as u32;
    let wind_face = parse_riichi_city_tile(quan_feng_raw)?
        .ok_or_else(|| ReplayError::Format("invalid Riichi City quanFeng".into()))?;
    let round_wind = wind_face.kind;
    if !(27..=30).contains(&round_wind.index()) {
        return Err(ReplayError::Format("invalid Riichi City round wind".into()));
    }
    let chang_ci = get_u64(record, &["changCi", "chang_ci"]).unwrap_or(1) as u8;
    let kyoku = chang_ci.max(1);
    let oya = ((kyoku - 1) as usize % n) as u8;
    let dealer = seat_from_u8(oya, mode)?;
    let honba_raw = get_u64(record, &["benChangNum", "ben_chang_num"]).unwrap_or(0);
    let honba = u16::try_from(honba_raw)
        .map_err(|_| ReplayError::Format(format!("honba out of u16 range: {honba_raw}")))?;

    let mut scores_vec = vec![0i32; n];
    if let Some(round_players) = record.get("players").and_then(Value::as_array) {
        for p in round_players {
            if let Some(uid) = get_i64(p, &["userId", "user_id"]) {
                let s = seat_of(uid)?;
                scores_vec[usize::from(s)] =
                    get_i64(p, &["points", "hand_points"]).unwrap_or(0) as i32;
            }
        }
    }
    let kyotaku_raw = get_u64(record, &["liZhiBangNum", "li_zhi_bang_num", "liqibang"])
        .unwrap_or_else(|| {
            let sum: i32 = scores_vec.iter().sum();
            let diff = initial_total_points.saturating_sub(sum);
            if diff > 0 {
                (diff / 1000) as u64
            } else {
                0
            }
        });
    let kyotaku = u16::try_from(kyotaku_raw).map_err(|_| {
        ReplayError::Format(format!("riichi sticks out of u16 range: {kyotaku_raw}"))
    })?;

    let PaishanDoras {
        dora_pool,
        ura_pool,
        wall_hint,
    } = extract_paishan_doras(record)?;

    let raw_events = get_events(record)?;
    let mut parsed_events = Vec::with_capacity(raw_events.len());
    for ev in raw_events {
        let ev_type = get_u64(ev, &["eventType", "event_type"]).unwrap_or(0);
        let uid = get_i64(ev, &["userId", "user_id"]);
        let data = parse_event_data(ev)?;
        parsed_events.push((ev_type, uid, data));
    }

    // 先收集 eventType == 1 的各家起手牌（庄家 14 张拆出最后一张作为首摸）。
    let mut initial_hands_vec = vec![Vec::<Option<TileFace>>::new(); n];
    let mut dealer_first_draw: Option<Option<TileFace>> = None;
    let mut explicit_initial_dora: Option<TileFace> = None;
    for (ev_type, uid_opt, data) in &parsed_events {
        if *ev_type != 1 {
            continue;
        }
        if explicit_initial_dora.is_none() {
            if let Some(code) = get_u64(data, &["bao_pai_card", "baoPaiCard"]) {
                if let Some(name) = parse_riichi_city_tile(code as u32)? {
                    explicit_initial_dora = Some(name);
                }
            }
        }
        let uid =
            uid_opt.ok_or_else(|| ReplayError::Format("eventType 1 missing userId".into()))?;
        let s = usize::from(seat_of(uid)?);
        let raw_cards = data
            .get("hand_cards")
            .and_then(Value::as_array)
            .ok_or_else(|| ReplayError::Format("eventType 1 missing hand_cards".into()))?;
        let mut hand = Vec::with_capacity(raw_cards.len());
        for c in raw_cards {
            let code = c
                .as_u64()
                .ok_or_else(|| ReplayError::Format(format!("invalid hand card {c}")))?
                as u32;
            hand.push(parse_riichi_city_tile(code)?);
        }
        if s == usize::from(oya) && hand.len() == 14 {
            dealer_first_draw = hand.pop();
        }
        initial_hands_vec[s] = hand;
    }

    let first_dora = explicit_initial_dora
        .or_else(|| {
            get_u64(record, &["baoPaiCard", "bao_pai_card"])
                .and_then(|c| parse_riichi_city_tile(c as u32).ok().flatten())
        })
        .or_else(|| dora_pool.first().cloned())
        .ok_or_else(|| ReplayError::Format("Riichi City round missing initial dora".into()))?;

    let mut dora_indicators = vec![first_dora];

    let mut hand_lens: Vec<usize> = initial_hands_vec.iter().map(Vec::len).collect();
    let mut events = vec![Event::RoundStarted {
        round_wind,
        indicator: first_dora,
        kyoku,
        honba,
        riichi_sticks: kyotaku,
        dealer,
        points: seat_map_from_vec(mode, scores_vec.clone(), "scores")?,
        hands: seat_map_from_vec(mode, initial_hands_vec, "hands")?,
    }];

    let mut last_draw: Vec<Option<TileFace>> = vec![None; n];
    let mut pons: Vec<Vec<[TileFace; 3]>> = vec![Vec::new(); n];
    let mut last_offer: Option<(u8, TileFace)> = None;
    let mut pending_riichi: Option<u8> = None;
    let mut abort_declarer: Option<Seat> = None;
    let mut settlement = ReplaySettlement::Incomplete;
    let mut game_end_scores: Option<Vec<FinalScoreEntry>> = None;

    if let Some(first_tile) = dealer_first_draw {
        last_draw[usize::from(oya)] = first_tile;
        events.push(Event::Draw {
            seat: seat_from_u8(oya, mode)?,
            tile: first_tile,
        });
    }

    for (ev_type, uid_opt, data) in &parsed_events {
        match *ev_type {
            1 | 3 | 8 | 9 | 11 => {}
            2 => {
                // 摸牌
                let code = get_u64(data, &["in_card"]).unwrap_or(0) as u32;
                let pai = parse_riichi_city_tile(code)?;
                let uid = uid_opt
                    .ok_or_else(|| ReplayError::Format("eventType 2 missing userId".into()))?;
                let actor = seat_of(uid)?;
                // A 14-tile opening already contributed the dealer's draw.
                if pai.is_none() && actor == oya && dealer_first_draw.is_some() && events.len() == 2
                {
                    continue;
                }
                if let Some(r_actor) = pending_riichi.take() {
                    events.push(Event::RiichiEstablished {
                        seat: seat_from_u8(r_actor, mode)?,
                    });
                }
                last_draw[usize::from(actor)] = pai;
                events.push(Event::Draw {
                    seat: seat_from_u8(actor, mode)?,
                    tile: pai,
                });
            }
            4 => {
                // 玩家动作
                let uid = uid_opt
                    .or_else(|| get_i64(data, &["user_id", "userId"]))
                    .ok_or_else(|| ReplayError::Format("eventType 4 missing userId".into()))?;
                let actor = seat_of(uid)?;
                let action = get_u64(data, &["action"]).unwrap_or(0);
                match action {
                    2..=4 => {
                        // 吃
                        if let Some(r_actor) = pending_riichi.take() {
                            events.push(Event::RiichiEstablished {
                                seat: seat_from_u8(r_actor, mode)?,
                            });
                        }
                        let pai = parse_required_card(data, "card")?;
                        let group = parse_card_list(data, "group_cards")?;
                        let consumed: [TileFace; 2] = group.try_into().map_err(|_| {
                            ReplayError::Format("Riichi City chi requires 2 group_cards".into())
                        })?;
                        let target = last_offer
                            .as_ref()
                            .map(|(s, _)| *s)
                            .unwrap_or_else(|| ((usize::from(actor) + n - 1) % n) as u8);
                        hand_lens[usize::from(actor)] =
                            hand_lens[usize::from(actor)].saturating_sub(3);
                        last_draw[usize::from(actor)] = None;
                        events.push(Event::Chi {
                            seat: seat_from_u8(actor, mode)?,
                            from: seat_from_u8(target, mode)?,
                            called: pai,
                            consumed,
                        });
                    }
                    5 => {
                        // 碰
                        if let Some(r_actor) = pending_riichi.take() {
                            events.push(Event::RiichiEstablished {
                                seat: seat_from_u8(r_actor, mode)?,
                            });
                        }
                        let pai = parse_required_card(data, "card")?;
                        let group = parse_card_list(data, "group_cards")?;
                        let consumed: [TileFace; 2] = group.try_into().map_err(|_| {
                            ReplayError::Format("Riichi City pon requires 2 group_cards".into())
                        })?;
                        let target = last_offer
                            .as_ref()
                            .map(|(s, _)| *s)
                            .unwrap_or_else(|| ((usize::from(actor) + n - 1) % n) as u8);
                        pons[usize::from(actor)].push([pai, consumed[0], consumed[1]]);
                        hand_lens[usize::from(actor)] =
                            hand_lens[usize::from(actor)].saturating_sub(3);
                        last_draw[usize::from(actor)] = None;
                        events.push(Event::Pon {
                            seat: seat_from_u8(actor, mode)?,
                            from: seat_from_u8(target, mode)?,
                            called: pai,
                            consumed,
                        });
                    }
                    6 => {
                        // 大明杠
                        if let Some(r_actor) = pending_riichi.take() {
                            events.push(Event::RiichiEstablished {
                                seat: seat_from_u8(r_actor, mode)?,
                            });
                        }
                        let pai = parse_required_card(data, "card")?;
                        let group = parse_card_list(data, "group_cards")?;
                        let consumed: [TileFace; 3] = group.try_into().map_err(|_| {
                            ReplayError::Format(
                                "Riichi City daiminkan requires 3 group_cards".into(),
                            )
                        })?;
                        let target = last_offer
                            .as_ref()
                            .map(|(s, _)| *s)
                            .unwrap_or_else(|| ((usize::from(actor) + n - 1) % n) as u8);
                        hand_lens[usize::from(actor)] =
                            hand_lens[usize::from(actor)].saturating_sub(3);
                        last_draw[usize::from(actor)] = None;
                        events.push(Event::OpenKan {
                            seat: seat_from_u8(actor, mode)?,
                            from: seat_from_u8(target, mode)?,
                            called: pai,
                            consumed,
                        });
                    }
                    8 => {
                        // 暗杠
                        let mut group = parse_card_list(data, "group_cards")?;
                        if group.len() == 3 {
                            let card = parse_required_card(data, "card")?;
                            group.insert(0, card);
                        }
                        if group.len() != 4 {
                            let card = parse_required_card(data, "card")?;
                            group = vec![card; 4];
                        }
                        let offer_pai = group[0];
                        let consumed: [TileFace; 4] = group.try_into().expect("4 ankan tiles");
                        hand_lens[usize::from(actor)] =
                            hand_lens[usize::from(actor)].saturating_sub(3);
                        last_draw[usize::from(actor)] = None;
                        last_offer = Some((actor, offer_pai));
                        events.push(Event::ConcealedKan {
                            seat: seat_from_u8(actor, mode)?,
                            consumed,
                        });
                    }
                    9 => {
                        // 加杠
                        let pai = parse_required_card(data, "card")?;
                        let consumed = pons[usize::from(actor)]
                            .iter()
                            .position(|pon| is_same_tile_kind(&pon[0], &pai))
                            .map(|pos| pons[usize::from(actor)].remove(pos))
                            .ok_or_else(|| {
                                ReplayError::Format("added kan requires an earlier pon".into())
                            })?;
                        last_draw[usize::from(actor)] = None;
                        last_offer = Some((actor, pai));
                        events.push(Event::AddedKan {
                            seat: seat_from_u8(actor, mode)?,
                            tile: pai,
                            consumed,
                        });
                    }
                    11 => {
                        // 打牌
                        let pai = parse_required_card(data, "card")?;
                        let is_li_zhi = data
                            .get("is_li_zhi")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        let tsumogiri =
                            data.get("is_mo_qie").and_then(Value::as_bool).or_else(|| {
                                let pos =
                                    data.get("move_cards_pos")?.as_array()?.first()?.as_u64()?;
                                Some(pos as usize == hand_lens[usize::from(actor)] + 1)
                            });
                        if is_li_zhi {
                            events.push(Event::RiichiDeclared {
                                seat: seat_from_u8(actor, mode)?,
                            });
                            pending_riichi = Some(actor);
                        }
                        last_draw[usize::from(actor)] = None;
                        last_offer = Some((actor, pai));
                        events.push(Event::Discard {
                            seat: seat_from_u8(actor, mode)?,
                            tile: pai,
                            tsumogiri,
                        });
                    }
                    12 => {
                        abort_declarer = Some(seat_from_u8(actor, mode)?);
                    }
                    13 => {
                        // 三麻拔北
                        let pai = parse_required_card(data, "card").unwrap_or(TileFace {
                            copy: None,
                            kind: crate::core::TileType::NORTH,
                            red: false,
                        });
                        last_draw[usize::from(actor)] = None;
                        last_offer = Some((actor, pai));
                        events.push(Event::Kita {
                            seat: seat_from_u8(actor, mode)?,
                            tile: pai,
                        });
                    }
                    7 | 10 => {
                        // 荣和 / 自摸动作通知；详细点数与番种在 eventType == 5 结算。
                    }
                    _ => {}
                }
            }
            7 => {
                // 翻杠宝牌指示牌
                let mut explicit = parse_card_list(data, "cards")?;
                if explicit.is_empty() {
                    explicit = parse_card_list(data, "dora_cards")?;
                }
                if explicit.is_empty() {
                    if let Some(code) = get_u64(data, &["card", "bao_pai_card"]) {
                        if let Some(name) = parse_riichi_city_tile(code as u32)? {
                            explicit.push(name);
                        }
                    }
                }
                if !explicit.is_empty() {
                    if explicit.len() > dora_indicators.len() {
                        for marker in &explicit[dora_indicators.len()..] {
                            dora_indicators.push(*marker);
                            events.push(Event::Dora { indicator: *marker });
                        }
                    } else if explicit.len() == 1 && dora_indicators.last() != Some(&explicit[0]) {
                        let marker = explicit.remove(0);
                        dora_indicators.push(marker);
                        events.push(Event::Dora { indicator: marker });
                    }
                } else if let Some(next_dora) = dora_pool.get(dora_indicators.len()).cloned() {
                    dora_indicators.push(next_dora);
                    events.push(Event::Dora {
                        indicator: next_dora,
                    });
                }
            }
            5 => {
                // 本局结算
                let mut deltas = vec![0i32; n];
                if let Some(profits) = data.get("user_profit").and_then(Value::as_array) {
                    for p in profits {
                        if let Some(uid) = get_i64(p, &["user_id", "userId"]) {
                            let s = seat_of(uid)?;
                            deltas[usize::from(s)] =
                                get_i64(p, &["point_profit"]).unwrap_or(0) as i32;
                        }
                    }
                }
                let end_type = get_u64(data, &["end_type"]).unwrap_or(7);
                let win_infos = data
                    .get("win_info")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();

                if end_type == 0 || end_type == 1 {
                    let is_tsumo = end_type == 1;
                    let any_riichi_win = win_infos.iter().any(win_info_has_riichi);
                    let mut explicit_uras = parse_card_list(data, "li_bao_pai")?;
                    if explicit_uras.is_empty() && any_riichi_win && !ura_pool.is_empty() {
                        let count = dora_indicators.len().min(ura_pool.len());
                        explicit_uras = ura_pool[..count].to_vec();
                    }

                    let ura_opt = (!explicit_uras.is_empty()).then_some(explicit_uras);

                    let positive_seats: Vec<u8> = deltas
                        .iter()
                        .enumerate()
                        .filter_map(|(i, &d)| (d > 0).then_some(i as u8))
                        .collect();
                    let loser_seat = if is_tsumo {
                        None
                    } else {
                        last_offer.as_ref().map(|(s, _)| *s).or_else(|| {
                            deltas
                                .iter()
                                .enumerate()
                                .find_map(|(i, &d)| (d < 0).then_some(i as u8))
                        })
                    };

                    // 多家荣和按放铳者下家起排序对齐 win_info。
                    let mut ordered_winners: Vec<u8> = Vec::new();
                    for (idx, wi) in win_infos.iter().enumerate() {
                        if let Some(uid) = get_i64(wi, &["user_id", "userId"]) {
                            ordered_winners.push(seat_of(uid)?);
                        } else if let Some(&s) = positive_seats.get(idx) {
                            ordered_winners.push(s);
                        }
                    }
                    if ordered_winners.is_empty() {
                        ordered_winners = positive_seats.clone();
                    } else if !is_tsumo && ordered_winners.len() > 1 {
                        if let Some(l) = loser_seat {
                            // 仅在 win_info 自身未带 user_id 时按头跳顺序排齐。
                            let has_uid = win_infos
                                .iter()
                                .all(|wi| get_i64(wi, &["user_id", "userId"]).is_some());
                            if !has_uid {
                                ordered_winners
                                    .sort_by_key(|&w| (usize::from(w) + n - usize::from(l)) % n);
                            }
                        }
                    }

                    let mut winners = Vec::with_capacity(ordered_winners.len());
                    let mut remaining_loser =
                        loser_seat.map(|l| deltas[usize::from(l)]).unwrap_or(0);
                    for (idx, &w_seat_u8) in ordered_winners.iter().enumerate() {
                        let wi = win_infos.get(idx);
                        let target_u8 = if is_tsumo {
                            w_seat_u8
                        } else {
                            loser_seat.unwrap_or(w_seat_u8)
                        };
                        let seat = seat_from_u8(w_seat_u8, mode)?;
                        let from = seat_from_u8(target_u8, mode)?;
                        let per_deltas = if ordered_winners.len() <= 1 || is_tsumo {
                            deltas.clone()
                        } else {
                            let mut d = vec![0i32; n];
                            let gain = deltas[usize::from(w_seat_u8)];
                            d[usize::from(w_seat_u8)] = gain;
                            if let Some(l) = loser_seat {
                                if idx + 1 == ordered_winners.len() {
                                    d[usize::from(l)] = remaining_loser;
                                } else {
                                    let pay = -gain;
                                    d[usize::from(l)] = pay;
                                    remaining_loser -= pay;
                                }
                            }
                            d
                        };
                        let win_tile = wi
                            .and_then(|v| get_u64(v, &["win_card", "hu_card", "card"]))
                            .and_then(|c| parse_riichi_city_tile(c as u32).ok().flatten())
                            .or_else(|| {
                                if is_tsumo {
                                    last_draw[usize::from(w_seat_u8)]
                                } else {
                                    last_offer.as_ref().map(|(_, p)| *p)
                                }
                            });
                        let (han, fu, points, yakuman, yaku) = match wi {
                            Some(v) => parse_win_info(v),
                            None => (None, None, None, false, Vec::new()),
                        };
                        events.push(Event::Win {
                            seat: seat_from_u8(w_seat_u8, mode)?,
                            from: seat_from_u8(target_u8, mode)?,
                            tile: win_tile,
                            deltas: Some(seat_map_from_vec(mode, per_deltas.clone(), "deltas")?),
                            ura: ura_opt.clone(),
                        });
                        winners.push(ReplayWinner {
                            seat,
                            from,
                            winning_tile: win_tile,
                            han,
                            fu,
                            points,
                            yakuman,
                            yaku,
                            deltas: Some(seat_map_from_vec(mode, per_deltas, "hora deltas")?),
                        });
                    }
                    settlement = ReplaySettlement::Agari {
                        winners,
                        deltas: Some(seat_map_from_vec(mode, deltas, "agari deltas")?),
                    };
                } else {
                    if let Some(r_actor) = pending_riichi.take() {
                        events.push(Event::RiichiEstablished {
                            seat: seat_from_u8(r_actor, mode)?,
                        });
                    }
                    let reason = Some(
                        match end_type {
                            2 => "kyuushu_kyuuhai",
                            3 => "four_wind_discards",
                            4 => "four_kans",
                            5 => "four_riichi",
                            6 => "triple_ron",
                            7 => "exhaustive_draw",
                            8 => "nagashi_mangan",
                            _ => "ryukyoku",
                        }
                        .to_string(),
                    );
                    events.push(Event::DrawnRound {
                        declarer: abort_declarer,
                        reason: reason.clone(),
                        deltas: Some(seat_map_from_vec(mode, deltas.clone(), "deltas")?),
                    });
                    settlement = ReplaySettlement::Draw {
                        reason,
                        declarer: abort_declarer,
                        tenpai: None,
                        deltas: Some(seat_map_from_vec(mode, deltas, "draw deltas")?),
                    };
                }
            }
            6 => {
                // 整场结束
                if let Some(list) = data
                    .get("user_data")
                    .or_else(|| data.get("players"))
                    .or_else(|| data.get("user_info"))
                    .and_then(Value::as_array)
                {
                    let mut finals = Vec::new();
                    for item in list {
                        if let Some(uid) = get_i64(item, &["user_id", "userId"]) {
                            if let Some(pts) =
                                get_i64(item, &["point_num", "points", "hand_points"])
                            {
                                let score = item
                                    .get("score")
                                    .or_else(|| item.get("pt"))
                                    .map(|v| v.to_string());
                                finals.push(FinalScoreEntry {
                                    user_id: uid,
                                    points: pts as i32,
                                    score,
                                });
                            }
                        }
                    }
                    if !finals.is_empty() {
                        game_end_scores = Some(finals);
                    }
                }
            }
            _ => {}
        }
    }

    if !matches!(settlement, ReplaySettlement::Incomplete) {
        events.push(Event::RoundEnded);
    }

    let round = RoundBuffer {
        wall_hint,
        events,
        settlement,
    };

    Ok(ParsedRound {
        round,
        game_end_scores,
    })
}

fn get_events(record: &Value) -> Result<&[Value], ReplayError> {
    record
        .get("handEventRecord")
        .or_else(|| record.get("hand_event_record"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| ReplayError::Format("Riichi City round missing `handEventRecord`".into()))
}

fn parse_event_data(ev: &Value) -> Result<Cow<'_, Value>, ReplayError> {
    match ev.get("data") {
        None | Some(Value::Null) => Ok(Cow::Owned(Value::Object(serde_json::Map::new()))),
        Some(Value::String(s)) if s.trim().is_empty() => {
            Ok(Cow::Owned(Value::Object(serde_json::Map::new())))
        }
        Some(Value::String(s)) => serde_json::from_str(s)
            .map(Cow::Owned)
            .map_err(|e| ReplayError::Json(format!("event data JSON: {e}"))),
        Some(other) => Ok(Cow::Borrowed(other)),
    }
}

fn detect_round_dealer_uid(events: &[Value]) -> Result<Option<i64>, ReplayError> {
    for ev in events {
        if get_u64(ev, &["eventType", "event_type"]) == Some(1) {
            let data = parse_event_data(ev)?;
            if data
                .get("hand_cards")
                .and_then(Value::as_array)
                .is_some_and(|a| a.len() == 14)
            {
                return Ok(get_i64(ev, &["userId", "user_id"]));
            }
        }
    }
    for ev in events {
        if get_u64(ev, &["eventType", "event_type"]) == Some(2) {
            if let Some(uid) = get_i64(ev, &["userId", "user_id"]) {
                return Ok(Some(uid));
            }
        }
    }
    Ok(None)
}

fn extract_paishan_doras(record: &Value) -> Result<PaishanDoras, ReplayError> {
    let Some(arr) = record
        .get("paiShan")
        .or_else(|| record.get("pai_shan"))
        .and_then(Value::as_array)
    else {
        return Ok(PaishanDoras {
            dora_pool: Vec::new(),
            ura_pool: Vec::new(),
            wall_hint: None,
        });
    };
    let len = arr.len();
    let mut codes = Vec::with_capacity(len);
    for item in arr {
        if let Some(v) = item.as_u64() {
            codes.push(v as u32);
        }
    }
    let hint = (!codes.is_empty()).then(|| {
        codes
            .iter()
            .map(|c| format!("{c:02x}"))
            .collect::<Vec<_>>()
            .join(",")
    });
    let mut doras = Vec::new();
    let mut uras = Vec::new();
    // 牌山末尾 14 张王牌：倒数 1..=4 为岭上牌，倒数 5/7/9/11/13 为表宝牌指示牌，6/8/10/12/14 为里宝牌指示牌。
    for offset in [5usize, 7, 9, 11, 13] {
        if codes.len() >= offset {
            if let Some(tile) = parse_riichi_city_tile(codes[codes.len() - offset])? {
                doras.push(tile);
            }
        }
    }
    for offset in [6usize, 8, 10, 12, 14] {
        if codes.len() >= offset {
            if let Some(tile) = parse_riichi_city_tile(codes[codes.len() - offset])? {
                uras.push(tile);
            }
        }
    }
    Ok(PaishanDoras {
        dora_pool: doras,
        ura_pool: uras,
        wall_hint: hint,
    })
}

fn parse_required_card(data: &Value, key: &str) -> Result<TileFace, ReplayError> {
    let code = data
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| ReplayError::Format(format!("Riichi City action missing `{key}`")))?
        as u32;
    let name = parse_riichi_city_tile(code)?
        .ok_or_else(|| ReplayError::Format(format!("Riichi City `{key}` was empty (0x00)")))?;
    Ok(name)
}

fn parse_card_list(data: &Value, key: &str) -> Result<Vec<TileFace>, ReplayError> {
    let Some(arr) = data.get(key).and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(code) = item.as_u64() {
            if let Some(name) = parse_riichi_city_tile(code as u32)? {
                out.push(name);
            }
        }
    }
    Ok(out)
}

fn win_info_has_riichi(wi: &Value) -> bool {
    wi.get("fang_info")
        .and_then(Value::as_array)
        .is_some_and(|arr| {
            arr.iter().any(|f| {
                matches!(
                    f.get("fang_type").and_then(Value::as_u64),
                    Some(0 | 15 | 51 | 52 | 53 | 54)
                )
            })
        })
}

fn parse_win_info(wi: &Value) -> (Option<u32>, Option<u32>, Option<i32>, bool, Vec<ReplayYaku>) {
    let fu = get_u64(wi, &["all_fu"])
        .map(|v| v as u32)
        .filter(|&v| v > 0);
    let han = get_u64(wi, &["all_fang_num"])
        .map(|v| v as u32)
        .filter(|&v| v > 0);
    let points = get_i64(wi, &["all_point"]).map(|v| v as i32);
    let mut yakuman = wi
        .get("is_yi_man")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let mut yaku = Vec::new();
    if let Some(arr) = wi.get("fang_info").and_then(Value::as_array) {
        for f in arr {
            let f_type = get_u64(f, &["fang_type"]).unwrap_or(u64::MAX);
            let f_num = get_u64(f, &["fang_num"]).map(|v| v as u32);
            if matches!(f_type, 31..=48) {
                yakuman = true;
            }
            yaku.push(ReplayYaku {
                name: riichi_city_yaku_name(f_type).into(),
                han: f_num,
            });
        }
    }
    (han, fu, points, yakuman, yaku)
}

fn riichi_city_yaku_name(id: u64) -> &'static str {
    match id {
        0 => "Riichi",
        1 => "MenzenTsumo",
        2 => "Ippatsu",
        3 => "RinshanKaihou",
        4 => "Haitei",
        5 => "Houtei",
        6 => "Chankan",
        7 => "Chun",
        8 => "Hatsu",
        9 => "Haku",
        10 => "RoundWind",
        11 => "SeatWind",
        12 => "Iipeikou",
        13 => "Pinfu",
        14 => "Tanyao",
        15 => "DoubleRiichi",
        16 => "Toitoi",
        17 => "Chiitoitsu",
        18 => "Sanankou",
        19 => "Sankantsu",
        20 => "Honroutou",
        21 => "Chanta",
        22 => "Ittsu",
        23 => "SanshokuDoujun",
        24 => "Shousangen",
        25 => "SanshokuDoukou",
        26 => "Junchan",
        27 => "Honitsu",
        28 => "Ryanpeikou",
        29 => "Chinitsu",
        30 => "NagashiMangan",
        31 => "Tenhou",
        32 => "Chiihou",
        33 => "Renhou",
        34 => "KokushiMusou",
        35 => "KokushiThirteenWait",
        36 => "ChuurenPoutou",
        37 => "PureChuurenPoutou",
        38 => "Suuankou",
        39 => "SuuankouTanki",
        40 => "Suukantsu",
        41 => "Chinroutou",
        42 => "Tsuuiisou",
        43 => "Daisuushii",
        44 => "Shousuushii",
        45 => "Daisangen",
        46 => "Ryuuiisou",
        47 => "PureRyuuiisou",
        48 => "Paarenchan",
        49 => "AkaDora",
        50 => "Dora",
        51 => "UraDora",
        52 | 54 => "OpenRiichi",
        53 => "OpenDoubleRiichi",
        55 => "Kita",
        56 => "North",
        _ => "Unknown",
    }
}

fn get_u64(v: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_u64))
}

fn get_i64(v: &Value, keys: &[&str]) -> Option<i64> {
    keys.iter().find_map(|k| v.get(*k).and_then(Value::as_i64))
}

fn get_str(v: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|k| v.get(*k).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}
