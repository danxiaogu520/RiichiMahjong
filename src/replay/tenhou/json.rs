use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::core::{GameMode, SeatMap};
use crate::engine::RiichiSticks;
use crate::mjai::Event;
use crate::rules::GameLength;

use crate::replay::model::{
    Replay, ReplayPlatform, ReplayPlayer, ReplayRound, ReplaySettlement, ReplayWinner, ReplayYaku,
};
use crate::replay::util::{
    decode_utf8, maybe_decompress_gzip, parse_tenhou6_tile, seat_from_u8, seat_map_from_vec,
    wind_from_index,
};
use crate::replay::ReplayError;

#[derive(Debug, Deserialize)]
struct RawTenhou6 {
    #[serde(default)]
    r#ref: Option<String>,
    #[serde(default)]
    name: Vec<String>,
    #[serde(default)]
    rule: RawRule,
    #[serde(default)]
    dan: Vec<String>,
    #[serde(default)]
    rate: Vec<Value>,
    #[serde(default)]
    sc: Option<Vec<Value>>,
    log: Vec<Vec<Value>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct RawRule {
    disp: String,
    aka: u8,
    aka51: u8,
    aka52: u8,
    aka53: u8,
}

/// Parses plain or `.gz`-compressed `tenhou.net/6` JSON bytes (4-player or 3-player; strips `tenhou.net/6/#json=` URL prefixes).
pub fn parse_json_bytes(bytes: &[u8]) -> Result<Replay, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let text = decode_utf8(&raw)?;
    parse_json(text)
}

/// Parses a `tenhou.net/6` JSON string (also accepts CityLogs output and `https://tenhou.net/6/#json=...` URLs).
pub fn parse_json(input: &str) -> Result<Replay, ReplayError> {
    let trimmed = input.trim();
    let json_text = trimmed
        .split_once("#json=")
        .map(|(_, rhs)| rhs)
        .unwrap_or(trimmed);
    let raw: RawTenhou6 =
        serde_json::from_str(json_text).map_err(|e| ReplayError::Json(e.to_string()))?;
    if raw.log.is_empty() {
        return Err(ReplayError::Format("tenhou.net/6 log has no rounds".into()));
    }

    let first_len = raw.log[0].len();
    let fourth_empty = first_len >= 17
        && raw.log[0].get(13).and_then(Value::as_array).is_some_and(Vec::is_empty);
    let is_sanma = raw.rule.disp.contains('三')
        || raw.rule.disp.contains("3-Player")
        || first_len == 14
        || raw.name.len() == 3
        || fourth_empty;
    let mode = if is_sanma { GameMode::ThreePlayer } else { GameMode::FourPlayer };
    let length = if raw.rule.disp.contains('東') || raw.rule.disp.contains("East") {
        Some(GameLength::Tonpuu)
    } else if raw.rule.disp.contains('南') || raw.rule.disp.contains("South") {
        Some(GameLength::Hanchan)
    } else {
        None
    };
    let red_fives = raw.rule.aka + raw.rule.aka51 + raw.rule.aka52 + raw.rule.aka53 > 0;

    let mut rounds = Vec::with_capacity(raw.log.len());
    for entry in &raw.log {
        rounds.push(parse_kyoku(entry, mode)?);
    }

    let final_scores = raw
        .sc
        .as_deref()
        .map(|scores| parse_final_scores(scores, mode))
        .transpose()?;
    let players = SeatMap::from_fn(mode, |seat| {
        let i = seat.index();
        let result = final_scores.as_ref().map(|scores| &scores[i]);
        ReplayPlayer {
            seat,
            name: raw.name.get(i).cloned().unwrap_or_default(),
            account_id: None,
            rank: raw.dan.get(i).filter(|s| !s.is_empty()).cloned(),
            rating: raw.rate.get(i).map(format_rate),
            final_points: result.map(|(points, _)| *points),
            final_score: result.map(|(_, score)| score.clone()),
        }
    });

    Ok(Replay {
        platform: ReplayPlatform::TenhouJson,
        config: None,
        mode,
        length,
        red_fives,
        game_id: raw.r#ref.filter(|s| !s.is_empty()),
        rule_label: (!raw.rule.disp.is_empty()).then_some(raw.rule.disp),
        players,
        rounds,
    })
}

fn parse_final_scores(scores: &[Value], mode: GameMode) -> Result<Vec<(i32, String)>, ReplayError> {
    let len = 2 * mode.player_count();
    if scores.len() != len && !(mode == GameMode::ThreePlayer && scores.len() == 8) {
        return Err(ReplayError::Format(
            "tenhou.net/6 `sc` has the wrong number of entries".into(),
        ));
    }
    scores[..len]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| {
            let points = value_to_i32(&pair[0], "final points")?;
            let score = pair[1].as_number().ok_or_else(|| {
                ReplayError::Format(format!("invalid final placement score: {}", pair[1]))
            })?;
            Ok((points, score.to_string()))
        })
        .collect()
}

fn format_rate(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

struct ParsedKyoku {
    round_num: u8,
    honba: u16,
    kyotaku: u16,
    scores: Vec<i32>,
    doras: Vec<String>,
    uras: Vec<String>,
    haipais: Vec<Vec<String>>,
    takes: Vec<Vec<Event>>,
    discards: Vec<Vec<Event>>,
    results: Vec<Value>,
}

fn parse_kyoku(entry: &[Value], mode: GameMode) -> Result<ReplayRound, ReplayError> {
    let n = mode.player_count();
    let expected_min = 4 + 3 * n + 1;
    if entry.len() < expected_min {
        return Err(ReplayError::Format(format!(
            "tenhou.net/6 round entry has {} elements, expected at least {expected_min}",
            entry.len()
        )));
    }
    let meta = entry[0]
        .as_array()
        .ok_or_else(|| ReplayError::Format("kyoku meta must be an array".into()))?;
    if meta.len() < 3 {
        return Err(ReplayError::Format("kyoku meta requires [kyoku, honba, kyotaku]".into()));
    }
    let round_num = value_to_u8(&meta[0], "kyoku")?;
    let honba = u16::try_from(value_to_u32(&meta[1], "honba")?)
        .map_err(|_| ReplayError::Format("honba out of u16 range".into()))?;
    let kyotaku = u16::try_from(value_to_u32(&meta[2], "kyotaku")?)
        .map_err(|_| ReplayError::Format("riichi sticks out of u16 range".into()))?;

    let scores_arr = entry[1]
        .as_array()
        .ok_or_else(|| ReplayError::Format("kyoku scores must be an array".into()))?;
    if scores_arr.len() < n {
        return Err(ReplayError::Format("kyoku scores too short".into()));
    }
    let scores: Vec<i32> =
        scores_arr[..n].iter().map(|v| value_to_i32(v, "score")).collect::<Result<_, _>>()?;

    let doras = parse_tile_array(&entry[2], "dora_indicators")?;
    let uras = parse_tile_array(&entry[3], "ura_indicators")?;

    let mut haipais = Vec::with_capacity(n);
    let mut takes = Vec::with_capacity(n);
    let mut discards = Vec::with_capacity(n);
    for actor in 0..n {
        let base = 4 + actor * 3;
        haipais.push(parse_tile_array(&entry[base], "haipai")?);
        let mut seat_takes = parse_takes(actor as u8, &entry[base + 1], mode)?;
        let mut seat_discards = parse_discards(actor as u8, &entry[base + 2])?;
        merge_tsumogiri(&mut seat_takes, &mut seat_discards);
        takes.push(seat_takes);
        discards.push(seat_discards);
    }

    let result_idx = if entry.len() >= 17 && mode == GameMode::ThreePlayer { 16 } else { 4 + 3 * n };
    let results = entry
        .get(result_idx)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let parsed = ParsedKyoku {
        round_num,
        honba,
        kyotaku,
        scores,
        doras,
        uras,
        haipais,
        takes,
        discards,
        results,
    };
    reconstruct_kyoku(&parsed, mode)
}

fn reconstruct_kyoku(parsed: &ParsedKyoku, mode: GameMode) -> Result<ReplayRound, ReplayError> {
    let round_wind = wind_from_index(parsed.round_num / 4)?;
    let kyoku = (parsed.round_num % 4) + 1;
    let oya = parsed.round_num % 4;
    let dealer = seat_from_u8(oya, mode)?;

    if parsed.doras.is_empty() {
        return Err(ReplayError::Format("tenhou.net/6 round missing initial dora indicator".into()));
    }

    let mut backtracks: HashMap<String, bool> = HashMap::new();
    let events = loop {
        match attempt_reconstruct(parsed, mode, round_wind, kyoku, oya, &mut backtracks) {
            Ok(evs) => break evs,
            Err(err) => {
                if backtracks.values().any(|&use_first| use_first) {
                    continue;
                }
                return Err(err);
            }
        }
    };

    let (settlement, end_events) = parse_results(&parsed.results, &parsed.uras, mode)?;
    let mut full_events = events;
    full_events.extend(end_events);
    full_events.push(Event::EndKyoku);

    Ok(ReplayRound {
        round_wind,
        kyoku,
        honba: parsed.honba,
        riichi_sticks: RiichiSticks::new(parsed.kyotaku),
        dealer,
        points: seat_map_from_vec(mode, parsed.scores.clone(), "scores")?,
        initial_hands: seat_map_from_vec(mode, parsed.haipais.clone(), "initial_hands")?,
        dora_indicators: parsed.doras.clone(),
        ura_indicators: parsed.uras.clone(),
        wall_hint: None,
        events: full_events,
        settlement,
    })
}

fn attempt_reconstruct(
    parsed: &ParsedKyoku,
    mode: GameMode,
    round_wind: crate::core::TileType,
    kyoku: u8,
    oya: u8,
    backtracks: &mut HashMap<String, bool>,
) -> Result<Vec<Event>, ReplayError> {
    let n = mode.player_count();
    let mut events = Vec::new();
    let mut dora_iter = parsed.doras.iter().cloned();
    let first_dora = dora_iter
        .next()
        .ok_or_else(|| ReplayError::Format("missing initial dora indicator".into()))?;

    events.push(Event::StartKyoku {
        bakaze: crate::mjai::tile_type_name(round_wind, false),
        dora_marker: first_dora,
        kyoku,
        honba: parsed.honba,
        kyotaku: parsed.kyotaku,
        oya,
        scores: parsed.scores.clone(),
        tehais: parsed.haipais.clone(),
    });

    let mut remaining_discards: Vec<HashMap<String, usize>> = (0..n)
        .map(|a| {
            let mut m = HashMap::new();
            for ev in &parsed.discards[a] {
                if let Event::Dahai { pai, .. } = ev {
                    *m.entry(pai.clone()).or_insert(0) += 1;
                }
            }
            m
        })
        .collect();

    let mut take_idx = vec![0usize; n];
    let mut discard_idx = vec![0usize; n];
    let mut pending_reach: Option<usize> = None;
    let mut last_discard = String::new();
    let mut last_actor: Option<u8> = None;
    let mut need_dora_at_discard = false;
    let mut need_dora_at_tsumo = false;
    let mut actor = usize::from(oya);

    loop {
        let take = parsed.takes[actor].get(take_idx[actor]).ok_or_else(|| {
            ReplayError::Format(format!(
                "insufficient takes at round {} honba {} actor {actor}",
                parsed.round_num, parsed.honba
            ))
        })?;
        take_idx[actor] += 1;

        if let Some(reach_actor) = pending_reach.take() {
            events.push(Event::ReachAccepted { actor: reach_actor as u8 });
        }

        match take {
            Event::Chi { target, pai, .. } | Event::Pon { target, pai, .. } => {
                if Some(*target) != last_actor || pai != &last_discard {
                    return Err(ReplayError::Format(format!(
                        "unexpected naki {take:?}, expected tile `{last_discard}` from {last_actor:?}"
                    )));
                }
                if need_dora_at_discard {
                    if let Some(dora) = dora_iter.next() {
                        events.push(Event::Dora { dora_marker: dora });
                    }
                    need_dora_at_discard = false;
                }
            }
            Event::Daiminkan { target, pai, .. } => {
                if Some(*target) != last_actor || pai != &last_discard {
                    return Err(ReplayError::Format(format!(
                        "unexpected daiminkan {take:?}, expected tile `{last_discard}` from {last_actor:?}"
                    )));
                }
                events.push(take.clone());
                need_dora_at_discard = true;
                continue;
            }
            Event::Tsumo { .. } if need_dora_at_tsumo => {
                if let Some(dora) = dora_iter.next() {
                    events.push(Event::Dora { dora_marker: dora });
                }
                need_dora_at_tsumo = false;
            }
            _ => {}
        }

        events.push(take.clone());

        if discard_idx[actor] >= parsed.discards[actor].len() {
            break;
        }

        let discard = parsed.discards[actor][discard_idx[actor]].clone();
        discard_idx[actor] += 1;

        if let Event::Dahai { pai, .. } = &discard {
            last_discard = pai.clone();
            if let Some(cnt) = remaining_discards[actor].get_mut(pai) {
                *cnt = cnt.saturating_sub(1);
            }
        }

        if need_dora_at_discard {
            match &discard {
                Event::Dahai { .. } | Event::Reach { .. } | Event::Ankan { .. } => {
                    if let Some(dora) = dora_iter.next() {
                        events.push(Event::Dora { dora_marker: dora });
                    }
                    need_dora_at_discard = false;
                }
                Event::Kakan { .. } => {
                    need_dora_at_tsumo = true;
                }
                _ => {}
            }
        }

        events.push(discard.clone());

        if matches!(discard, Event::Reach { .. }) {
            pending_reach = Some(actor);
            let dahai = parsed.discards[actor].get(discard_idx[actor]).ok_or_else(|| {
                ReplayError::Format(format!("missing dahai after reach for actor {actor}"))
            })?;
            discard_idx[actor] += 1;
            if let Event::Dahai { pai, .. } = dahai {
                last_discard = pai.clone();
                if let Some(cnt) = remaining_discards[actor].get_mut(pai) {
                    *cnt = cnt.saturating_sub(1);
                }
            }
            events.push(dahai.clone());
        }

        if (0..n).all(|a| take_idx[a] >= parsed.takes[a].len()) {
            break;
        }

        match discard {
            Event::Ankan { .. } => {
                if let Some(dora) = dora_iter.next() {
                    events.push(Event::Dora { dora_marker: dora });
                }
                continue;
            }
            Event::Kakan { .. } => {
                need_dora_at_discard = true;
                continue;
            }
            Event::Kita { .. } => {
                continue;
            }
            _ => {}
        }

        last_actor = Some(actor as u8);
        let next_caller = (0..n)
            .filter(|&a| a != actor)
            .filter_map(|a| {
                let next_take = parsed.takes[a].get(take_idx[a])?;
                let (target, pai, priority) = match next_take {
                    Event::Chi { target, pai, .. } => (*target, pai, 1u8),
                    Event::Pon { target, pai, .. } => (*target, pai, 2u8),
                    Event::Daiminkan { target, pai, .. } => (*target, pai, 3u8),
                    _ => return None,
                };
                (target == actor as u8 && pai == &last_discard).then_some((a, priority))
            })
            .max_by_key(|&(_, prio)| prio)
            .map(|(a, _)| a)
            .and_then(|caller| {
                if discard_idx[actor] >= parsed.discards[actor].len() {
                    return Some(caller);
                }
                let future_same = remaining_discards[actor].get(&last_discard).copied().unwrap_or(0) > 0;
                if !future_same {
                    return Some(caller);
                }
                match backtracks.entry(last_discard.clone()) {
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(true);
                        Some(caller)
                    }
                    std::collections::hash_map::Entry::Occupied(mut o) => {
                        if *o.get() {
                            *o.get_mut() = false;
                        }
                        None
                    }
                }
            });

        actor = next_caller.unwrap_or((actor + 1) % n);
    }

    if let Some(reach_actor) = pending_reach.take() {
        // 如果最后一打立直且结果并非荣和（如荒牌流局/四家立直），补齐立直成立。
        let is_agari = parsed
            .results
            .first()
            .and_then(Value::as_str)
            .is_some_and(|s| s == "和了");
        if !is_agari {
            events.push(Event::ReachAccepted { actor: reach_actor as u8 });
        }
    }

    if (0..n).any(|a| take_idx[a] < parsed.takes[a].len() || discard_idx[a] < parsed.discards[a].len()) {
        return Err(ReplayError::Format(format!(
            "unconsumed actions in tenhou.net/6 round {}",
            parsed.round_num
        )));
    }

    Ok(events)
}

fn parse_takes(actor: u8, val: &Value, mode: GameMode) -> Result<Vec<Event>, ReplayError> {
    let items = val
        .as_array()
        .ok_or_else(|| ReplayError::Format("takes must be an array".into()))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Some(code) = item.as_u64() {
            let pai = parse_tenhou6_tile(code as u16)?;
            out.push(Event::Tsumo { actor, pai });
        } else if let Some(s) = item.as_str() {
            out.push(parse_take_naki(actor, s, mode)?);
        } else {
            return Err(ReplayError::Format(format!("invalid take item {item}")));
        }
    }
    Ok(out)
}

fn parse_take_naki(actor: u8, s: &str, mode: GameMode) -> Result<Event, ReplayError> {
    let b = s.as_bytes();
    // 副露方向以四个固定座位编码，三麻也保留北席的位置。
    let target_for_rel = |position: u8| {
        let target = (actor + 3 - position) % 4;
        seat_from_u8(target, mode).map(|_| target)
    };

    if let Some(idx) = s.find('c') {
        if b.len() != 7 || idx != 0 {
            return Err(ReplayError::Format(format!("invalid chi string `{s}`")));
        }
        return Ok(Event::Chi {
            actor,
            target: target_for_rel(0)?,
            pai: parse_tenhou6_bytes(&b[1..3])?,
            consumed: [parse_tenhou6_bytes(&b[3..5])?, parse_tenhou6_bytes(&b[5..7])?],
        });
    }
    if let Some(idx) = s.find('p') {
        if b.len() != 7 {
            return Err(ReplayError::Format(format!("invalid pon string `{s}`")));
        }
        return match idx {
            0 => Ok(Event::Pon {
                actor,
                target: target_for_rel(0)?,
                pai: parse_tenhou6_bytes(&b[1..3])?,
                consumed: [parse_tenhou6_bytes(&b[3..5])?, parse_tenhou6_bytes(&b[5..7])?],
            }),
            2 => Ok(Event::Pon {
                actor,
                target: target_for_rel(1)?,
                pai: parse_tenhou6_bytes(&b[3..5])?,
                consumed: [parse_tenhou6_bytes(&b[0..2])?, parse_tenhou6_bytes(&b[5..7])?],
            }),
            4 => Ok(Event::Pon {
                actor,
                target: target_for_rel(2)?,
                pai: parse_tenhou6_bytes(&b[5..7])?,
                consumed: [parse_tenhou6_bytes(&b[0..2])?, parse_tenhou6_bytes(&b[2..4])?],
            }),
            _ => Err(ReplayError::Format(format!("invalid pon string `{s}`"))),
        };
    }
    if let Some(idx) = s.find('m') {
        if b.len() != 9 {
            return Err(ReplayError::Format(format!("invalid daiminkan string `{s}`")));
        }
        return match idx {
            0 => Ok(Event::Daiminkan {
                actor,
                target: target_for_rel(0)?,
                pai: parse_tenhou6_bytes(&b[1..3])?,
                consumed: [
                    parse_tenhou6_bytes(&b[3..5])?,
                    parse_tenhou6_bytes(&b[5..7])?,
                    parse_tenhou6_bytes(&b[7..9])?,
                ],
            }),
            2 => Ok(Event::Daiminkan {
                actor,
                target: target_for_rel(1)?,
                pai: parse_tenhou6_bytes(&b[3..5])?,
                consumed: [
                    parse_tenhou6_bytes(&b[0..2])?,
                    parse_tenhou6_bytes(&b[5..7])?,
                    parse_tenhou6_bytes(&b[7..9])?,
                ],
            }),
            6 => Ok(Event::Daiminkan {
                actor,
                target: target_for_rel(2)?,
                pai: parse_tenhou6_bytes(&b[7..9])?,
                consumed: [
                    parse_tenhou6_bytes(&b[0..2])?,
                    parse_tenhou6_bytes(&b[2..4])?,
                    parse_tenhou6_bytes(&b[4..6])?,
                ],
            }),
            _ => Err(ReplayError::Format(format!("invalid daiminkan string `{s}`"))),
        };
    }
    Err(ReplayError::Format(format!("unknown take naki `{s}`")))
}

fn parse_discards(actor: u8, val: &Value) -> Result<Vec<Event>, ReplayError> {
    let items = val
        .as_array()
        .ok_or_else(|| ReplayError::Format("discards must be an array".into()))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if let Some(code) = item.as_u64() {
            match code {
                0 => out.push(Event::Dahai { actor, pai: "?".into(), tsumogiri: Some(false) }),
                60 => out.push(Event::Dahai { actor, pai: "?".into(), tsumogiri: Some(true) }),
                other => {
                    let pai = parse_tenhou6_tile(other as u16)?;
                    out.push(Event::Dahai { actor, pai, tsumogiri: Some(false) });
                }
            }
        } else if let Some(s) = item.as_str() {
            let b = s.as_bytes();
            if let Some(idx) = s.find('k') {
                if b.len() != 9 {
                    return Err(ReplayError::Format(format!("invalid kakan string `{s}`")));
                }
                let ev = match idx {
                    0 => Event::Kakan {
                        actor,
                        pai: parse_tenhou6_bytes(&b[1..3])?,
                        consumed: [
                            parse_tenhou6_bytes(&b[3..5])?,
                            parse_tenhou6_bytes(&b[5..7])?,
                            parse_tenhou6_bytes(&b[7..9])?,
                        ],
                    },
                    2 => Event::Kakan {
                        actor,
                        pai: parse_tenhou6_bytes(&b[3..5])?,
                        consumed: [
                            parse_tenhou6_bytes(&b[0..2])?,
                            parse_tenhou6_bytes(&b[5..7])?,
                            parse_tenhou6_bytes(&b[7..9])?,
                        ],
                    },
                    4 => Event::Kakan {
                        actor,
                        pai: parse_tenhou6_bytes(&b[5..7])?,
                        consumed: [
                            parse_tenhou6_bytes(&b[0..2])?,
                            parse_tenhou6_bytes(&b[2..4])?,
                            parse_tenhou6_bytes(&b[7..9])?,
                        ],
                    },
                    _ => return Err(ReplayError::Format(format!("invalid kakan string `{s}`"))),
                };
                out.push(ev);
            } else if let Some(idx) = s.find('a') {
                if b.len() != 9 || idx != 6 {
                    return Err(ReplayError::Format(format!("invalid ankan string `{s}`")));
                }
                out.push(Event::Ankan {
                    actor,
                    consumed: [
                        parse_tenhou6_bytes(&b[0..2])?,
                        parse_tenhou6_bytes(&b[2..4])?,
                        parse_tenhou6_bytes(&b[4..6])?,
                        parse_tenhou6_bytes(&b[7..9])?,
                    ],
                });
            } else if s.starts_with('f') && b.len() == 3 {
                let pai = parse_tenhou6_bytes(&b[1..3])?;
                out.push(Event::Kita { actor, pai });
            } else if s.starts_with('r') && b.len() == 3 {
                out.push(Event::Reach { actor });
                if &b[1..3] == b"60" {
                    out.push(Event::Dahai { actor, pai: "?".into(), tsumogiri: Some(true) });
                } else {
                    let pai = parse_tenhou6_bytes(&b[1..3])?;
                    out.push(Event::Dahai { actor, pai, tsumogiri: Some(false) });
                }
            } else {
                return Err(ReplayError::Format(format!("unknown discard string `{s}`")));
            }
        } else {
            return Err(ReplayError::Format(format!("invalid discard item {item}")));
        }
    }
    Ok(out)
}

fn merge_tsumogiri(takes: &mut [Event], discards: &mut Vec<Event>) {
    let mut di = 0;
    for take in takes.iter() {
        if di >= discards.len() {
            break;
        }
        if matches!(discards[di], Event::Reach { .. }) {
            di += 1;
            if di >= discards.len() {
                break;
            }
        }
        if let Event::Dahai { pai, tsumogiri, .. } = &mut discards[di] {
            if *tsumogiri == Some(true) && pai == "?" {
                if let Event::Tsumo { pai: drawn, .. } = take {
                    *pai = drawn.clone();
                }
            } else if *tsumogiri == Some(false) && pai == "?" {
                // 大明杠后的 `0` 占位符：直接移除并让下一次摸牌对齐当前弃牌下标。
                discards.remove(di);
                continue;
            }
        }
        di += 1;
    }
}

fn parse_results(
    results: &[Value],
    uras: &[String],
    mode: GameMode,
) -> Result<(ReplaySettlement, Vec<Event>), ReplayError> {
    let n = mode.player_count();
    let Some(status) = results.first().and_then(Value::as_str) else {
        return Ok((ReplaySettlement::Incomplete, Vec::new()));
    };
    if status == "和了" {
        let mut winners = Vec::new();
        let mut events = Vec::new();
        let mut total = vec![0i32; n];
        let ura_opt = (!uras.is_empty()).then(|| uras.to_vec());
        for pair in results[1..].as_chunks::<2>().0 {
            let delta_arr = pair[0]
                .as_array()
                .ok_or_else(|| ReplayError::Format("hora deltas must be array".into()))?;
            if delta_arr.len() < n {
                return Err(ReplayError::Format("hora deltas too short".into()));
            }
            let deltas: Vec<i32> = delta_arr[..n]
                .iter()
                .map(|v| value_to_i32(v, "delta"))
                .collect::<Result<_, _>>()?;
            for (acc, &val) in total.iter_mut().zip(deltas.iter()) {
                *acc += val;
            }
            let detail = pair[1]
                .as_array()
                .ok_or_else(|| ReplayError::Format("hora detail must be array".into()))?;
            let who = value_to_u8(
                detail.first().ok_or_else(|| ReplayError::Format("missing hora actor".into()))?,
                "hora.who",
            )?;
            let target = value_to_u8(
                detail.get(1).ok_or_else(|| ReplayError::Format("missing hora target".into()))?,
                "hora.target",
            )?;
            let seat = seat_from_u8(who, mode)?;
            let from = seat_from_u8(target, mode)?;
            let (fu, han) = detail.get(3).and_then(Value::as_str)
                .and_then(|summary| summary.split_once('符'))
                .map_or((None, None), |(fu, rest)| {
                    (fu.parse().ok(), rest.split_once(['飜', '翻']).and_then(|(han, _)| han.parse().ok()))
                });
            let mut yaku = Vec::new();
            for item in detail.iter().skip(4) {
                if let Some(text) = item.as_str() {
                    yaku.push(ReplayYaku { name: text.to_string(), han: None });
                }
            }
            events.push(Event::Hora {
                actor: who,
                target,
                pai: None,
                deltas: Some(deltas.clone()),
                ura_markers: ura_opt.clone(),
            });
            winners.push(ReplayWinner {
                seat,
                from,
                winning_tile: None,
                han,
                fu,
                points: None,
                yakuman: false,
                yaku,
                deltas: Some(seat_map_from_vec(mode, deltas, "hora deltas")?),
            });
        }
        Ok((
            ReplaySettlement::Agari {
                winners,
                deltas: seat_map_from_vec(mode, total, "total deltas")?,
            },
            events,
        ))
    } else {
        let reported_deltas = match results.get(1).and_then(Value::as_array) {
            Some(arr) if arr.len() >= n => Some(arr[..n]
                .iter()
                .map(|v| value_to_i32(v, "ryukyoku delta"))
                .collect::<Result<Vec<_>, _>>()?),
            _ if matches!(status, "全員聴牌" | "全員不聴" | "九種九牌" | "四風連打" | "四家立直" | "四槓散了" | "三家和了") => Some(vec![0; n]),
            _ => None,
        };
        let deltas = reported_deltas.clone().unwrap_or_else(|| vec![0; n]);
        let reason = Some(map_tenhou6_draw_reason(status));
        let event = Event::Ryukyoku {
            actor: None,
            reason: reason.clone(),
            deltas: reported_deltas,
        };
        Ok((
            ReplaySettlement::Draw {
                reason,
                declarer: None,
                tenpai: match status {
                    "全員聴牌" => Some(SeatMap::filled(mode, true)),
                    "全員不聴" => Some(SeatMap::filled(mode, false)),
                    _ => None,
                },
                deltas: seat_map_from_vec(mode, deltas, "ryukyoku deltas")?,
            },
            vec![event],
        ))
    }
}

fn map_tenhou6_draw_reason(status: &str) -> String {
    match status {
        "流局" | "全員聴牌" | "全員不聴" => "exhaustive_draw".into(),
        "流し満貫" => "nagashi_mangan".into(),
        "九種九牌" => "kyuushu_kyuuhai".into(),
        "四風連打" => "four_wind_discards".into(),
        "四家立直" => "four_riichi".into(),
        "四槓散了" => "four_kans".into(),
        "三家和了" => "triple_ron".into(),
        other => other.to_string(),
    }
}

fn parse_tile_array(val: &Value, field: &str) -> Result<Vec<String>, ReplayError> {
    let arr = val
        .as_array()
        .ok_or_else(|| ReplayError::Format(format!("{field} must be an array")))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let code = item
            .as_u64()
            .ok_or_else(|| ReplayError::Format(format!("non-integer tile in {field}: {item}")))?;
        out.push(parse_tenhou6_tile(code as u16)?);
    }
    Ok(out)
}

fn parse_tenhou6_bytes(bytes: &[u8]) -> Result<String, ReplayError> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| ReplayError::InvalidTile("non-utf8 tenhou6 tile".into()))?;
    let code: u16 = text
        .parse()
        .map_err(|_| ReplayError::InvalidTile(format!("tenhou6 tile `{text}`")))?;
    parse_tenhou6_tile(code)
}

fn value_to_u8(v: &Value, field: &str) -> Result<u8, ReplayError> {
    v.as_u64()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or_else(|| ReplayError::Format(format!("invalid u8 for {field}: {v}")))
}

fn value_to_u32(v: &Value, field: &str) -> Result<u32, ReplayError> {
    v.as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| ReplayError::Format(format!("invalid u32 for {field}: {v}")))
}

fn value_to_i32(v: &Value, field: &str) -> Result<i32, ReplayError> {
    v.as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(|| ReplayError::Format(format!("invalid i32 for {field}: {v}")))
}
