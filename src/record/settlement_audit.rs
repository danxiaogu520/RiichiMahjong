use super::Event;
use crate::algorithm::{HanResult, Yakuman};
use crate::core::{Action, Discard, Seat, SeatMap, Suit};
use crate::engine::{
    AbortReason, EndReason, EventTracker, PointAccount, RiichiSticks, RoundContinuation,
    TrackedAgariError, TrackedTurn, TransferReason, WinnerDetails,
};
use crate::rules::RonClaims;

use super::{RecordSource, ReplaySettlement, ReplayWinner, RoundRecord};

/// Round settlement recalculated from events; point deltas are relative to balances after riichi deposits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalculatedSettlement {
    pub reason: EndReason,
    pub winners: Vec<WinnerDetails>,
    pub deltas: SeatMap<i64>,
    pub points_after: SeatMap<i32>,
    pub riichi_sticks_after: RiichiSticks,
    pub continuation: RoundContinuation,
}

/// Comparison between recalculated and source-reported round settlement, separating missing data from confirmed mismatches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettlementAudit {
    pub event_index: Option<usize>,
    pub calculated: Option<CalculatedSettlement>,
    pub differences: Vec<String>,
    pub unavailable: Vec<String>,
}

impl SettlementAudit {
    pub fn is_verified(&self) -> bool {
        self.calculated.is_some() && self.differences.is_empty() && self.unavailable.is_empty()
    }

    pub(super) fn incomplete() -> Self {
        Self {
            event_index: None,
            calculated: None,
            differences: Vec::new(),
            unavailable: vec!["round has no settlement event".into()],
        }
    }
}

pub(super) fn audit_settlement(
    tracker: &EventTracker,
    replay: &RoundRecord,
    next: Option<&RoundRecord>,
    platform: RecordSource,
    event_index: usize,
) -> SettlementAudit {
    let mut audit = SettlementAudit {
        event_index: Some(event_index),
        calculated: None,
        differences: Vec::new(),
        unavailable: Vec::new(),
    };
    let (reason, agari, reported) = match &replay.settlement {
        ReplaySettlement::Agari { winners, deltas } => {
            if replay.events[event_index..]
                .iter()
                .any(|e| matches!(e, Event::DrawnRound { .. }))
            {
                audit
                    .differences
                    .push("win combined with a drawn round".into());
            }
            let claims: Vec<_> = winners.iter().map(|w| (w.seat, w.from)).collect();
            let event_claims: Vec<_> = replay.events[event_index..]
                .iter()
                .filter_map(|event| {
                    if let Event::Win {
                        seat: actor,
                        from: target,
                        ..
                    } = event
                    {
                        Some((actor.index() as u8, target.index() as u8))
                    } else {
                        None
                    }
                })
                .collect();
            if !claims
                .iter()
                .map(|(s, t)| (s.index() as u8, t.index() as u8))
                .eq(event_claims)
            {
                audit
                    .differences
                    .push("winning claims differ between events and settlement".into());
            }
            if winners.len() > 1
                && (tracker.config().play.ron == RonClaims::HeadBump
                    || (winners.len() == 3 && tracker.config().play.abortive_draw.triple_ron))
            {
                audit
                    .differences
                    .push("multiple winning claims conflict with the configured ron rule".into());
            }
            let ura = replay.events[event_index..]
                .iter()
                .find_map(|e| match e {
                    Event::Win { ura: Some(v), .. } if !v.is_empty() => Some(v.as_slice()),
                    _ => None,
                })
                .unwrap_or_default();
            match tracker.tracked_agari(&claims, ura) {
                Ok((reason, details)) => {
                    let aka = tracker.config().agari.aka_dora;
                    for event in &replay.events[event_index..] {
                        if let Event::Win { tile, ura, .. } = event {
                            if tile
                                .is_some_and(|face| !face.matches_tile(details.winning_tile, aka))
                            {
                                audit.differences.push(
                                    "event winning tile differs from actual draw or offer".into(),
                                );
                            }
                            if let Some(markers) = ura.as_ref().filter(|v| !v.is_empty()) {
                                if markers.len() != details.ura_indicators.len()
                                    || !markers
                                        .iter()
                                        .zip(&details.ura_indicators)
                                        .all(|(f, t)| f.matches_tile(*t, aka))
                                {
                                    audit.differences.push("inconsistent ura indicators".into());
                                }
                            }
                        }
                    }
                    for (claimed, winner) in winners.iter().zip(&details.winners) {
                        if claimed
                            .winning_tile
                            .is_some_and(|face| !face.matches_tile(details.winning_tile, aka))
                        {
                            audit.differences.push(
                                "reported winning tile differs from actual draw or offer".into(),
                            );
                        }
                        compare_winner(&mut audit, claimed, winner, platform, replay);
                    }
                    (reason, Some(details), deltas)
                }
                Err(TrackedAgariError::Incomplete(detail)) => {
                    audit.unavailable.push(detail.into());
                    return audit;
                }
                Err(TrackedAgariError::Invalid(detail)) => {
                    audit
                        .differences
                        .push(format!("cannot score recorded win: {detail}"));
                    return audit;
                }
            }
        }
        ReplaySettlement::Draw {
            reason,
            declarer,
            tenpai,
            deltas,
        } => {
            let Event::DrawnRound {
                reason: event_reason,
                declarer: event_declarer,
                ..
            } = &replay.events[event_index]
            else {
                audit
                    .differences
                    .push("draw settlement without a drawn round".into());
                return audit;
            };
            if replay.events[event_index + 1..]
                .iter()
                .any(|e| matches!(e, Event::DrawnRound { .. } | Event::Win { .. }))
            {
                audit
                    .differences
                    .push("multiple settlements for a drawn round".into());
            }
            if let (Some(a), Some(b)) = (reason, event_reason) {
                compare(&mut audit, "draw reason", &draw_name(a), &draw_name(b));
            }
            if let (Some(a), Some(b)) = (declarer, event_declarer) {
                compare(&mut audit, "draw declarer", a, b);
            }
            let actor = declarer.or(*event_declarer);
            let reason = match draw_reason(
                tracker,
                reason.as_deref().or(event_reason.as_deref()),
                actor,
            ) {
                Ok(reason) => reason,
                Err(TrackedAgariError::Incomplete(detail)) => {
                    audit.unavailable.push(detail.into());
                    return audit;
                }
                Err(TrackedAgariError::Invalid(detail)) => {
                    audit.differences.push(detail);
                    return audit;
                }
            };
            if actor.is_some()
                && !matches!(
                    reason,
                    EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { .. })
                )
            {
                audit.differences.push("unexpected draw declarer".into());
            }
            if let EndReason::ExhaustiveDraw { tenpai: actual, .. } = &reason {
                if let Some(expected) = tenpai {
                    compare(&mut audit, "tenpai", expected, actual);
                }
            } else if let (
                RecordSource::TenhouXml,
                EndReason::AbortiveDraw(AbortReason::KyuushuKyuuhai { seat }),
                Some(flags),
            ) = (platform, &reason, tenpai)
            {
                // XML haiN on yao9 identifies the revealed hand, not tenpai.
                compare(
                    &mut audit,
                    "revealed hands",
                    flags,
                    &SeatMap::from_fn(tracker.config().mode, |s| s == *seat),
                );
            }
            (reason, None, deltas)
        }
        ReplaySettlement::Incomplete => {
            audit
                .unavailable
                .push("recorded settlement is missing".into());
            return audit;
        }
    };

    let Some(result) = tracker.settle_tracked(&reason, agari) else {
        audit
            .differences
            .push("settlement is outside supported counters or point range".into());
        return audit;
    };
    if let ReplaySettlement::Agari { winners, .. } = &replay.settlement {
        let events = replay.events[event_index..]
            .iter()
            .filter_map(|event| match event {
                Event::Win { deltas, .. } => Some(deltas),
                _ => None,
            });
        for (winner, event) in winners.iter().zip(events) {
            let seat = winner.seat;
            let mut payment = 0i64;
            let mut individual = SeatMap::filled(tracker.config().mode, 0i64);
            for transfer in &result.transfers {
                if transfer.to != PointAccount::Seat(seat) {
                    continue;
                }
                let value = i64::from(transfer.points);
                if transfer.reason == TransferReason::Agari {
                    payment += value;
                }
                if let PointAccount::Seat(from) = transfer.from {
                    individual[from] -= value;
                }
                individual[seat] += value;
            }
            if let Some(points) = winner.points {
                compare(
                    &mut audit,
                    &format!("{seat:?} winner points"),
                    &i64::from(points),
                    &payment,
                );
            }
            if let (Some(a), Some(b)) = (&winner.deltas, event) {
                compare(&mut audit, &format!("{seat:?} winner deltas"), a, b);
            }
            // Single-winner event totals are checked below with source-specific deposit conventions.
            if winners.len() > 1 {
                if let Some(deltas) = event {
                    compare(
                        &mut audit,
                        &format!("{seat:?} individual payment"),
                        &deltas.map(i64::from),
                        &individual,
                    );
                }
            }
        }
    }
    let calculated_deltas = SeatMap::from_fn(tracker.config().mode, |seat| {
        i64::from(result.before_final_award[seat]) - i64::from(tracker.points()[seat])
    });
    let recorded_deltas =
        recorded_event_deltas(&replay.events[event_index..], tracker.config().mode);
    match recorded_deltas {
        Err(detail) => audit.differences.push(detail.into()),
        Ok(None) => audit
            .unavailable
            .push("recorded point deltas are missing".into()),
        Ok(Some(event_deltas)) => {
            let reported = reported.map(|v| v.map(i64::from)).unwrap_or(event_deltas);
            compare(&mut audit, "event point deltas", &reported, &event_deltas);
            compare_deltas(
                &mut audit,
                replay,
                tracker.points(),
                &calculated_deltas,
                &result.points_after,
                &reported,
                platform,
            );
        }
    }

    if let Some(next) = next {
        compare(
            &mut audit,
            "next round points",
            &next.points,
            &result.points_after,
        );
        compare(
            &mut audit,
            "next round riichi_sticks",
            &next.riichi_sticks,
            &result.riichi_sticks_after,
        );
        match &result.continuation {
            RoundContinuation::NextRound {
                round_wind,
                kyoku,
                honba,
            } => compare(
                &mut audit,
                "next round position (wind, kyoku, honba)",
                &(next.round_wind, next.kyoku, next.honba),
                &(*round_wind, *kyoku, *honba),
            ),
            RoundContinuation::Finished(_) => audit
                .differences
                .push("log continues after the calculated game end".into()),
        }
    }
    audit.calculated = Some(CalculatedSettlement {
        reason,
        winners: result.agari.map_or_else(Vec::new, |a| a.winners),
        deltas: calculated_deltas,
        points_after: result.points_after,
        riichi_sticks_after: result.riichi_sticks_after,
        continuation: result.continuation,
    });
    audit
}

fn recorded_event_deltas(
    events: &[Event],
    mode: crate::core::GameMode,
) -> Result<Option<SeatMap<i64>>, &'static str> {
    let mut total = SeatMap::filled(mode, 0i64);
    let mut present = false;
    let mut missing = false;
    for event in events {
        let deltas = match event {
            Event::Win { deltas, .. } | Event::DrawnRound { deltas, .. } => deltas,
            _ => continue,
        };
        if let Some(deltas) = deltas {
            if deltas.len() != mode.player_count() {
                return Err("point delta vector length differs from player count");
            }
            present = true;
            for (amount, delta) in total.as_mut_slice().iter_mut().zip(deltas.as_slice()) {
                *amount += i64::from(*delta);
            }
        } else {
            missing = true;
        }
    }
    Ok((present && !missing).then_some(total))
}

fn compare_deltas(
    audit: &mut SettlementAudit,
    replay: &RoundRecord,
    points: &SeatMap<i32>,
    calculated: &SeatMap<i64>,
    after: &SeatMap<i32>,
    reported: &SeatMap<i64>,
    platform: RecordSource,
) {
    let mut expected = *calculated;
    // 原生记录的局终变化包含终场供托。部分 MJAI 生成器则把本局已缴立直棒也计入点差。
    if platform == RecordSource::Engine {
        expected = SeatMap::from_fn(points.mode(), |seat| {
            i64::from(after[seat]) - i64::from(points[seat])
        });
    } else if platform == RecordSource::Mjai {
        let net = SeatMap::from_fn(points.mode(), |seat| {
            calculated[seat] + i64::from(points[seat]) - i64::from(replay.points[seat])
        });
        if net == *reported {
            return;
        }
    }
    compare(audit, "settlement point deltas", reported, &expected);
}

fn draw_name(reason: &str) -> &str {
    match reason {
        "kyushu_kyuhai" => "kyuushu_kyuuhai",
        "fanpai" => "exhaustive_draw",
        "nagashimangan" => "nagashi_mangan",
        "suufon_renda" => "four_wind_discards",
        "suucha_riichi" => "four_riichi",
        "suukaikan" => "four_kans",
        "sanchaho" => "triple_ron",
        other => other,
    }
}

fn draw_reason(
    tracker: &EventTracker,
    reported: Option<&str>,
    declarer: Option<Seat>,
) -> Result<EndReason, TrackedAgariError> {
    let round = tracker.round().ok_or("draw without active round")?;
    let rules = &tracker.config().play.abortive_draw;
    let reported = match (reported, &round.turn) {
        (None | Some("ryukyoku"), TrackedTurn::AfterDraw { seat, .. })
            if rules.kyuushu_kyuuhai
                && tracker
                    .legal_actions(*seat)
                    .is_some_and(|actions| actions.contains(&Action::KyuushuKyuuhai)) =>
        {
            Some("kyuushu_kyuuhai")
        }
        _ => reported,
    };
    let abort = match reported {
        Some("exhaustive_draw" | "fanpai" | "nagashi_mangan" | "nagashimangan")
        | None
        | Some("ryukyoku")
            if round.live_remaining == 0 =>
        {
            if !matches!(round.turn, TrackedTurn::OfferedDiscard { .. }) {
                return Err("exhaustive draw without a final discard".into());
            }
            let reason =
                tracker
                    .tracked_exhaustive_reason()
                    .ok_or(TrackedAgariError::Incomplete(
                        "hands missing for exhaustive draw",
                    ))?;
            if let EndReason::ExhaustiveDraw { nagashi_mangan, .. } = &reason {
                let actual = nagashi_mangan.values().any(|&result| result);
                match reported {
                    Some("nagashi_mangan" | "nagashimangan") if !actual => {
                        return Err("no seat qualifies for recorded nagashi mangan".into());
                    }
                    Some("exhaustive_draw" | "fanpai") if actual => {
                        return Err("recorded exhaustive draw omits nagashi mangan".into());
                    }
                    _ => {}
                }
            }
            return Ok(reason);
        }
        Some("exhaustive_draw" | "fanpai" | "nagashi_mangan" | "nagashimangan") => {
            return Err("exhaustive draw recorded before the live wall ran out".into());
        }
        Some("kyuushu_kyuuhai" | "kyushu_kyuhai") if rules.kyuushu_kyuuhai => {
            let TrackedTurn::AfterDraw { seat, .. } = round.turn else {
                return Err("nine terminals draw outside a draw turn".into());
            };
            if declarer.is_some_and(|d| d != seat) {
                return Err("nine terminals draw declared by the wrong seat".into());
            }
            let actions = tracker
                .legal_actions(seat)
                .ok_or(TrackedAgariError::Incomplete(
                    "hand missing for nine terminals draw",
                ))?;
            if !actions.contains(&Action::KyuushuKyuuhai) {
                return Err("hand does not qualify for nine terminals draw".into());
            }
            AbortReason::KyuushuKyuuhai { seat }
        }
        Some("four_wind_discards" | "suufon_renda") if rules.four_wind_discards => {
            let TrackedTurn::OfferedDiscard { tile, .. } = round.turn else {
                return Err("four winds draw without a discard".into());
            };
            if !round.opening_uninterrupted
                || tile.tile_type().suit() != Suit::Wind
                || !round.players.values().all(|p| {
                    matches!(p.discards.as_slice(),
                    [Discard { tile: t, .. }] if t.tile_type() == tile.tile_type())
                })
            {
                return Err("rivers do not qualify for four winds draw".into());
            }
            AbortReason::FourWindDiscards
        }
        Some("four_riichi" | "suucha_riichi") if rules.four_riichi => {
            if !round.players.values().all(|p| p.riichi.is_active()) {
                return Err("four riichi draw without four established declarations".into());
            }
            AbortReason::FourRiichi
        }
        Some("four_kans" | "suukaikan") if rules.four_kans => {
            let after_fourth = matches!(
                round.turn,
                TrackedTurn::OfferedDiscard {
                    from_rinshan: true,
                    ..
                }
            );
            if !after_fourth
                || round.kan_count() != 4
                || round
                    .players
                    .values()
                    .filter(|p| p.melds.as_slice().iter().any(|m| m.is_kan()))
                    .count()
                    < 2
            {
                return Err("table does not qualify for four kans draw".into());
            }
            AbortReason::FourKans
        }
        Some("triple_ron" | "sanchaho") if rules.triple_ron => {
            if round.players.values().any(|p| p.hand.is_none()) {
                return Err(TrackedAgariError::Incomplete(
                    "hands missing for triple ron",
                ));
            }
            let claimants: Vec<_> = round
                .players
                .seats()
                .iter()
                .copied()
                .filter(|&seat| {
                    tracker
                        .legal_responses(seat)
                        .is_some_and(|r| r.contains(&crate::core::Response::Ron))
                })
                .collect();
            AbortReason::TripleRon {
                claimants: claimants
                    .try_into()
                    .map_err(|_| "fewer than three seats can ron")?,
            }
        }
        Some(
            "kyuushu_kyuuhai" | "kyushu_kyuhai" | "four_wind_discards" | "suufon_renda"
            | "four_riichi" | "suucha_riichi" | "four_kans" | "suukaikan" | "triple_ron"
            | "sanchaho",
        ) => {
            return Err("recorded abortive draw is disabled by the rules".into());
        }
        _ => {
            return Err(TrackedAgariError::Incomplete(
                "draw reason is missing or unsupported",
            ))
        }
    };
    Ok(EndReason::AbortiveDraw(abort))
}

fn compare<T: PartialEq + std::fmt::Debug>(
    audit: &mut SettlementAudit,
    field: &str,
    reported: &T,
    calculated: &T,
) {
    if reported != calculated {
        audit.differences.push(format!(
            "{field}: recorded {reported:?}, calculated {calculated:?}"
        ));
    }
}

fn compare_winner(
    audit: &mut SettlementAudit,
    reported: &ReplayWinner,
    winner: &WinnerDetails,
    platform: RecordSource,
    replay: &RoundRecord,
) {
    let seat = winner.seat;
    if let Some(han) = reported.han {
        if let Some(actual) = winner.info.han.total_han() {
            compare(audit, &format!("{seat:?} han"), &u128::from(han), &actual);
        } else if !reported.yakuman {
            audit.differences.push(format!(
                "{seat:?} recorded an ordinary win, calculated yakuman"
            ));
        }
    }
    if let Some(fu) = reported
        .fu
        .filter(|&fu| fu != 0 || !matches!(winner.info.han, HanResult::Yakuman { .. }))
    {
        compare(
            audit,
            &format!("{seat:?} fu"),
            &Some(fu),
            &winner.info.fu.scoring_fu().map(u32::from),
        );
    }
    if reported.yakuman && !matches!(winner.info.han, HanResult::Yakuman { .. }) {
        audit.differences.push(format!(
            "{seat:?} recorded yakuman, calculated an ordinary win"
        ));
    }
    if reported.yaku.is_empty() {
        return;
    }
    let Some(seat_wind) = seat.try_seat_wind_in(replay.dealer, replay.points.mode()) else {
        audit
            .differences
            .push("inactive winner or dealer for seat wind".into());
        return;
    };
    let mut expected = Vec::new();
    for yaku in &reported.yaku {
        let (label, _) = name_and_han(&yaku.name);
        for (prefix, wind) in [("SeatWind", seat_wind), ("RoundWind", replay.round_wind)] {
            let jp = if prefix == "SeatWind" {
                "自風"
            } else {
                "場風"
            };
            let suffix = label.strip_prefix(prefix).or_else(|| {
                label
                    .strip_prefix("役牌 ")
                    .unwrap_or(label)
                    .strip_prefix(jp)
            });
            if let Some(value) = suffix.map(str::trim) {
                let value = value.strip_prefix('牌').unwrap_or(value).trim();
                let (en, kanji) = [
                    ("East", "東"),
                    ("South", "南"),
                    ("West", "西"),
                    ("North", "北"),
                ][usize::from(wind.ordinal() - 1)];
                if !value.is_empty() && value != en && value != kanji {
                    audit
                        .differences
                        .push(format!("incorrect wind in {label}, expected {en}"));
                }
            }
        }
        let Some(name) = canonical_yaku(&yaku.name) else {
            audit.unavailable.push(format!(
                "{seat:?} unknown recorded yaku name {:?}",
                yaku.name
            ));
            return;
        };
        expected.push((name, yaku.han.or_else(|| name_and_han(&yaku.name).1)));
    }
    let mut actual = match &winner.info.han {
        HanResult::Regular { yaku, dora } => {
            let mut names: Vec<_> = yaku
                .iter()
                .map(|item| (format!("{:?}", item.yaku), u32::from(item.han)))
                .collect();
            // 天凤把拔北合入表宝牌。CityLogs 输出同样的 JSON 格式，但会单列拔北。
            let combine_kita =
                matches!(platform, RecordSource::TenhouXml | RecordSource::TenhouJson)
                    && !expected.iter().any(|(name, _)| name == "Kita");
            let omote = u32::from(dora.omote)
                + if combine_kita {
                    u32::from(dora.kita)
                } else {
                    0
                };
            if omote != 0 {
                names.push(("Dora".into(), omote));
            }
            for (name, count) in [
                ("AkaDora", dora.aka),
                ("UraDora", dora.ura),
                ("Kita", if combine_kita { 0 } else { dora.kita }),
            ] {
                if count != 0 {
                    names.push((name.into(), u32::from(count)));
                }
            }
            names
        }
        HanResult::Yakuman { items } => items
            .iter()
            .map(|item| {
                let name = match item.yakuman {
                    Yakuman::Kokushi {
                        juusanmen_machi: true,
                    } => "KokushiThirteenWait".into(),
                    Yakuman::Kokushi {
                        juusanmen_machi: false,
                    } => "KokushiMusou".into(),
                    Yakuman::Suuankou { tanki: true } => "SuuankouTanki".into(),
                    Yakuman::Suuankou { tanki: false } => "Suuankou".into(),
                    Yakuman::Chuuren {
                        kyuumen_machi: true,
                    } => "PureChuurenPoutou".into(),
                    Yakuman::Chuuren {
                        kyuumen_machi: false,
                    } => "ChuurenPoutou".into(),
                    yakuman => format!("{yakuman:?}"),
                };
                let multiplier = u32::from(item.multiplier);
                (
                    name,
                    if platform == RecordSource::Engine {
                        multiplier * 13
                    } else {
                        multiplier
                    },
                )
            })
            .collect(),
    };
    // 牌谱的役种顺序无语义。只核对源格式提供了单位明确的翻数时的数值。
    expected.sort_unstable();
    actual.sort_unstable();
    let same = expected.len() == actual.len()
        && expected
            .iter()
            .zip(&actual)
            .all(|((name, han), (got, value))| {
                name == got
                    && (matches!(winner.info.han, HanResult::Yakuman { .. })
                        && platform == RecordSource::TenhouJson
                        || han.is_none_or(|h| h == *value))
            });
    if !same {
        audit.differences.push(format!(
            "{seat:?} yaku: recorded {expected:?}, calculated {actual:?}"
        ));
    }
}

fn name_and_han(value: &str) -> (&str, Option<u32>) {
    if let Some(name) = value.trim().strip_suffix("(役満)") {
        return (name.trim(), None);
    }
    if let Some((name, suffix)) = value.rsplit_once('(') {
        if let Some(han) = suffix
            .strip_suffix("飜)")
            .or_else(|| suffix.strip_suffix("翻)"))
        {
            return (name.trim(), han.parse().ok());
        }
    }
    (value.trim(), None)
}

fn canonical_yaku(name: &str) -> Option<String> {
    let (name, _) = name_and_han(name);
    if name.starts_with("SeatWind") || name.starts_with("自風") || name.starts_with("役牌 自風")
    {
        return Some("SeatWind".into());
    }
    if name.starts_with("RoundWind") || name.starts_with("場風") || name.starts_with("役牌 場風")
    {
        return Some("RoundWind".into());
    }
    if let Some(id) = name
        .strip_prefix("fan_")
        .and_then(|id| id.parse::<usize>().ok())
    {
        return YAKU_NAMES
            .get(id)
            .filter(|entry| !entry.0.is_empty())
            .map(|entry| entry.0.into());
    }
    if let Some((canonical, _)) = YAKU_NAMES
        .iter()
        .find(|&&(key, names)| key == name || names.contains(&name))
    {
        return Some((*canonical).into());
    }
    match name {
        "Renhou" | "人和" => Some("Renhou".into()),
        "Kokushi { thirteen_wait: false }" => Some("KokushiMusou".into()),
        "Kokushi { thirteen_wait: true }" => Some("KokushiThirteenWait".into()),
        "Suuankou { tanki: false }" => Some("Suuankou".into()),
        "Suuankou { tanki: true }" => Some("SuuankouTanki".into()),
        "Chuuren { pure: false }" => Some("ChuurenPoutou".into()),
        "Chuuren { pure: true }" => Some("PureChuurenPoutou".into()),
        _ => None,
    }
}

// 下标为雀魂 fan id，名称同时用于比对天凤 XML、天凤 JSON 和原生记录。
const YAKU_NAMES: &[(&str, &[&str])] = &[
    ("", &[]),
    (
        "MenzenTsumo",
        &["門前清自摸和", "門前清自摸和了", "門前清自摸"],
    ),
    ("Riichi", &["立直", "リーチ"]),
    ("Chankan", &["槍槓", "搶槓"]),
    ("RinshanKaihou", &["嶺上開花"]),
    ("Haitei", &["海底摸月"]),
    ("Houtei", &["河底撈魚"]),
    ("Haku", &["役牌 白", "白"]),
    ("Hatsu", &["役牌 發", "發", "役牌 発", "発"]),
    ("Chun", &["役牌 中", "中"]),
    ("SeatWind", &["自風牌"]),
    ("RoundWind", &["場風牌"]),
    ("Tanyao", &["断幺九", "断么九"]),
    ("Iipeikou", &["一盃口"]),
    ("Pinfu", &["平和"]),
    ("Chanta", &["混全帯幺九", "混全帯么九"]),
    ("Ittsu", &["一気通貫"]),
    ("SanshokuDoujun", &["三色同順"]),
    ("DoubleRiichi", &["ダブル立直", "ダブルリーチ", "両立直"]),
    ("SanshokuDoukou", &["三色同刻"]),
    ("Sankantsu", &["三槓子"]),
    ("Toitoi", &["対々和"]),
    ("Sanankou", &["三暗刻"]),
    ("Shousangen", &["小三元"]),
    ("Honroutou", &["混老頭"]),
    ("Chiitoitsu", &["七対子"]),
    ("Junchan", &["純全帯幺九", "純全帯么九"]),
    ("Honitsu", &["混一色"]),
    ("Ryanpeikou", &["二盃口"]),
    ("Chinitsu", &["清一色"]),
    ("Ippatsu", &["一発"]),
    ("Dora", &["ドラ"]),
    ("AkaDora", &["赤ドラ"]),
    ("UraDora", &["裏ドラ"]),
    ("Kita", &["抜きドラ", "北抜き"]),
    ("Tenhou", &["天和"]),
    ("Chiihou", &["地和"]),
    ("Daisangen", &["大三元"]),
    ("Suuankou", &["四暗刻"]),
    ("Tsuuiisou", &["字一色"]),
    ("Ryuuiisou", &["緑一色"]),
    ("Chinroutou", &["清老頭"]),
    ("KokushiMusou", &["国士無双"]),
    ("Shousuushii", &["小四喜"]),
    ("Suukantsu", &["四槓子"]),
    ("ChuurenPoutou", &["九蓮宝燈", "九蓮宝灯"]),
    ("", &[]),
    ("PureChuurenPoutou", &["純正九蓮宝燈", "純正九蓮宝灯"]),
    ("SuuankouTanki", &["四暗刻単騎"]),
    (
        "KokushiThirteenWait",
        &["国士無双十三面待ち", "国士無双１３面"],
    ),
    ("Daisuushii", &["大四喜"]),
];
