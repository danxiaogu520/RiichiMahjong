use crate::import::model::RecordWriter;
use std::collections::HashMap;

use serde::Deserialize;
use serde_json::Value;

use crate::core::{GameMode, SeatMap};

use crate::record::{Event, TileFace};
use crate::rules::GameLength;

use crate::import::model::{
    Record, RecordSource, ReplayPlayer, ReplaySettlement, ReplayWinner, ReplayYaku, RoundBuffer,
};
use crate::import::util::{
    decode_utf8, maybe_decompress_gzip, parse_tenhou6_tile, seat_from_u8, seat_map_from_vec,
    wind_from_index,
};
use crate::import::ReplayError;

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
pub fn parse_json_bytes(bytes: &[u8]) -> Result<Record, ReplayError> {
    let raw = maybe_decompress_gzip(bytes)?;
    let text = decode_utf8(&raw)?;
    parse_json(text)
}

/// Parses a `tenhou.net/6` JSON string (also accepts CityLogs output and `https://tenhou.net/6/#json=...` URLs).
pub fn parse_json(input: &str) -> Result<Record, ReplayError> {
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
        && raw.log[0]
            .get(13)
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty);
    let is_sanma = raw.rule.disp.contains('三')
        || raw.rule.disp.contains("3-Player")
        || first_len == 14
        || raw.name.len() == 3
        || fourth_empty;
    let mode = if is_sanma {
        GameMode::ThreePlayer
    } else {
        GameMode::FourPlayer
    };
    let length = if raw.rule.disp.contains('東') || raw.rule.disp.contains("East") {
        Some(GameLength::Tonpuu)
    } else if raw.rule.disp.contains('南') || raw.rule.disp.contains("South") {
        Some(GameLength::Hanchan)
    } else {
        None
    };
    let red_fives = raw.rule.aka + raw.rule.aka51 + raw.rule.aka52 + raw.rule.aka53 > 0;

    let mut writer = RecordWriter::new(
        RecordSource::TenhouJson,
        crate::import::model::preset(RecordSource::TenhouJson, mode, length, red_fives),
    );
    // Each seat contributes a starting hand, a take list and a discard
    // list. Reserve for the actions plus riichi, dora and settlement events
    // so the combined record need not repeatedly copy earlier rounds.
    let n = mode.player_count();
    let capacity = raw
        .log
        .iter()
        .filter_map(|entry| {
            let (seats, _) = entry.get(4..4 + 3 * n)?.as_chunks::<3>();
            let actions = seats
                .iter()
                .map(|[_, takes, discards]| {
                    takes.as_array().map_or(0, Vec::len) + discards.as_array().map_or(0, Vec::len)
                })
                .sum::<usize>();
            Some(actions + entry[2].as_array().map_or(0, Vec::len) + 3 * n + 1)
        })
        .sum::<usize>();
    writer.reserve_events(capacity + 1);
    for entry in &raw.log {
        writer.push(parse_kyoku(entry, mode)?)?;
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

    let mut record = writer.finish(players)?;
    record.game_id = raw.r#ref.filter(|s| !s.is_empty());
    record.rule_label = (!raw.rule.disp.is_empty()).then_some(raw.rule.disp);
    Ok(record)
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

struct ParsedKyoku<'a> {
    round_num: u8,
    honba: u16,
    kyotaku: u16,
    scores: SeatMap<i32>,
    doras: Vec<TileFace>,
    uras: Vec<TileFace>,
    haipais: Vec<Vec<TileFace>>,
    takes: Vec<Vec<Event>>,
    discards: Vec<Vec<Event>>,
    results: &'a [Value],
}

fn parse_kyoku(entry: &[Value], mode: GameMode) -> Result<RoundBuffer, ReplayError> {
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
        return Err(ReplayError::Format(
            "kyoku meta requires [kyoku, honba, kyotaku]".into(),
        ));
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
    let mut scores = SeatMap::filled(mode, 0);
    for (score, value) in scores.values_mut().zip(scores_arr) {
        *score = value_to_i32(value, "score")?;
    }

    let doras = parse_tile_array(&entry[2], "dora_indicators")?;
    let uras = parse_tile_array(&entry[3], "ura_indicators")?;

    let mut haipais = Vec::with_capacity(n);
    let mut takes = Vec::with_capacity(n);
    let mut discards = Vec::with_capacity(n);
    for actor in 0..n {
        let base = 4 + actor * 3;
        haipais.push(parse_tile_array(&entry[base], "haipai")?);
        let seat_takes = parse_takes(actor as u8, &entry[base + 1], mode)?;
        let seat_discards = parse_discards(mode, &seat_takes, actor as u8, &entry[base + 2])?;

        takes.push(seat_takes);
        discards.push(seat_discards);
    }

    let result_idx = if entry.len() >= 17 && mode == GameMode::ThreePlayer {
        16
    } else {
        4 + 3 * n
    };
    let results = entry
        .get(result_idx)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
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

fn reconstruct_kyoku(parsed: &ParsedKyoku<'_>, mode: GameMode) -> Result<RoundBuffer, ReplayError> {
    let round_wind = wind_from_index(parsed.round_num / 4)?;
    let kyoku = (parsed.round_num % 4) + 1;
    let oya = parsed.round_num % 4;

    if parsed.doras.is_empty() {
        return Err(ReplayError::Format(
            "tenhou.net/6 round missing initial dora indicator".into(),
        ));
    }

    let mut backtracks: HashMap<Option<TileFace>, bool> = HashMap::new();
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

    let (settlement, end_events) = parse_results(parsed.results, &parsed.uras, mode)?;
    let mut full_events = events;
    full_events.extend(end_events);
    if !matches!(settlement, ReplaySettlement::Incomplete) {
        full_events.push(Event::RoundEnded);
    }

    Ok(RoundBuffer {
        wall_hint: None,
        events: full_events,
        settlement,
    })
}

fn attempt_reconstruct(
    parsed: &ParsedKyoku<'_>,
    mode: GameMode,
    round_wind: crate::core::TileType,
    kyoku: u8,
    oya: u8,
    backtracks: &mut HashMap<Option<TileFace>, bool>,
) -> Result<Vec<Event>, ReplayError> {
    let n = mode.player_count();
    let mut remaining_takes = parsed.takes.iter().map(Vec::len).sum::<usize>();
    let actions = remaining_takes + parsed.discards.iter().map(Vec::len).sum::<usize>();
    // One opening, dora reveals, up to one riichi acceptance per seat,
    // and space for the result and end marker.
    let mut events = Vec::with_capacity(actions + parsed.doras.len() + n + 2);
    let mut dora_iter = parsed.doras.iter().cloned();
    let first_dora = dora_iter
        .next()
        .ok_or_else(|| ReplayError::Format("missing initial dora indicator".into()))?;

    events.push(Event::RoundStarted {
        round_wind,
        indicator: first_dora,
        kyoku,
        honba: parsed.honba,
        riichi_sticks: parsed.kyotaku,
        dealer: seat_from_u8(oya, mode)?,
        points: parsed.scores,
        hands: SeatMap::from_fn(mode, |seat| {
            parsed.haipais[seat.index()]
                .iter()
                .copied()
                .map(Some)
                .collect()
        }),
    });

    let mut take_idx = [0usize; 4];
    let mut discard_idx = [0usize; 4];
    let mut pending_reach: Option<usize> = None;
    let mut last_discard = None;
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
        remaining_takes -= 1;

        if let Some(reach_actor) = pending_reach.take() {
            events.push(Event::RiichiEstablished {
                seat: seat_from_u8(reach_actor as u8, mode)?,
            });
        }

        match take {
            Event::Chi {
                from: target,
                called: pai,
                ..
            }
            | Event::Pon {
                from: target,
                called: pai,
                ..
            } => {
                if Some(target.index() as u8) != last_actor || Some(*pai) != last_discard {
                    return Err(ReplayError::Format(format!(
                        "unexpected naki {take:?}, expected tile `{last_discard:?}` from {last_actor:?}"
                    )));
                }
                if need_dora_at_discard {
                    if let Some(dora) = dora_iter.next() {
                        events.push(Event::Dora { indicator: dora });
                    }
                    need_dora_at_discard = false;
                }
            }
            Event::OpenKan {
                from: target,
                called: pai,
                ..
            } => {
                if Some(target.index() as u8) != last_actor || Some(*pai) != last_discard {
                    return Err(ReplayError::Format(format!(
                        "unexpected daiminkan {take:?}, expected tile `{last_discard:?}` from {last_actor:?}"
                    )));
                }
                events.push(take.clone());
                need_dora_at_discard = true;
                continue;
            }
            Event::Draw { .. } if need_dora_at_tsumo => {
                if let Some(dora) = dora_iter.next() {
                    events.push(Event::Dora { indicator: dora });
                }
                need_dora_at_tsumo = false;
            }
            _ => {}
        }

        events.push(take.clone());

        if discard_idx[actor] >= parsed.discards[actor].len() {
            break;
        }

        let original = &parsed.discards[actor][discard_idx[actor]];
        let mut discard = original.clone();
        // Some CityLogs exports use the face instead of code 60 on the dealer's
        // opening draw. Only normalize when the starting hand rules out tedashi.
        if events.len() == 2 && actor == usize::from(oya) {
            if let (
                Event::Draw {
                    tile: Some(drawn), ..
                },
                Event::Discard {
                    tile, tsumogiri, ..
                },
            ) = (&take, &mut discard)
            {
                if drawn == tile && !parsed.haipais[actor].contains(drawn) {
                    *tsumogiri = Some(true);
                }
            }
        }
        discard_idx[actor] += 1;

        if let Event::Discard { tile: pai, .. } = &discard {
            last_discard = Some(*pai);
        }

        if need_dora_at_discard {
            match &discard {
                Event::Discard { .. }
                | Event::RiichiDeclared { .. }
                | Event::ConcealedKan { .. } => {
                    if let Some(dora) = dora_iter.next() {
                        events.push(Event::Dora { indicator: dora });
                    }
                    need_dora_at_discard = false;
                }
                Event::AddedKan { .. } => {
                    need_dora_at_tsumo = true;
                }
                _ => {}
            }
        }

        events.push(discard);

        if matches!(original, Event::RiichiDeclared { .. }) {
            pending_reach = Some(actor);
            let dahai = parsed.discards[actor]
                .get(discard_idx[actor])
                .ok_or_else(|| {
                    ReplayError::Format(format!("missing dahai after reach for actor {actor}"))
                })?;
            discard_idx[actor] += 1;
            if let Event::Discard { tile: pai, .. } = dahai {
                last_discard = Some(*pai);
            }
            events.push(dahai.clone());
        }

        if remaining_takes == 0 {
            break;
        }

        match original {
            Event::ConcealedKan { .. } => {
                if let Some(dora) = dora_iter.next() {
                    events.push(Event::Dora { indicator: dora });
                }
                continue;
            }
            Event::AddedKan { .. } => {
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
                    Event::Chi {
                        from: target,
                        called: pai,
                        ..
                    } => (*target, pai, 1u8),
                    Event::Pon {
                        from: target,
                        called: pai,
                        ..
                    } => (*target, pai, 2u8),
                    Event::OpenKan {
                        from: target,
                        called: pai,
                        ..
                    } => (*target, pai, 3u8),
                    _ => return None,
                };
                (target.index() == actor && Some(*pai) == last_discard).then_some((a, priority))
            })
            .max_by_key(|&(_, prio)| prio)
            .map(|(a, _)| a)
            .and_then(|caller| {
                // Only a matching call can be ambiguous. Search this
                // player's remaining river then, preserving red identity.
                let called = last_discard?;
                let future_same = parsed.discards[actor][discard_idx[actor]..]
                    .iter()
                    .any(|event| matches!(event, Event::Discard { tile, .. } if *tile == called));
                if !future_same {
                    return Some(caller);
                }
                match backtracks.entry(last_discard) {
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
            events.push(Event::RiichiEstablished {
                seat: seat_from_u8(reach_actor as u8, mode)?,
            });
        }
    }

    if (0..n)
        .any(|a| take_idx[a] < parsed.takes[a].len() || discard_idx[a] < parsed.discards[a].len())
    {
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
            out.push(Event::Draw {
                seat: seat_from_u8(actor, mode)?,
                tile: Some(pai),
            });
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
            seat: seat_from_u8(actor, mode)?,
            from: seat_from_u8(target_for_rel(0)?, mode)?,
            called: parse_tenhou6_bytes(&b[1..3])?,
            consumed: [
                parse_tenhou6_bytes(&b[3..5])?,
                parse_tenhou6_bytes(&b[5..7])?,
            ],
        });
    }
    if let Some(idx) = s.find('p') {
        if b.len() != 7 {
            return Err(ReplayError::Format(format!("invalid pon string `{s}`")));
        }
        return match idx {
            0 => Ok(Event::Pon {
                seat: seat_from_u8(actor, mode)?,
                from: seat_from_u8(target_for_rel(0)?, mode)?,
                called: parse_tenhou6_bytes(&b[1..3])?,
                consumed: [
                    parse_tenhou6_bytes(&b[3..5])?,
                    parse_tenhou6_bytes(&b[5..7])?,
                ],
            }),
            2 => Ok(Event::Pon {
                seat: seat_from_u8(actor, mode)?,
                from: seat_from_u8(target_for_rel(1)?, mode)?,
                called: parse_tenhou6_bytes(&b[3..5])?,
                consumed: [
                    parse_tenhou6_bytes(&b[0..2])?,
                    parse_tenhou6_bytes(&b[5..7])?,
                ],
            }),
            4 => Ok(Event::Pon {
                seat: seat_from_u8(actor, mode)?,
                from: seat_from_u8(target_for_rel(2)?, mode)?,
                called: parse_tenhou6_bytes(&b[5..7])?,
                consumed: [
                    parse_tenhou6_bytes(&b[0..2])?,
                    parse_tenhou6_bytes(&b[2..4])?,
                ],
            }),
            _ => Err(ReplayError::Format(format!("invalid pon string `{s}`"))),
        };
    }
    if let Some(idx) = s.find('m') {
        if b.len() != 9 {
            return Err(ReplayError::Format(format!(
                "invalid daiminkan string `{s}`"
            )));
        }
        return match idx {
            0 => Ok(Event::OpenKan {
                seat: seat_from_u8(actor, mode)?,
                from: seat_from_u8(target_for_rel(0)?, mode)?,
                called: parse_tenhou6_bytes(&b[1..3])?,
                consumed: [
                    parse_tenhou6_bytes(&b[3..5])?,
                    parse_tenhou6_bytes(&b[5..7])?,
                    parse_tenhou6_bytes(&b[7..9])?,
                ],
            }),
            2 => Ok(Event::OpenKan {
                seat: seat_from_u8(actor, mode)?,
                from: seat_from_u8(target_for_rel(1)?, mode)?,
                called: parse_tenhou6_bytes(&b[3..5])?,
                consumed: [
                    parse_tenhou6_bytes(&b[0..2])?,
                    parse_tenhou6_bytes(&b[5..7])?,
                    parse_tenhou6_bytes(&b[7..9])?,
                ],
            }),
            6 => Ok(Event::OpenKan {
                seat: seat_from_u8(actor, mode)?,
                from: seat_from_u8(target_for_rel(2)?, mode)?,
                called: parse_tenhou6_bytes(&b[7..9])?,
                consumed: [
                    parse_tenhou6_bytes(&b[0..2])?,
                    parse_tenhou6_bytes(&b[2..4])?,
                    parse_tenhou6_bytes(&b[4..6])?,
                ],
            }),
            _ => Err(ReplayError::Format(format!(
                "invalid daiminkan string `{s}`"
            ))),
        };
    }
    Err(ReplayError::Format(format!("unknown take naki `{s}`")))
}

fn parse_discards(
    mode: GameMode,
    takes: &[Event],
    actor: u8,
    val: &Value,
) -> Result<Vec<Event>, ReplayError> {
    let items = val
        .as_array()
        .ok_or_else(|| ReplayError::Format("discards must be an array".into()))?;
    let mut out = Vec::with_capacity(items.len());
    for (turn, item) in items.iter().enumerate() {
        let take = takes.get(turn);
        let drawn = || match take {
            Some(Event::Draw { tile: Some(t), .. }) => Ok(*t),
            _ => Err(ReplayError::Format("tsumogiri without a draw".into())),
        };

        if let Some(code) = item.as_u64() {
            match code {
                0 => continue,
                60 => out.push(Event::Discard {
                    seat: seat_from_u8(actor, mode)?,
                    tile: drawn()?,
                    tsumogiri: Some(true),
                }),
                other => {
                    let pai = parse_tenhou6_tile(other as u16)?;
                    out.push(Event::Discard {
                        seat: seat_from_u8(actor, mode)?,
                        tile: pai,
                        tsumogiri: Some(false),
                    });
                }
            }
        } else if let Some(s) = item.as_str() {
            let b = s.as_bytes();
            if let Some(idx) = s.find('k') {
                if b.len() != 9 {
                    return Err(ReplayError::Format(format!("invalid kakan string `{s}`")));
                }
                let ev = match idx {
                    0 => Event::AddedKan {
                        seat: seat_from_u8(actor, mode)?,
                        tile: parse_tenhou6_bytes(&b[1..3])?,
                        consumed: [
                            parse_tenhou6_bytes(&b[3..5])?,
                            parse_tenhou6_bytes(&b[5..7])?,
                            parse_tenhou6_bytes(&b[7..9])?,
                        ],
                    },
                    2 => Event::AddedKan {
                        seat: seat_from_u8(actor, mode)?,
                        tile: parse_tenhou6_bytes(&b[3..5])?,
                        consumed: [
                            parse_tenhou6_bytes(&b[0..2])?,
                            parse_tenhou6_bytes(&b[5..7])?,
                            parse_tenhou6_bytes(&b[7..9])?,
                        ],
                    },
                    4 => Event::AddedKan {
                        seat: seat_from_u8(actor, mode)?,
                        tile: parse_tenhou6_bytes(&b[5..7])?,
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
                out.push(Event::ConcealedKan {
                    seat: seat_from_u8(actor, mode)?,
                    consumed: [
                        parse_tenhou6_bytes(&b[0..2])?,
                        parse_tenhou6_bytes(&b[2..4])?,
                        parse_tenhou6_bytes(&b[4..6])?,
                        parse_tenhou6_bytes(&b[7..9])?,
                    ],
                });
            } else if s.starts_with('f') && b.len() == 3 {
                let pai = parse_tenhou6_bytes(&b[1..3])?;
                out.push(Event::Kita {
                    seat: seat_from_u8(actor, mode)?,
                    tile: pai,
                });
            } else if s.starts_with('r') && b.len() == 3 {
                out.push(Event::RiichiDeclared {
                    seat: seat_from_u8(actor, mode)?,
                });
                if &b[1..3] == b"60" {
                    out.push(Event::Discard {
                        seat: seat_from_u8(actor, mode)?,
                        tile: drawn()?,
                        tsumogiri: Some(true),
                    });
                } else {
                    let pai = parse_tenhou6_bytes(&b[1..3])?;
                    out.push(Event::Discard {
                        seat: seat_from_u8(actor, mode)?,
                        tile: pai,
                        tsumogiri: Some(false),
                    });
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

fn parse_results(
    results: &[Value],
    uras: &[TileFace],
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
                detail
                    .first()
                    .ok_or_else(|| ReplayError::Format("missing hora actor".into()))?,
                "hora.who",
            )?;
            let target = value_to_u8(
                detail
                    .get(1)
                    .ok_or_else(|| ReplayError::Format("missing hora target".into()))?,
                "hora.target",
            )?;
            let seat = seat_from_u8(who, mode)?;
            let from = seat_from_u8(target, mode)?;
            let (fu, han) = detail
                .get(3)
                .and_then(Value::as_str)
                .and_then(|summary| summary.split_once('符'))
                .map_or((None, None), |(fu, rest)| {
                    (
                        fu.parse().ok(),
                        rest.split_once(['飜', '翻'])
                            .and_then(|(han, _)| han.parse().ok()),
                    )
                });
            let mut yaku = Vec::new();
            for item in detail.iter().skip(4) {
                if let Some(text) = item.as_str() {
                    yaku.push(ReplayYaku {
                        name: text.to_string(),
                        han: None,
                    });
                }
            }
            events.push(Event::Win {
                seat: seat_from_u8(who, mode)?,
                from: seat_from_u8(target, mode)?,
                tile: None,
                deltas: Some(seat_map_from_vec(mode, deltas.clone(), "deltas")?),
                ura: ura_opt.clone(),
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
                deltas: Some(seat_map_from_vec(mode, total, "total deltas")?),
            },
            events,
        ))
    } else {
        let reported_deltas = match results.get(1).and_then(Value::as_array) {
            Some(arr) if arr.len() >= n => Some(
                arr[..n]
                    .iter()
                    .map(|v| value_to_i32(v, "ryukyoku delta"))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            _ if matches!(
                status,
                "全員聴牌"
                    | "全員不聴"
                    | "九種九牌"
                    | "四風連打"
                    | "四家立直"
                    | "四槓散了"
                    | "三家和了"
            ) =>
            {
                Some(vec![0; n])
            }
            _ => None,
        };
        let deltas = reported_deltas.clone().unwrap_or_else(|| vec![0; n]);
        let reason = Some(map_tenhou6_draw_reason(status));
        let event = Event::DrawnRound {
            declarer: None,
            reason: reason.clone(),
            deltas: reported_deltas
                .map(|v| seat_map_from_vec(mode, v, "deltas"))
                .transpose()?,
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
                deltas: Some(seat_map_from_vec(mode, deltas, "ryukyoku deltas")?),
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

fn parse_tile_array(val: &Value, field: &str) -> Result<Vec<TileFace>, ReplayError> {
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

fn parse_tenhou6_bytes(bytes: &[u8]) -> Result<TileFace, ReplayError> {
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
