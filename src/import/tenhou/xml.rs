use crate::import::model::RecordWriter;
use quick_xml::events::attributes::{Attribute, Attributes};
use quick_xml::events::{BytesStart, Event as XmlEvent};
use quick_xml::Reader;
use std::borrow::Cow;

use crate::core::{GameMode, SeatMap};

use crate::record::{Event, TileFace};
use crate::rules::GameLength;

use crate::import::model::{
    Record, RecordSource, ReplayPlayer, ReplaySettlement, ReplayWinner, ReplayYaku, RoundBuffer,
};
use crate::import::util::{
    decode_utf8, maybe_decompress_gzip, parse_tenhou_xml_tile, percent_decode_utf8, seat_from_u8,
    seat_map_from_vec, wind_from_index,
};
use crate::import::ReplayError;

/// Parses plain or `.gz`-compressed Tenhou `.mjlog` XML bytes (4-player or 3-player).
pub fn parse_xml_bytes(bytes: &[u8]) -> Result<Record, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let text = decode_utf8(&raw)?;
    parse_xml(text)
}

/// Parses a Tenhou `.mjlog` XML string (4-player or 3-player).
pub fn parse_xml(xml: &str) -> Result<Record, ReplayError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut mode = GameMode::FourPlayer;
    let mut length: Option<GameLength> = None;
    let mut red_fives = true;
    let mut rule_label: Option<String> = None;
    let mut game_id: Option<String> = None;
    let mut wall_seed: Option<String> = None;
    let mut raw_names = vec![String::new(); 4];
    let mut raw_dans: Vec<String> = Vec::new();
    let mut raw_rates: Vec<String> = Vec::new();
    let mut final_owari: Option<Vec<(i32, String)>> = None;
    let mut saw_un = false;
    let mut started_taikyoku = false;

    struct XmlDraw {
        reason: Option<String>,
        tenpai: Option<SeatMap<bool>>,
        deltas: Vec<i32>,
    }

    struct ActiveRound {
        round: RoundBuffer,
        last_draw: [Option<u8>; 4],
        last_discard_actor: Option<u8>,
        winners: Vec<ReplayWinner>,
        total_deltas: Vec<i32>,
        has_agari: bool,
        draw: Option<XmlDraw>,
    }

    let mut output: Option<RecordWriter> = None;
    let mut active: Option<ActiveRound> = None;

    let finalize_round = |state: ActiveRound, mode: GameMode| -> Result<RoundBuffer, ReplayError> {
        let mut round = state.round;
        if (state.has_agari || state.draw.is_some())
            && !matches!(round.events.last(), Some(Event::RoundEnded))
        {
            round.events.push(Event::RoundEnded);
        }
        round.settlement = if state.has_agari {
            ReplaySettlement::Agari {
                winners: state.winners,
                deltas: Some(seat_map_from_vec(mode, state.total_deltas, "agari deltas")?),
            }
        } else if let Some(draw) = state.draw {
            ReplaySettlement::Draw {
                reason: draw.reason,
                declarer: None,
                tenpai: draw.tenpai,
                deltas: Some(seat_map_from_vec(mode, draw.deltas, "draw deltas")?),
            }
        } else {
            ReplaySettlement::Incomplete
        };
        Ok(round)
    };

    loop {
        match reader.read_event() {
            Ok(XmlEvent::Start(e)) | Ok(XmlEvent::Empty(e)) => {
                let name = e.name();
                let tag = std::str::from_utf8(name.as_ref())
                    .map_err(|err| ReplayError::Xml(err.to_string()))?;

                match tag {
                    "mjloggm" => {}
                    "SHUFFLE" => {
                        let mut attrs = TagAttributes::new(&e);
                        if let Some(seed) = attrs.take("seed")? {
                            wall_seed = Some(seed.into_owned());
                        }
                        if let Some(r) = attrs.take("ref")? {
                            if !r.is_empty() {
                                game_id = Some(r.into_owned());
                            }
                        }
                    }
                    "GO" => {
                        let mut attrs = TagAttributes::new(&e);
                        let go_type: u32 = attrs
                            .require("type")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid GO type".into()))?;
                        red_fives = (go_type & 0x02) == 0;
                        length = Some(if (go_type & 0x08) != 0 {
                            GameLength::Hanchan
                        } else {
                            GameLength::Tonpuu
                        });
                        mode = if (go_type & 0x10) != 0 {
                            GameMode::ThreePlayer
                        } else {
                            GameMode::FourPlayer
                        };
                        rule_label = Some(format_go_label(go_type));
                    }
                    "UN" => {
                        let mut attrs = TagAttributes::new(&e);
                        // 开场前的 UN 包含四家名字、段位、R 值；局中 UN 仅为断线重连通知。
                        if !started_taikyoku && !saw_un {
                            saw_un = true;
                            for (i, slot) in raw_names.iter_mut().enumerate().take(4) {
                                let key = format!("n{i}");
                                if let Some(val) = attrs.take(&key)? {
                                    *slot = percent_decode_utf8(&val);
                                }
                            }
                            if let Some(dan) = attrs.take("dan")? {
                                raw_dans = dan.split(',').map(str::to_string).collect();
                            }
                            if let Some(rate) = attrs.take("rate")? {
                                raw_rates = rate.split(',').map(str::to_string).collect();
                            }
                        }
                    }
                    "TAIKYOKU" => {
                        started_taikyoku = true;
                    }
                    "INIT" => {
                        let mut attrs = TagAttributes::new(&e);
                        let writer = output.get_or_insert_with(|| {
                            let mut writer = RecordWriter::new(
                                RecordSource::TenhouXml,
                                crate::import::model::preset(
                                    RecordSource::TenhouXml,
                                    mode,
                                    length,
                                    red_fives,
                                ),
                            );
                            // Most tags produce one event. Leave space for round
                            // endings and cap the estimate on untrusted input.
                            let tags = xml
                                .as_bytes()
                                .iter()
                                .take(64 * 1024)
                                .filter(|&&b| b == b'<')
                                .count();
                            writer.reserve_events((tags + 16).min(4096));
                            writer
                        });
                        let mut events = if let Some(prev) = active.take() {
                            writer.push(finalize_round(prev, mode)?)?
                        } else {
                            Vec::new()
                        };
                        let seed = parse_int_list::<i32>(&attrs.require("seed")?, "INIT.seed")?;
                        if seed.len() < 6 {
                            return Err(ReplayError::Xml("INIT.seed requires 6 integers".into()));
                        }
                        let round_num = u8::try_from(seed[0])
                            .map_err(|_| ReplayError::Xml("invalid round index".into()))?;
                        let round_wind = wind_from_index(round_num / 4)?;
                        let kyoku = round_num % 4 + 1;
                        let honba = u16::try_from(seed[1])
                            .map_err(|_| ReplayError::Xml("invalid honba".into()))?;
                        let kyotaku = u16::try_from(seed[2])
                            .map_err(|_| ReplayError::Xml("invalid riichi sticks".into()))?;
                        let dora_id = u8::try_from(seed[5])
                            .map_err(|_| ReplayError::Xml("invalid dora id".into()))?;
                        let dora_marker = parse_tenhou_xml_tile(dora_id, red_fives)?;

                        let oya: u8 = attrs
                            .require("oya")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid INIT.oya".into()))?;
                        let dealer = seat_from_u8(oya, mode)?;

                        let ten_raw = parse_int_list::<i32>(&attrs.require("ten")?, "INIT.ten")?;
                        if ten_raw.len() < mode.player_count() {
                            return Err(ReplayError::Xml("INIT.ten too short".into()));
                        }
                        let scores = SeatMap::from_fn(mode, |seat| ten_raw[seat.index()] * 100);

                        let mut hands_vec = Vec::with_capacity(mode.player_count());
                        for i in 0..mode.player_count() {
                            let key = format!("hai{i}");
                            let raw = attrs.require(&key)?;
                            let ids = parse_int_list::<u8>(&raw, &key)?;
                            let mut tiles = Vec::with_capacity(ids.len());
                            for id in ids {
                                tiles.push(Some(parse_tenhou_xml_tile(id, red_fives)?));
                            }
                            hands_vec.push(tiles);
                        }
                        events.push(Event::RoundStarted {
                            round_wind,
                            indicator: dora_marker,
                            kyoku,
                            honba,
                            riichi_sticks: kyotaku,
                            dealer,
                            points: scores,
                            hands: seat_map_from_vec(mode, hands_vec, "hands")?,
                        });
                        active = Some(ActiveRound {
                            round: RoundBuffer {
                                wall_hint: wall_seed.clone(),
                                events,
                                settlement: ReplaySettlement::Incomplete,
                            },
                            last_draw: [None; 4],
                            last_discard_actor: None,
                            winners: Vec::new(),
                            total_deltas: vec![0; mode.player_count()],
                            has_agari: false,
                            draw: None,
                        });
                    }
                    "DORA" => {
                        let mut attrs = TagAttributes::new(&e);
                        let hai: u8 = attrs
                            .require("hai")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid DORA.hai".into()))?;
                        let marker = parse_tenhou_xml_tile(hai, red_fives)?;
                        if let Some(cur) = active.as_mut() {
                            cur.round.events.push(Event::Dora { indicator: marker });
                        }
                    }
                    "REACH" => {
                        let mut attrs = TagAttributes::new(&e);
                        let who: u8 = attrs
                            .require("who")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid REACH.who".into()))?;
                        let step: u8 = attrs
                            .require("step")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid REACH.step".into()))?;
                        let _ = seat_from_u8(who, mode)?;
                        if let Some(cur) = active.as_mut() {
                            match step {
                                1 => cur.round.events.push(Event::RiichiDeclared {
                                    seat: seat_from_u8(who, mode)?,
                                }),
                                2 => cur.round.events.push(Event::RiichiEstablished {
                                    seat: seat_from_u8(who, mode)?,
                                }),
                                other => {
                                    return Err(ReplayError::Xml(format!(
                                        "unexpected REACH.step {other}"
                                    )));
                                }
                            }
                        }
                    }
                    "N" => {
                        let mut attrs = TagAttributes::new(&e);
                        let who: u8 = attrs
                            .require("who")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid N.who".into()))?;
                        let m: u16 = attrs
                            .require("m")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid N.m".into()))?;
                        let _ = seat_from_u8(who, mode)?;
                        if let Some(cur) = active.as_mut() {
                            cur.last_draw[usize::from(who)] = None;
                            let ev = decode_naki(who, m, mode, red_fives, cur.last_discard_actor)?;
                            cur.round.events.push(ev);
                        }
                    }
                    "AGARI" => {
                        let mut attrs = TagAttributes::new(&e);
                        let who: u8 = attrs
                            .require("who")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid AGARI.who".into()))?;
                        let from_who: u8 = attrs
                            .require("fromWho")?
                            .parse()
                            .map_err(|_| ReplayError::Xml("invalid AGARI.fromWho".into()))?;
                        let seat = seat_from_u8(who, mode)?;
                        let from = seat_from_u8(from_who, mode)?;
                        let winning_tile = match attrs.take("machi")? {
                            Some(val) if !val.is_empty() => {
                                let id: u8 = val
                                    .parse()
                                    .map_err(|_| ReplayError::Xml("invalid AGARI.machi".into()))?;
                                Some(parse_tenhou_xml_tile(id, red_fives)?)
                            }
                            _ => None,
                        };
                        let ura_markers = match attrs.take("doraHaiUra")? {
                            Some(val) if !val.is_empty() => {
                                let ids = parse_int_list::<u8>(&val, "AGARI.doraHaiUra")?;
                                let mut out = Vec::with_capacity(ids.len());
                                for id in ids {
                                    out.push(parse_tenhou_xml_tile(id, red_fives)?);
                                }
                                Some(out)
                            }
                            _ => None,
                        };
                        let deltas = parse_sc_deltas(attrs.take("sc")?.as_deref(), mode)?;
                        let (fu, points) = match attrs.take("ten")? {
                            Some(val) => {
                                let nums = parse_int_list::<i32>(&val, "AGARI.ten")?;
                                (
                                    nums.first().and_then(|&v| u32::try_from(v).ok()),
                                    nums.get(1).copied(),
                                )
                            }
                            None => (None, None),
                        };
                        let mut yaku = Vec::new();
                        let mut han_sum: u32 = 0;
                        let mut yakuman = false;
                        if let Some(val) = attrs.take("yaku")? {
                            let nums = parse_int_list::<u32>(&val, "AGARI.yaku")?;
                            for pair in nums.as_chunks::<2>().0 {
                                if pair[1] > 0 {
                                    yaku.push(ReplayYaku {
                                        name: tenhou_yaku_name(pair[0]).into(),
                                        han: Some(pair[1]),
                                    });
                                    han_sum += pair[1];
                                }
                            }
                        }
                        if let Some(val) = attrs.take("yakuman")? {
                            let nums = parse_int_list::<u32>(&val, "AGARI.yakuman")?;
                            if !nums.is_empty() {
                                yakuman = true;
                                for id in nums {
                                    yaku.push(ReplayYaku {
                                        name: tenhou_yaku_name(id).into(),
                                        han: Some(13),
                                    });
                                }
                            }
                        }
                        if let Some(owari) = attrs.take("owari")? {
                            final_owari = Some(parse_owari(&owari, mode)?);
                        }

                        if let Some(cur) = active.as_mut() {
                            let delta_map = if let Some(d) = deltas {
                                for (acc, &val) in cur.total_deltas.iter_mut().zip(d.iter()) {
                                    *acc += val;
                                }
                                Some(seat_map_from_vec(mode, d, "AGARI.sc")?)
                            } else {
                                None
                            };
                            cur.round.events.push(Event::Win {
                                seat,
                                from,
                                tile: winning_tile,
                                deltas: delta_map,
                                ura: ura_markers,
                            });
                            cur.has_agari = true;
                            cur.winners.push(ReplayWinner {
                                seat,
                                from,
                                winning_tile,
                                han: (!yakuman && han_sum > 0).then_some(han_sum),
                                fu,
                                points,
                                yakuman,
                                yaku,
                                deltas: delta_map,
                            });
                        }
                    }
                    "RYUUKYOKU" => {
                        let mut attrs = TagAttributes::new(&e);
                        let reason = attrs.take("type")?.map(|t| match t.as_ref() {
                            "nm" => "nagashi_mangan".to_string(),
                            "yao9" => "kyuushu_kyuuhai".to_string(),
                            "kaze4" => "four_wind_discards".to_string(),
                            "reach4" => "four_riichi".to_string(),
                            "ron3" => "triple_ron".to_string(),
                            "kan4" => "four_kans".to_string(),
                            other => other.to_string(),
                        });
                        let reported_deltas = parse_sc_deltas(attrs.take("sc")?.as_deref(), mode)?;
                        let deltas = reported_deltas
                            .clone()
                            .unwrap_or_else(|| vec![0; mode.player_count()]);
                        let mut tenpai_flags = vec![false; mode.player_count()];
                        let mut any_tenpai_attr = false;
                        for (i, flag) in tenpai_flags.iter_mut().enumerate() {
                            if attrs.take(&format!("hai{i}"))?.is_some() {
                                *flag = true;
                                any_tenpai_attr = true;
                            }
                        }
                        if let Some(owari) = attrs.take("owari")? {
                            final_owari = Some(parse_owari(&owari, mode)?);
                        }
                        if let Some(cur) = active.as_mut() {
                            let effective_reason =
                                reason.or_else(|| Some("exhaustive_draw".into()));
                            cur.round.events.push(Event::DrawnRound {
                                declarer: None,
                                reason: effective_reason.clone(),
                                deltas: reported_deltas
                                    .map(|v| seat_map_from_vec(mode, v, "deltas"))
                                    .transpose()?,
                            });
                            let tenpai = if any_tenpai_attr
                                || effective_reason.as_deref() == Some("exhaustive_draw")
                            {
                                Some(seat_map_from_vec(mode, tenpai_flags, "RYUUKYOKU.tenpai")?)
                            } else {
                                None
                            };
                            cur.draw = Some(XmlDraw {
                                reason: effective_reason,
                                tenpai,
                                deltas,
                            });
                        }
                    }
                    "BYE" => {}
                    other => {
                        if let Some((who, tile_id)) = parse_draw_tag(other) {
                            let _ = seat_from_u8(who, mode)?;
                            let pai = parse_tenhou_xml_tile(tile_id, red_fives)?;
                            if let Some(cur) = active.as_mut() {
                                cur.last_draw[usize::from(who)] = Some(tile_id);
                                cur.round.events.push(Event::Draw {
                                    seat: seat_from_u8(who, mode)?,
                                    tile: Some(pai),
                                });
                            }
                        } else if let Some((who, tile_id)) = parse_discard_tag(other) {
                            let _ = seat_from_u8(who, mode)?;
                            let pai = parse_tenhou_xml_tile(tile_id, red_fives)?;
                            if let Some(cur) = active.as_mut() {
                                let tsumogiri = cur.last_draw[usize::from(who)] == Some(tile_id);
                                cur.last_draw[usize::from(who)] = None;
                                cur.last_discard_actor = Some(who);
                                cur.round.events.push(Event::Discard {
                                    seat: seat_from_u8(who, mode)?,
                                    tile: pai,
                                    tsumogiri: Some(tsumogiri),
                                });
                            }
                        }
                    }
                }
            }
            Ok(XmlEvent::Eof) => break,
            Err(err) => return Err(ReplayError::Xml(err.to_string())),
            _ => {}
        }
    }

    let mut writer =
        output.ok_or_else(|| ReplayError::Xml("mjlog XML contains no INIT rounds".into()))?;
    if let Some(prev) = active.take() {
        writer.push(finalize_round(prev, mode)?)?;
    }

    let players = SeatMap::from_fn(mode, |seat| {
        let i = seat.index();
        let (final_points, final_score) = final_owari
            .as_ref()
            .and_then(|list| list.get(i))
            .map(|(pts, score)| (Some(*pts), Some(score.clone())))
            .unwrap_or((None, None));
        ReplayPlayer {
            seat,
            name: raw_names.get(i).cloned().unwrap_or_default(),
            account_id: None,
            rank: raw_dans.get(i).filter(|s| !s.is_empty()).cloned(),
            rating: raw_rates.get(i).filter(|s| !s.is_empty()).cloned(),
            final_points,
            final_score,
        }
    });

    let mut record = writer.finish(players)?;
    record.game_id = game_id;
    record.rule_label = rule_label;
    Ok(record)
}

fn parse_draw_tag(tag: &str) -> Option<(u8, u8)> {
    let bytes = tag.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let who = match bytes[0] {
        b'T' => 0,
        b'U' => 1,
        b'V' => 2,
        b'W' => 3,
        _ => return None,
    };
    let tile_id: u8 = tag[1..].parse().ok()?;
    (tile_id < 136).then_some((who, tile_id))
}

fn parse_discard_tag(tag: &str) -> Option<(u8, u8)> {
    let bytes = tag.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let who = match bytes[0] {
        b'D' => 0,
        b'E' => 1,
        b'F' => 2,
        b'G' => 3,
        _ => return None,
    };
    let tile_id: u8 = tag[1..].parse().ok()?;
    (tile_id < 136).then_some((who, tile_id))
}

fn decode_naki(
    who: u8,
    m: u16,
    mode: GameMode,
    red_fives: bool,
    last_discard_actor: Option<u8>,
) -> Result<Event, ReplayError> {
    let from_rel = (m & 0x0003) as u8;
    let resolve_target = |rel: u8| -> u8 {
        match mode {
            GameMode::FourPlayer => (who + rel) % 4,
            GameMode::ThreePlayer => {
                if let Some(last) = last_discard_actor {
                    if last != who && usize::from(last) < 3 {
                        return last;
                    }
                }
                match rel {
                    1 => (who + 1) % 3,
                    _ => (who + 2) % 3,
                }
            }
        }
    };

    if (m & 0x0004) != 0 {
        // 顺子（吃）
        let mut t = (m & 0xFC00) >> 10;
        let called_idx = (t % 3) as usize;
        t /= 3;
        let suit = t / 7;
        let start = t % 7;
        let copies = [(m & 0x0018) >> 3, (m & 0x0060) >> 5, (m & 0x0180) >> 7];
        let mut tiles = Vec::with_capacity(3);
        for (i, copy) in copies.into_iter().enumerate() {
            let id = ((suit * 9 + start + i as u16) * 4 + copy) as u8;
            tiles.push(parse_tenhou_xml_tile(id, red_fives)?);
        }
        let pai = tiles.remove(called_idx);
        let consumed: [TileFace; 2] = tiles
            .try_into()
            .map_err(|_| ReplayError::Xml("invalid chi meld".into()))?;
        return Ok(Event::Chi {
            seat: seat_from_u8(who, mode)?,
            from: seat_from_u8(resolve_target(3), mode)?,
            called: pai,
            consumed,
        });
    }

    let koutsu_type = (m & 0x0018) >> 3;
    if koutsu_type == 1 || koutsu_type == 2 {
        // 碰（1）或加杠（2）
        let unused_copy = ((m & 0x0060) >> 5) as u8;
        let mut t = (m & 0xFE00) >> 9;
        let called_idx = (t % 3) as usize;
        t /= 3;
        let kind = t as u8;
        let mut pon_tiles = Vec::with_capacity(3);
        for copy in 0u8..4 {
            if copy != unused_copy {
                pon_tiles.push(parse_tenhou_xml_tile(kind * 4 + copy, red_fives)?);
            }
        }
        if koutsu_type == 1 {
            let pai = pon_tiles.remove(called_idx);
            let consumed: [TileFace; 2] = pon_tiles
                .try_into()
                .map_err(|_| ReplayError::Xml("invalid pon meld".into()))?;
            return Ok(Event::Pon {
                seat: seat_from_u8(who, mode)?,
                from: seat_from_u8(resolve_target(from_rel), mode)?,
                called: pai,
                consumed,
            });
        } else {
            let added = parse_tenhou_xml_tile(kind * 4 + unused_copy, red_fives)?;
            let consumed: [TileFace; 3] = pon_tiles
                .try_into()
                .map_err(|_| ReplayError::Xml("invalid kakan meld".into()))?;
            return Ok(Event::AddedKan {
                seat: seat_from_u8(who, mode)?,
                tile: added,
                consumed,
            });
        }
    }

    // 拔北（0x0020）、暗杠（from_rel == 0）或大明杠（from_rel != 0）
    let tile_id = ((m & 0xFF00) >> 8) as u8;
    if (m & 0x0020) != 0 {
        let pai = parse_tenhou_xml_tile(tile_id, red_fives)?;
        return Ok(Event::Kita {
            seat: seat_from_u8(who, mode)?,
            tile: pai,
        });
    }

    let kind = tile_id / 4;
    let called_copy = tile_id % 4;
    if from_rel == 0 {
        let mut consumed = Vec::with_capacity(4);
        for copy in 0u8..4 {
            consumed.push(parse_tenhou_xml_tile(kind * 4 + copy, red_fives)?);
        }
        let consumed: [TileFace; 4] = consumed
            .try_into()
            .map_err(|_| ReplayError::Xml("invalid ankan meld".into()))?;
        Ok(Event::ConcealedKan {
            seat: seat_from_u8(who, mode)?,
            consumed,
        })
    } else {
        let pai = parse_tenhou_xml_tile(tile_id, red_fives)?;
        let mut consumed = Vec::with_capacity(3);
        for copy in 0u8..4 {
            if copy != called_copy {
                consumed.push(parse_tenhou_xml_tile(kind * 4 + copy, red_fives)?);
            }
        }
        let consumed: [TileFace; 3] = consumed
            .try_into()
            .map_err(|_| ReplayError::Xml("invalid minkan meld".into()))?;
        Ok(Event::OpenKan {
            seat: seat_from_u8(who, mode)?,
            from: seat_from_u8(resolve_target(from_rel), mode)?,
            called: pai,
            consumed,
        })
    }
}

// Each tag reads a field at most once. Keep skipped attributes for later
// lookups, preserving both source order checks and lazy entity decoding.
struct TagAttributes<'a> {
    remaining: Attributes<'a>,
    skipped: Vec<Attribute<'a>>,
}

impl<'a> TagAttributes<'a> {
    fn new(tag: &'a BytesStart<'_>) -> Self {
        Self {
            remaining: tag.attributes(),
            skipped: Vec::new(),
        }
    }

    fn take(&mut self, name: &str) -> Result<Option<Cow<'a, str>>, ReplayError> {
        let key = name.as_bytes();
        let attr = if let Some(i) = self
            .skipped
            .iter()
            .position(|attr| attr.key.as_ref() == key)
        {
            self.skipped.swap_remove(i)
        } else {
            loop {
                let Some(next) = self.remaining.next() else {
                    return Ok(None);
                };
                let attr = next.map_err(|err| ReplayError::Xml(err.to_string()))?;
                if attr.key.as_ref() == key {
                    break attr;
                }
                self.skipped.push(attr);
            }
        };
        attr.unescape_value()
            .map(Some)
            .map_err(|err| ReplayError::Xml(err.to_string()))
    }

    fn require(&mut self, name: &str) -> Result<Cow<'a, str>, ReplayError> {
        self.take(name)?
            .ok_or_else(|| ReplayError::Xml(format!("missing XML attribute `{name}`")))
    }
}

fn parse_int_list<T: std::str::FromStr>(raw: &str, field: &str) -> Result<Vec<T>, ReplayError> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    raw.split(',')
        .map(|part| {
            part.trim()
                .parse::<T>()
                .map_err(|_| ReplayError::Xml(format!("invalid integer in {field}: `{part}`")))
        })
        .collect()
}

fn parse_sc_deltas(sc: Option<&str>, mode: GameMode) -> Result<Option<Vec<i32>>, ReplayError> {
    let Some(raw) = sc else { return Ok(None) };
    let nums = parse_int_list::<i32>(raw, "sc")?;
    let need = mode.player_count() * 2;
    if nums.len() < need {
        return Err(ReplayError::Xml(format!(
            "sc has {} values, expected at least {need}",
            nums.len()
        )));
    }
    let deltas = (0..mode.player_count())
        .map(|i| nums[i * 2 + 1] * 100)
        .collect();
    Ok(Some(deltas))
}

fn parse_owari(raw: &str, mode: GameMode) -> Result<Vec<(i32, String)>, ReplayError> {
    let parts: Vec<&str> = raw.split(',').map(str::trim).collect();
    let need = mode.player_count() * 2;
    if parts.len() < need {
        return Err(ReplayError::Xml("invalid owari attribute".into()));
    }
    let mut out = Vec::with_capacity(mode.player_count());
    for i in 0..mode.player_count() {
        let ten: i32 = parts[i * 2]
            .parse()
            .map_err(|_| ReplayError::Xml(format!("invalid owari ten `{}`", parts[i * 2])))?;
        out.push((ten * 100, parts[i * 2 + 1].to_string()));
    }
    Ok(out)
}

fn format_go_label(go_type: u32) -> String {
    let mut s = String::new();
    s.push(if (go_type & 0x10) != 0 { '三' } else { '四' });
    s.push(match go_type & 0xA0 {
        0x00 => '般',
        0x80 => '上',
        0x20 => '特',
        0xA0 => '鳳',
        _ => '?',
    });
    s.push(if (go_type & 0x08) != 0 { '南' } else { '東' });
    if (go_type & 0x04) == 0 {
        s.push('喰');
    }
    if (go_type & 0x02) == 0 {
        s.push('赤');
    }
    if (go_type & 0x40) != 0 {
        s.push('速');
    }
    s
}

fn tenhou_yaku_name(id: u32) -> &'static str {
    match id {
        0 => "MenzenTsumo",
        1 => "Riichi",
        2 => "Ippatsu",
        3 => "Chankan",
        4 => "RinshanKaihou",
        5 => "Haitei",
        6 => "Houtei",
        7 => "Pinfu",
        8 => "Tanyao",
        9 => "Iipeikou",
        10 => "SeatWindEast",
        11 => "SeatWindSouth",
        12 => "SeatWindWest",
        13 => "SeatWindNorth",
        14 => "RoundWindEast",
        15 => "RoundWindSouth",
        16 => "RoundWindWest",
        17 => "RoundWindNorth",
        18 => "Haku",
        19 => "Hatsu",
        20 => "Chun",
        21 => "DoubleRiichi",
        22 => "Chiitoitsu",
        23 => "Chanta",
        24 => "Ittsu",
        25 => "SanshokuDoujun",
        26 => "SanshokuDoukou",
        27 => "Sankantsu",
        28 => "Toitoi",
        29 => "Sanankou",
        30 => "Shousangen",
        31 => "Honroutou",
        32 => "Ryanpeikou",
        33 => "Junchan",
        34 => "Honitsu",
        35 => "Chinitsu",
        36 => "Renhou",
        37 => "Tenhou",
        38 => "Chiihou",
        39 => "Daisangen",
        40 => "Suuankou",
        41 => "SuuankouTanki",
        42 => "Tsuuiisou",
        43 => "Ryuuiisou",
        44 => "Chinroutou",
        45 => "ChuurenPoutou",
        46 => "PureChuurenPoutou",
        47 => "KokushiMusou",
        48 => "KokushiThirteenWait",
        49 => "Daisuushii",
        50 => "Shousuushii",
        51 => "Suukantsu",
        52 => "Dora",
        53 => "UraDora",
        54 => "AkaDora",
        _ => "Unknown",
    }
}
